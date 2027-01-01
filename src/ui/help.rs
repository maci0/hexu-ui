//! The help button of the sidebar: how the connection and this window are doing, and where to ask.

use crate::display::format_latency;
use crate::icons::Icon;
use crate::protocol::ServerInfo;
use crate::state::{AppState, ConnectionState, RTT_HISTORY};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    IconButton, MenuRow, has_open_menu, lines_tooltip, menu_row, menu_separator, muted, neutral_fill,
    wrapped_galley,
};
use egui::{Align, Color32, Layout, Pos2, Rect, Response, RichText, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use std::fmt::Write as _;

const PANEL_WIDTH: f32 = 268.0;
/// Room for the value at the right of a trace, so that the bars stay put as it changes.
const VALUE_WIDTH: f32 = 68.0;
/// Bars in a trace, the newest at the right.
const TRACE_BARS: usize = RTT_HISTORY;
const BAR_STEP: f32 = 3.0;
const TRACE_SIZE: Vec2 = Vec2::new(TRACE_BARS as f32 * BAR_STEP - 1.0, 12.0);
/// The latency that fills a bar.
const LATENCY_LIMIT_MS: f32 = 100.0;
/// The layout time that fills a bar: all of a frame at 60 Hz.
const LAYOUT_LIMIT_US: f32 = 1e6 / 60.0;

/// Recent measurements as shares of their limit, oldest first.
struct Trace {
    shares: Vec<f32>,
    explanation: &'static str,
}

struct Fact {
    label: &'static str,
    value: String,
    trace: Option<Trace>,
}

/// What the popover lists and "Copy diagnostics" copies. It ends up in public issues, so it does
/// not name the host.
fn facts(state: &AppState) -> Vec<Fact> {
    let fact = |label, value| Fact { label, value, trace: None };
    let mut facts = Vec::new();
    if matches!(state.connection, ConnectionState::Connected(_)) {
        facts.push(Fact {
            label: "Latency",
            value: state.rtt.map_or_else(|| "Measuring".to_owned(), format_latency),
            trace: Some(Trace {
                shares: newest(&state.rtt_history, |rtt| rtt.as_secs_f32() * 1_000.0 / LATENCY_LIMIT_MS),
                explanation: "One bar per check, a second apart. A full bar is 100 ms or more.",
            }),
        });
    }
    facts.push(Fact {
        label: "Layout time",
        value: layout_text(state.frame_stats.hud.0),
        trace: Some(Trace {
            shares: newest(&state.frame_stats.frames, |frame| frame.layout_us / LAYOUT_LIMIT_US),
            explanation: "One bar per frame. A full bar is 16.7 ms or more, a whole frame at 60 Hz.",
        }),
    });
    if let ConnectionState::Connected(info) = &state.connection {
        let protocol = match info.wire_protocol_version() {
            0 => "Paseo".to_owned(),
            version => format!("TP{version}"),
        };
        facts.push(fact("Network protocol", protocol));
        if info.is_hexu_daemon() {
            facts.push(fact("hexu server", hexu_server_release(state, info)));
        }
        let version = info.version.trim();
        if !version.is_empty() {
            facts.push(fact("Server backend", format!("Paseo {version}")));
        }
    }
    facts.push(fact(
        "hexu UI",
        format_ui_version(
            crate::releases::release_tag(),
            env!("CARGO_PKG_VERSION"),
            crate::crash::REVISION,
        ),
    ));
    facts.push(fact("Workspaces", state.workspaces.len().to_string()));
    facts
}

/// Prefer the connected daemon's release. The local status cache is useful only
/// if it identifies that same daemon and it has finished switching releases.
fn hexu_server_release(state: &AppState, info: &ServerInfo) -> String {
    info.hexu_tag()
        .or_else(|| {
            state.daemon_control.running_hexu_daemon(&info.server_id)
                .filter(|_| !state.hexu_updates.daemon_needs_restart())
        })
        .unwrap_or("Version unavailable")
        .to_owned()
}

fn format_ui_version(release_tag: Option<&str>, pkg_version: &str, revision: &str) -> String {
    let pkg_version = pkg_version.trim();
    if let Some(tag) = release_tag.map(str::trim).filter(|tag| !tag.is_empty()) {
        if !pkg_version.is_empty() && !tag.contains(pkg_version) {
            return format!("{pkg_version} · {tag}");
        }
        return tag.to_owned();
    }
    let revision = revision.trim();
    if !revision.is_empty() {
        let (hash, dirty) = revision
            .strip_suffix("-dirty")
            .map_or((revision, false), |hash| (hash, true));
        let short: String = hash.chars().take(7).collect();
        if !short.is_empty() {
            return if dirty {
                format!("{pkg_version} ({short}-dirty)")
            } else {
                format!("{pkg_version} ({short})")
            };
        }
    }
    pkg_version.to_owned()
}

fn layout_text(us: f32) -> String {
    if us < 999.5 { format!("{us:.0} µs") } else { format!("{:.2} ms", us / 1_000.0) }
}

fn newest<T>(items: &std::collections::VecDeque<T>, share: impl Fn(&T) -> f32) -> Vec<f32> {
    items.iter().skip(items.len().saturating_sub(TRACE_BARS)).map(share).collect()
}

fn diagnostics(state: &AppState) -> String {
    let mut text = format!("System: {} {}\n", std::env::consts::OS, std::env::consts::ARCH);
    if !matches!(state.connection, ConnectionState::Connected(_)) {
        text.push_str("Daemon: not connected\n");
    }
    for Fact { label, value, .. } in facts(state) {
        let _ = writeln!(text, "{label}: {value}");
    }
    text
}

pub fn show_button(ui: &Ui, state: &mut AppState, p: &Palette, center: Pos2) -> Response {
    let id = ui.scope_id().with("help");
    // `id.with("popup")` is the context menu of the button.
    let popup_id = id.with("panel");
    let button = IconButton::new(Icon::CircleQuestionMark, "")
        .small()
        .active(egui::Popup::is_id_open(ui.ctx(), popup_id))
        .show_at(ui, p, center, id);
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, "Help and diagnostics")
    });
    crate::render_cache::record_tooltip_rect(button.interact_rect);

    let popup = egui::Popup::menu(&button)
        .id(popup_id)
        .align(egui::RectAlign::TOP_END)
        .gap(2.0)
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            show_summary(ui, state, p);
            menu_separator(ui, p);
            let timing = MenuRow {
                icon: Some(Icon::Gauge),
                label: "Frame timing overlay",
                selected: state.config.show_fps_hud,
                ..Default::default()
            };
            if menu_row(ui, p, timing).clicked() {
                state.config.show_fps_hud = !state.config.show_fps_hud;
                state.frame_stats.show_hud = state.config.show_fps_hud;
                state.config.save();
            }
            let copy = MenuRow { icon: Some(Icon::Copy), label: "Copy diagnostics", ..Default::default() };
            if menu_row(ui, p, copy).clicked() {
                crate::clipboard::write_clipboard_text(ui.ctx(), &diagnostics(state));
                state.show_toast(Toast::done("Copied diagnostics"));
            }
            let tour = MenuRow { icon: Some(Icon::Sparkles), label: "Feature tour", ..Default::default() };
            if menu_row(ui, p, tour).clicked() {
                super::setup::open_tour(state);
                ui.ctx().request_repaint();
            }
            for (icon, label, url) in [
                (Icon::Bug, "Report a hexu issue", "https://github.com/hexuai/hexu/issues"),
                (Icon::BookOpen, "Documentation", "https://paseo.sh/docs"),
            ] {
                let row = MenuRow { icon: Some(icon), label, ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    ui.ctx().open_url(egui::OpenUrl::new_tab(url));
                }
            }
        });
    if popup.is_none() && !has_open_menu(ui, &button) && button.contains_pointer() {
        button.clone().on_hover_ui(|ui| show_summary(ui, state, p));
    }
    button
}

