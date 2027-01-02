use super::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, Tone, badge, busy_button, cached_no_wrap_galley, card,
    hairline, loading_row, muted, notice, paint_hairline, pointer_in, segmented_control, tooltip,
};
use crate::client::{
    UiCommand,
    mcp::{Preview, Probe, Reply, Source},
    next_req_id,
};
use crate::display::{plural, single_line_summary};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};
use crate::time::Instant;
use egui::{Align, Layout, RichText, Ui};
use fastframe_fonts::Weight;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(crate) struct State {
    source: Source,
    pending: Option<(String, Instant)>,
    includes_stdio: bool,
    preview: Option<Preview>,
    probe: Option<(usize, String, Probe)>,
    probing: Option<usize>,
    failed: bool,
    failed_message: Option<&'static str>,
}

impl State {
    pub(crate) fn receive(&mut self, id: &str, reply: Reply) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == id)
        {
            return false;
        }
        self.pending = None;
        let index = self.probing.take();
        match reply {
            Reply::Preview(preview) => {
                self.includes_stdio = preview
                    .entries
                    .iter()
                    .any(|entry| entry.transport == "stdio");
                self.preview = Some(preview);
                self.probe = None;
                self.failed = false;
                self.failed_message = None;
            }
            Reply::Probe(probe) => {
                self.probe = index.and_then(|index| {
                    let name = self
                        .preview
                        .as_ref()?
                        .entries
                        .iter()
                        .find(|entry| entry.index == index)
                        .map(|entry| server_display_name(&entry.name))?;
                    Some((index, name, probe))
                });
                self.failed = false;
                self.failed_message = None;
            }
            Reply::Failed => {
                self.failed = true;
                self.failed_message = Some("MCP request failed.");
            }
        }
        true
    }

    pub(crate) fn send_failed(&mut self) {
        self.pending = None;
        self.probing = None;
        self.failed = true;
        self.failed_message = Some("MCP request failed.");
    }

    fn timed_out(&mut self) {
        self.pending = None;
        self.probing = None;
        self.failed = true;
        self.failed_message = Some("MCP request timed out. Try again.");
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut State,
    supported: bool,
) -> Option<UiCommand> {
    super::settings::group_heading(
        ui,
        p,
        Icon::Network,
        "MCP",
        "Preview MCP servers configured on this host.",
    );
    if !supported {
        card(ui, p, |ui| {
            ui.add(egui::Label::new(muted(p, "Connect to a host that supports MCP settings.")).wrap());
        });
        return None;
    }
    if let Some((_, started)) = &state.pending {
        let remaining = REQUEST_TIMEOUT.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            state.timed_out();
        } else {
            crate::pane::changes_in_duration(remaining);
            ui.ctx().request_repaint_after(remaining);
        }
    }
    let mut command = None;
    card(ui, p, |ui| {
        let pending = state.pending.is_some();
        let previewing = pending && state.probing.is_none();
        ui.add_enabled_ui(!pending, |ui| {
            let sources = [
                (Source::Desktop, "Desktop JSON"),
                (Source::CliJson, "CLI JSON"),
                (Source::Toml, "CLI TOML"),
                (Source::Editor, "Editor JSON"),
            ];
            if let Some(next) = segmented_control(ui, p, &sources, state.source) {
                state.source = next;
                state.preview = None;
                state.probe = None;
                state.failed = false;
                state.failed_message = None;
            }
        });
        ui.add_space(10.0);
        let ready_count = state
            .preview
            .as_ref()
            .filter(|preview| preview.status == "ready" && !preview.entries.is_empty())
            .map(|preview| preview.entries.len());
        ui.with_layout(Layout::left_to_right(Align::Center).with_main_wrap(true), |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            let preview_btn = busy_button(
                TextButton::new(ButtonKind::Secondary, "Preview import"),
                previewing,
            )
            .enabled(!pending);
            if preview_btn.show(ui, p).clicked() && !pending {
                let request_id = next_req_id("mcp-client");
                state.pending = Some((request_id.clone(), Instant::now()));
                state.preview = None;
                state.probe = None;
                state.failed = false;
                state.failed_message = None;
                command = Some(UiCommand::McpPreview {
                    request_id,
                    source: state.source,
                });
            }
            if pending {
                loading_row(
                    ui,
                    p,
                    if state.probing.is_some() {
                        "Testing connection…"
                    } else {
                        "Reading configuration…"
                    },
                );
            } else if let Some(count) = ready_count {
                ui.label(muted(p, plural(count, "server")));
            }
        });
        if state.failed {
            ui.add_space(10.0);
            notice(
                ui,
                p,
                Icon::CircleAlert,
                Tone::Danger,
                state.failed_message.unwrap_or("MCP request failed."),
            );
        }
        let Some(preview) = &state.preview else {
            if !pending && !state.failed {
                ui.add_space(10.0);
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Choose a source above and run a preview to inspect configured MCP servers.",
                    ))
                    .wrap(),
                );
            }
            return;
        };
        ui.add_space(10.0);
        match preview.status.as_str() {
            "ready" => {}
            "missing" => {
                notice(
                    ui,
                    p,
                    Icon::Info,
                    Tone::Neutral,
                    "Configuration file not found on this host.",
                );
                return;
            }
            _ => {
                notice(
                    ui,
                    p,
                    Icon::CircleAlert,
                    Tone::Danger,
                    "Could not read the configuration.",
                );
                return;
            }
        }
        if preview.entries.is_empty() {
            ui.add(egui::Label::new(muted(p, "No supported MCP servers found.")).wrap());
        }
        if let Some(skipped) = preview.skipped.filter(|count| *count > 0) {
            if preview.entries.is_empty() {
                ui.add_space(4.0);
            }
            ui.add(egui::Label::new(muted(p, format!("{} skipped.", plural(skipped, "entry")))).wrap());
        }
        if state.includes_stdio {
            ui.add_space(6.0);
            notice(
                ui,
                p,
                Icon::TriangleAlert,
                Tone::Warning,
                "Testing a stdio server runs its configured command on the host.",
            );
        }
        if let Some((_, name, result)) = &state.probe {
            ui.add_space(8.0);
            let (icon, tone) = probe_style(result);
            notice(
                ui,
                p,
                icon,
                tone,
                &format!("{name} · {}", probe_text(result)),
            );
        }
        if preview.entries.is_empty() {
            return;
        }
        ui.add_space(10.0);
        hairline(ui, p);
        ui.add_space(2.0);
        let row_height = ui_row(CONTROL_HEIGHT) + 8.0;
        let name_font = ui_font(Weight::Medium, 13.0);
        egui::ScrollArea::vertical()
            .id_salt("mcp-preview")
            .max_height(ui_row(280.0))
            .show_rows(ui, row_height, preview.entries.len(), |ui, rows| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let first = rows.start;
                for (offset, entry) in preview.entries[rows].iter().enumerate() {
                    let display_name = server_display_name(&entry.name);
                    let transport = single_line_summary(&entry.transport, 40);
                    ui.push_id(entry.index, |ui| {
                        let resp = ui.allocate_ui_with_layout(
                            egui::Vec2::new(ui.available_width(), row_height),
                            Layout::right_to_left(Align::Center),
                            |ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                if let Some(id) = &preview.preview_id {
                                    let probing_this = state.probing == Some(entry.index);
                                    let btn = busy_button(
                                        TextButton::new(ButtonKind::Secondary, "Test connection"),
                                        probing_this,
                                    )
                                    .enabled(state.pending.is_none());
                                    if btn.show(ui, p).clicked() && state.pending.is_none() {
                                        let request_id = next_req_id("mcp-client");
                                        state.pending = Some((request_id.clone(), Instant::now()));
                                        state.probing = Some(entry.index);
                                        state.probe = None;
                                        state.failed = false;
                                        state.failed_message = None;
                                        command = Some(UiCommand::McpProbe {
                                            request_id,
                                            preview_id: id.clone(),
                                            index: entry.index,
                                        });
                                    }
                                }
                                if !transport.is_empty() {
                                    badge(ui, p, Tone::Neutral, &transport);
                                }
                                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                                    let room = ui.available_width();
                                    let label_resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(&display_name)
                                                .font(name_font.clone())
                                                .color(p.foreground),
                                        )
                                        .truncate(),
                                    );
                                    if pointer_in(ui, label_resp.rect) {
                                        let full_w = cached_no_wrap_galley(
                                            ui.painter(),
                                            &display_name,
                                            name_font.clone(),
                                            p.foreground,
                                        )
                                        .size()
                                        .x;
                                        if full_w > room + 1.0 {
                                            tooltip(label_resp, p, &display_name, None);
                                        }
                                    }
                                });
                            },
                        );
                        if first + offset > 0 {
                            let r = resp.response.rect;
                            paint_hairline(
                                ui,
                                p,
                                egui::Rect::from_min_size(r.min, egui::Vec2::new(r.width(), 1.0)),
                            );
                        }
                    });
                }
            });
    });
    command
}

