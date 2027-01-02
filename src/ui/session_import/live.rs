use crate::display::provider_name;
use crate::icons::Icon;
use crate::session_import::live::Progress;
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, badge, card, checkbox, confirm_dialog, loading_row, muted,
    notice, paint_hairline, tooltip,
};
use egui::{Align, Layout, Rect, RichText, Ui, Vec2};
use fastframe_fonts::Weight;

pub(in crate::ui) fn show(ui: &mut Ui, p: &Palette, state: &mut AppState, setup: bool) {
    if !state.features().live_cli_sessions || !state.live_cli.visible(setup) {
        return;
    }
    let live = &mut state.live_cli;
    let (mut refresh, mut start, mut open) = (false, false, None);
    card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(
                RichText::new("Running CLI sessions")
                    .font(ui_font(Weight::SemiBold, 14.0))
                    .color(p.foreground),
            );
            if live.loading {
                loading_row(ui, p, "Looking for open terminals…");
            } else if !live.busy && !live.confirming {
                refresh = TextButton::new(ButtonKind::Secondary, "Re-scan")
                    .icon(Icon::RefreshCw)
                    .show(ui, p)
                    .clicked();
            }
            if setup
                && !live.busy
                && TextButton::new(ButtonKind::Secondary, "Skip for now")
                    .show(ui, p)
                    .clicked()
            {
                live.skipped = true;
                live.confirming = false;
            }
        });
        for warning in &live.warnings {
            ui.add_space(6.0);
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, warning);
        }
        if live.rows.is_empty() {
            return;
        }
        let locked = live.busy || live.confirming;
        ui.add_space(8.0);
        let row_height = ui_row(80.0);
        egui::ScrollArea::vertical()
            .id_salt("running_cli")
            .max_height(ui_row(246.0))
            .show_rows(ui, row_height, live.rows.len(), |ui, range| {
                let first = range.start;
                for (offset, row) in live.rows[range].iter_mut().enumerate() {
                    let row_width = ui.available_width();
                    ui.allocate_ui_with_layout(
                        Vec2::new(row_width, row_height),
                        Layout::top_down(Align::Min),
                        |ui| {
                            if first + offset > 0 {
                                let top = ui.cursor().min;
                                paint_hairline(
                                    ui,
                                    p,
                                    Rect::from_min_size(top, Vec2::new(row_width, 1.0)),
                                );
                            }
                            ui.add_space(4.0);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            ui.push_id(&row.token, |ui| {
                                ui.horizontal(|ui| {
                                    let name = if row.provider == "claude" {
                                        "Claude Code".into()
                                    } else {
                                        provider_name(&state.providers, &row.provider)
                                    };
                                    badge(ui, p, Tone::Accent, &name);
                                    let pid = format!("PID {}", row.pid);
                                    ui.add_enabled_ui(
                                        !locked
                                            && row.importable
                                            && (row.can_close || live.keep_open)
                                            && matches!(row.progress, Progress::Ready),
                                        |ui| {
                                            let before = row.selected;
                                            checkbox(ui, p, &mut row.selected, &pid);
                                            live.selected = (live.selected
                                                + usize::from(row.selected))
                                            .saturating_sub(usize::from(before));
                                        },
                                    );
                                    if let Some(title) = &row.title {
                                        let resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(title)
                                                    .font(ui_font(Weight::Medium, 13.0))
                                                    .color(p.foreground),
                                            )
                                            .truncate(),
                                        );
                                        tooltip(resp, p, title, None);
                                    }
                                });
                                let cwd_resp =
                                    ui.add(egui::Label::new(muted(p, &row.cwd)).truncate());
                                tooltip(cwd_resp, p, &row.cwd, None);
                                match &row.progress {
                                    Progress::Done(id) => {
                                        if TextButton::new(
                                            ButtonKind::Ghost,
                                            "Already in Hexu · Open",
                                        )
                                        .show(ui, p)
                                        .clicked()
                                        {
                                            open = Some(id.clone());
                                        }
                                    }
                                    status => {
                                        let (tone, text) = match status {
                                            Progress::Failed(reason) => {
                                                (Tone::Danger, reason.as_str())
                                            }
                                            Progress::Running if live.keep_open => {
                                                (Tone::Info, "Importing snapshot…")
                                            }
                                            Progress::Running => (
                                                Tone::Info,
                                                "Waiting for the turn to finish, then importing and closing…",
                                            ),
                                            Progress::Queued => (Tone::Neutral, "Queued"),
                                            _ if row.reason.is_some() => (
                                                Tone::Warning,
                                                row.reason.as_deref().unwrap_or_default(),
                                            ),
                                            _ => (Tone::Success, "Running"),
                                        };
                                        let resp = ui.add(
                                            egui::Label::new(
                                                RichText::new(text)
                                                    .font(ui_font(Weight::Regular, 12.0))
                                                    .color(p.status_text(
                                                        tone.color(p),
                                                        p.surface1,
                                                    )),
                                            )
                                            .truncate(),
                                        );
                                        tooltip(resp, p, text, None);
                                    }
                                }
                            });
                        },
                    );
                }
            });
        if live.selectable == 0 {
            return;
        }
        ui.add_enabled_ui(!locked, |ui| {
            ui.add_space(8.0);
            let before = live.keep_open;
            checkbox(
                ui,
                p,
                &mut live.keep_open,
                "Import snapshot only (keep terminal open)",
            );
            if live.keep_open != before {
                for row in &mut live.rows {
                    if !row.can_close && row.importable && matches!(row.progress, Progress::Ready) {
                        live.selected = (live.selected + usize::from(live.keep_open))
                            .saturating_sub(usize::from(row.selected));
                        row.selected = live.keep_open;
                    }
                }
            }
            ui.add_space(4.0);
            if live.keep_open {
                notice(
                    ui,
                    p,
                    Icon::TriangleAlert,
                    Tone::Warning,
                    "Both apps can write to this session. Their histories may diverge.",
                );
            } else {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Import into Hexu and close the external session gracefully (recommended).",
                    ))
                    .wrap(),
                );
            }
            ui.add_space(8.0);
            if TextButton::new(ButtonKind::Primary, "Import and resume selected")
                .enabled(live.selected > 0)
                .show(ui, p)
                .clicked()
            {
                if live.keep_open {
                    start = true;
                } else {
                    live.confirming = true;
                }
            }
        });
    });
    ui.add_space(12.0);
    if live.confirming {
        let pids: Vec<String> = live
            .rows
            .iter()
            .filter(|r| r.selected)
            .map(|r| r.pid.to_string())
            .collect();
        let ids = pids.join(", ");
        let (title, body) = if pids.len() == 1 {
            (
                "Import and close selected session?",
                format!(
                    "Hexu will verify the imported history before asking this process to exit gracefully (PID {ids}). Leave the terminal idle until this finishes."
                ),
            )
        } else {
            (
                "Import and close selected sessions?",
                format!(
                    "Hexu will verify the imported history before asking these processes to exit gracefully (PIDs {ids}). Leave the terminals idle until this finishes."
                ),
            )
        };
        let content = |ui: &mut Ui| {
            ui.add(egui::Label::new(muted(p, &body)).wrap());
        };
        if let Some(answer) = confirm_dialog(
            ui.ctx(),
            p,
            "live_handoff",
            440.0,
            title,
            content,
            TextButton::new(ButtonKind::Primary, "Import and close"),
        ) {
            live.confirming = false;
            start = answer;
        }
    }
    if let Some(id) = open {
        if setup {
            live.focus = Some(id);
        } else {
            state.select_agent(id);
        }
    } else if refresh {
        state.scan_live(true);
    } else if start {
        state.start_handoffs();
    }
}