/// The version of this window, as the diagnostics name it.
pub fn version_info() -> String {
    let version = format_ui_version(
        crate::releases::release_tag(),
        env!("CARGO_PKG_VERSION"),
        crate::crash::REVISION,
    );
    format!("hexu UI {version}")
}

fn show_summary(ui: &mut Ui, state: &AppState, p: &Palette) {
    egui::Frame::new().inner_margin(8).show(ui, |ui| {
        ui.set_width(ui_row(PANEL_WIDTH));
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let (dot, title, detail) = match &state.connection {
            ConnectionState::Connected(info) if info.hostname.is_empty() => {
                (p.dot_success, "Connected".to_owned(), "")
            }
            ConnectionState::Connected(info) => {
                (p.dot_success, format!("Connected to {}", info.hostname), "")
            }
            ConnectionState::Connecting(url) => (p.dot_warning, "Connecting".to_owned(), url.as_str()),
            ConnectionState::Disconnected(reason) => {
                (p.dot_danger, "Offline".to_owned(), reason.as_str())
            }
        };
        ui.horizontal(|ui| {
            let (mark, _) = ui.allocate_exact_size(Vec2::new(14.0, ui_row(20.0)), Sense::hover());
            ui.painter().circle_filled(Pos2::new(mark.left() + 3.0, mark.center().y), 3.0, dot);
            let title = RichText::new(title)
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground);
            ui.add(egui::Label::new(title).truncate());
        });
        if !detail.is_empty() {
            // A menu justifies its text, which pulls the words of a wrapped line apart.
            let font = ui_font(Weight::Regular, 13.0);
            let galley = wrapped_galley(ui, detail, font, p.foreground_muted, ui_row(PANEL_WIDTH));
            ui.label(galley);
        }
        ui.add_space(6.0);
        for fact in facts(state) {
            show_fact(ui, p, &fact);
        }
    });
}