fn server_display_name(raw: &str) -> String {
    let clean = single_line_summary(raw, 160);
    if clean.is_empty() {
        "Unnamed server".to_owned()
    } else {
        clean
    }
}

fn probe_style(result: &Probe) -> (Icon, Tone) {
    match result.status.as_str() {
        "connected" => (Icon::Check, Tone::Success),
        "authorization_required" | "preview_expired" | "busy" => (Icon::TriangleAlert, Tone::Warning),
        _ => (Icon::CircleAlert, Tone::Danger),
    }
}

fn probe_text(result: &Probe) -> String {
    match result.status.as_str() {
        "connected" => result.details.as_ref().map_or_else(
            || "Connected.".into(),
            |details| {
                format!(
                    "Connected. {}, {}, {}{}.",
                    plural(details.tools, "tool"),
                    plural(details.resources, "resource"),
                    plural(details.templates, "URI template"),
                    if details.truncated {
                        " (partial listing)"
                    } else {
                        ""
                    },
                )
            },
        ),
        "authorization_required" => "Authorization required by the server.".into(),
        "credentials_rejected" => "The server rejected the configured credential.".into(),
        "credentials_missing" => "The configured credential is missing on the host.".into(),
        "preview_expired" => "Preview expired. Run the preview again.".into(),
        "busy" => "A connection test is already running.".into(),
        _ => "Connection test failed.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_replies_from_a_previous_preview() {
        let mut state = State {
            pending: Some(("current".into(), Instant::now())),
            ..Default::default()
        };
        assert!(!state.receive("old", Reply::Failed));
        assert_eq!(
            state.pending.as_ref().map(|(id, _)| id.as_str()),
            Some("current")
        );
        assert!(state.receive("current", Reply::Failed));
        assert!(state.failed);
    }

    #[test]
    fn probe_matches_entry_index_when_earlier_entries_were_skipped() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = State {
            preview: Some(Preview {
                status: "ready".into(),
                preview_id: Some("p1".into()),
                skipped: Some(2),
                entries: vec![crate::client::mcp::PreviewEntry {
                    index: 2,
                    name: "linear".into(),
                    transport: "http".into(),
                }],
            }),
            probe: Some((
                2,
                "linear".into(),
                Probe {
                    status: "connected".into(),
                    details: None,
                },
            )),
            ..Default::default()
        };
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            ui.set_width(600.0);
            show(ui, &p, &mut state, true);
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        let labels: Vec<_> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value()))
            .collect();
        assert!(
            labels.iter().any(|text| text.contains("linear · Connected.")),
            "{labels:?}"
        );
        output.drop_without_applying_deltas();
    }

    #[test]
    fn large_mcp_preview_virtualizes_rows_and_sanitizes_names() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = State {
            preview: Some(Preview {
                status: "ready".into(),
                preview_id: Some("p1".into()),
                skipped: None,
                entries: (0..100)
                    .map(|i| crate::client::mcp::PreviewEntry {
                        index: i,
                        name: if i == 0 {
                            "server-0\nline-two".into()
                        } else {
                            format!("server-{i}")
                        },
                        transport: "http".into(),
                    })
                    .collect(),
            }),
            ..Default::default()
        };
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(640.0, 600.0),
            )),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            ui.set_width(600.0);
            show(ui, &p, &mut state, true);
        });
        let update = output.platform_output.accesskit_update.take().unwrap();
        let labels: Vec<_> = update
            .nodes
            .iter()
            .filter_map(|(_, node)| node.label().or_else(|| node.value()))
            .collect();
        assert!(labels.iter().any(|l| *l == "100 servers"), "{labels:?}");
        assert!(labels.iter().any(|l| *l == "server-0 line-two"), "{labels:?}");
        let test_buttons = labels.iter().filter(|l| **l == "Test connection").count();
        assert!(
            test_buttons > 0 && test_buttons < 20,
            "expected virtualized MCP rows, got {test_buttons}"
        );
        output.drop_without_applying_deltas();
    }
}