fn show_fact(ui: &mut Ui, p: &Palette, fact: &Fact) {
    let size = Vec2::new(ui.available_width(), ui_row(22.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let columns = Layout::left_to_right(Align::Center);
    let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(columns));
    row.label(muted(p, fact.label));
    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let value = RichText::new(&fact.value).font(ui_font(Weight::Regular, 13.0));
        ui.add(egui::Label::new(value.color(p.foreground)).truncate());
    });
    let Some(trace) = &fact.trace else { return };
    let left = rect.right() - ui_row(VALUE_WIDTH) - TRACE_SIZE.x;
    let top = rect.center().y - TRACE_SIZE.y / 2.0;
    let area = Rect::from_min_size(Pos2::new(left, top), TRACE_SIZE);
    paint_trace(ui, p, area, &trace.shares);
    let hover = ui.interact(area, ui.scope_id().with(fact.label), Sense::hover());
    lines_tooltip(hover, p, &[(trace.explanation.to_owned(), false)]);
}

/// Paints `shares` of a limit as bars that end at the right edge, on marks for what is yet to come.
fn paint_trace(ui: &Ui, p: &Palette, area: Rect, shares: &[f32]) {
    let bar = |from_right: usize, height: f32, color: Color32| {
        let left = area.right() - from_right as f32 * BAR_STEP - 2.0;
        let rect = Rect::from_min_max(
            Pos2::new(left, area.bottom() - height),
            Pos2::new(left + 2.0, area.bottom()),
        );
        ui.painter().rect_filled(rect, 0.0, color);
    };
    for from_right in shares.len()..TRACE_BARS {
        bar(from_right, 1.0, neutral_fill(p));
    }
    for (from_right, share) in shares.iter().rev().take(TRACE_BARS).enumerate() {
        let color = match (*share >= 1.0, from_right) {
            (true, _) => p.status_warning,
            (false, 0) => p.foreground,
            (false, _) => p.foreground_extra_muted,
        };
        bar(from_right, (share.min(1.0) * area.height()).max(2.0), color);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::tests::test_ctx_and_state;
    use std::time::Duration;

    fn connect(state: &mut AppState, info: &str) {
        state.connection = ConnectionState::Connected(serde_json::from_str(info).unwrap());
    }

    fn painted(ctx: &egui::Context, state: &AppState) -> Vec<egui::Shape> {
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show_summary(ui, state, &state.palette);
        });
        out.textures_delta.clear();
        out.shapes.into_iter().map(|clipped| clipped.shape).collect()
    }

    fn texts(ctx: &egui::Context, state: &AppState) -> Vec<String> {
        let text = |shape| match shape {
            egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        };
        painted(ctx, state).into_iter().filter_map(text).collect()
    }

    #[test]
    fn names_the_network_protocol() {
        let (ctx, mut state) = test_ctx_and_state();
        for (advertised, name) in [(0, "Paseo"), (1, "TP1"), (3, "TP3")] {
            connect(&mut state, &format!(r#"{{"features":{{"turbopaseo":{advertised}}}}}"#));
            let texts = texts(&ctx, &state);
            let label = texts.iter().position(|text| text == "Network protocol");
            assert_eq!(label.map(|at| texts[at + 1].as_str()), Some(name), "{texts:?}");
        }
    }

    #[test]
    fn says_why_it_is_offline() {
        let (ctx, mut state) = test_ctx_and_state();
        state.connection = ConnectionState::Disconnected("Connection refused".into());
        let texts = texts(&ctx, &state);
        assert!(texts.iter().any(|text| text == "Offline"), "{texts:?}");
        assert!(texts.iter().any(|text| text == "Connection refused"), "{texts:?}");
        assert!(!texts.iter().any(|text| text == "Latency"), "{texts:?}");
    }

    #[test]
    fn times_below_a_millisecond_are_not_zero() {
        let (ctx, mut state) = test_ctx_and_state();
        connect(&mut state, "{}");
        for (ns, shown) in [
            (840, "840 ns"),
            (1_000, "1 µs"),
            (184_300, "184 µs"),
            (999_999, "999 µs"),
            (1_000_000, "1 ms"),
            (42_700_000, "42 ms"),
        ] {
            state.rtt = Some(Duration::from_nanos(ns));
            let texts = texts(&ctx, &state);
            let label = texts.iter().position(|text| text == "Latency");
            assert_eq!(label.map(|at| texts[at + 1].as_str()), Some(shown), "{texts:?}");
        }
        assert_eq!([840.0, 999.7, 1_170.0].map(layout_text), ["840 µs", "1.00 ms", "1.17 ms"]);
    }

    #[test]
    fn a_slow_check_fills_its_bar() {
        let (ctx, mut state) = test_ctx_and_state();
        connect(&mut state, "{}");
        state.rtt_history = [50, 400].map(Duration::from_millis).into();
        let bars = |state: &AppState, color: Color32| -> Vec<f32> {
            let height = |shape: &egui::Shape| match shape {
                egui::Shape::Rect(bar) if bar.fill == color => Some(bar.rect.height()),
                _ => None,
            };
            painted(&ctx, state).iter().filter_map(height).collect()
        };
        assert_eq!(bars(&state, state.palette.status_warning), [TRACE_SIZE.y]);
        assert_eq!(bars(&state, state.palette.foreground_extra_muted), [TRACE_SIZE.y / 2.0]);
    }

    #[test]
    fn copied_diagnostics_leave_the_host_out() {
        let (_, mut state) = test_ctx_and_state();
        connect(&mut state, r#"{"hostname":"private.lan","version":"0.22.4"}"#);
        let text = diagnostics(&state);
        assert!(text.contains("Server backend: Paseo 0.22.4\n"));
        assert!(text.contains("Network protocol: Paseo\n"));
        assert!(text.contains("hexu UI: "));
        assert!(!text.contains("private.lan"), "{text}");
        state.connection = ConnectionState::Disconnected("ws://private.lan refused".into());
        assert!(!diagnostics(&state).contains("private.lan"));
    }

    #[test]
    fn names_the_hexu_server_and_its_backend() {
        let (ctx, mut state) = test_ctx_and_state();
        state.daemon_url = "ws://speedy3.lan:6767/ws".into();
        for (info, server) in [
            (r#"{"hostname":"speedy3.lan","version":"0.23.0"}"#, None),
            (r#"{"hostname":"speedy3.lan","version":"0.23.0","features":{"turbopaseo":3}}"#, Some("Version unavailable")),
            (
                r#"{"hostname":"speedy3.lan","version":"0.23.0","hexuTag":"hexu-server-v1.0.0","features":{"turbopaseo":3}}"#,
                Some("hexu-server-v1.0.0"),
            ),
            (r#"{"hostname":"speedy3.lan","version":"0.23.0","buildTag":"nightly"}"#, Some("nightly")),
        ] {
            connect(&mut state, info);
            let texts = texts(&ctx, &state);
            let value = |label: &str| texts.iter().position(|text| text == label).map(|at| texts[at + 1].as_str());
            assert_eq!(value("hexu server"), server, "{texts:?}");
            assert_eq!(value("Server backend"), Some("Paseo 0.23.0"), "{texts:?}");

            let copied = diagnostics(&state);
            assert!(copied.contains("Server backend: Paseo 0.23.0\n"), "{copied}");
            match server {
                Some(server) => assert!(copied.contains(&format!("hexu server: {server}\n")), "{copied}"),
                None => assert!(!copied.contains("hexu server"), "{copied}"),
            }
            assert!(!copied.contains("speedy3.lan"), "{copied}");
        }
    }

    #[test]
    fn an_unverified_loopback_connection_does_not_inherit_the_local_release() {
        let (_, mut state) = test_ctx_and_state();
        connect(
            &mut state,
            r#"{"serverId":"remote","hostname":"devbox","version":"0.23.0","features":{"turbopaseo":3}}"#,
        );
        state.daemon_url = "ws://127.0.0.1:6767/ws".into();
        assert!(diagnostics(&state).contains("hexu server: Version unavailable\n"));
    }

    #[test]
    fn formats_ui_version_with_release_tag_or_revision() {
        assert_eq!(
            format_ui_version(Some("hexu-ui-v1.0.0"), "1.0.0", "abcdef123456"),
            "hexu-ui-v1.0.0"
        );
        assert_eq!(
            format_ui_version(Some("v0.23.0-hexu-12"), "1.0.0", "abcdef123456"),
            "1.0.0 · v0.23.0-hexu-12"
        );
        assert_eq!(
            format_ui_version(Some("v0.23.0-hexu-12"), "0.23.0", "abcdef123456"),
            "v0.23.0-hexu-12"
        );
        assert_eq!(
            format_ui_version(Some("nightly"), "1.0.0", "abcdef123456"),
            "1.0.0 · nightly"
        );
        assert_eq!(
            format_ui_version(None, "1.0.0", "510f7c4abcdef"),
            "1.0.0 (510f7c4)"
        );
        assert_eq!(
            format_ui_version(Some(""), "1.0.0", "510f7c4abcdef-dirty"),
            "1.0.0 (510f7c4-dirty)"
        );
        assert_eq!(format_ui_version(None, "1.0.0", ""), "1.0.0");
    }
}
