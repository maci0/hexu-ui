use crate::{
    ask::Ask,
    icons::Icon,
    protocol::TerminalControlOwner,
    state::{AppState, ConnectionState},
    theme::ui_row,
    ui::widgets::{
        ButtonKind, CONTROL_HEIGHT, TextButton, Tone, badge, badge_width, hairline, tooltip,
    },
};
use egui::{Align, CornerRadius, Layout, Vec2};

#[allow(dead_code)]
pub(super) fn show(ui: &mut egui::Ui, state: &AppState, terminal_id: &str) {
    let _ = show_with_corners(ui, state, terminal_id, CornerRadius::ZERO);
}

/// Paints the terminal handoff bar when the host reports agent/user handoff metadata.
/// Returns `true` when the banner was rendered.
pub(super) fn show_with_corners(
    ui: &mut egui::Ui,
    state: &AppState,
    terminal_id: &str,
    corners: CornerRadius,
) -> bool {
    // COMPAT(terminalHandoff): older hosts keep their existing shared terminal input.
    if !state.features().terminal_handoff
        || !matches!(state.connection, ConnectionState::Connected(_))
    {
        return false;
    }
    let Some(handoff) = state
        .terminal_tabs
        .entries
        .iter()
        .find(|terminal| terminal.id == terminal_id)
        .and_then(|terminal| terminal.handoff.as_ref())
    else {
        return false;
    };

    let p = state.palette;
    let prev_gap_y = ui.spacing().item_spacing.y;
    ui.spacing_mut().item_spacing.y = 0.0;
    let top_corners = CornerRadius {
        nw: corners.nw,
        ne: corners.ne,
        sw: 0,
        se: 0,
    };
    let row_h = ui_row(CONTROL_HEIGHT);
    let banner = egui::Frame::new()
        .fill(p.surface1)
        .corner_radius(top_corners)
        .inner_margin(egui::Margin::symmetric(12, 6))
        .show(ui, |ui| {
            ui.set_width(ui.available_width().max(0.0));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                let (status_tone, status_label, icon, label, tip, owner) = match handoff.owner {
                    TerminalControlOwner::Agent => (
                        Tone::Info,
                        "Agent in control",
                        Icon::Keyboard,
                        "Take control",
                        "Take keyboard input from the agent in this terminal",
                        TerminalControlOwner::User,
                    ),
                    TerminalControlOwner::User => (
                        Tone::Success,
                        "You have control",
                        Icon::Bot,
                        "Hand back to agent",
                        "Return terminal control to the agent",
                        TerminalControlOwner::Agent,
                    ),
                };
                centered_badge(ui, &p, row_h, status_tone, status_label);
                let toggle = TextButton::new(ButtonKind::Secondary, label)
                    .icon(icon)
                    .show(ui, &p);
                if tooltip(toggle, &p, tip, None).clicked() {
                    state.ask(Ask::TerminalHandoff {
                        terminal_id: terminal_id.to_owned(),
                        owner: Some(owner),
                    });
                }
                if handoff.can_promote {
                    let promote = TextButton::new(ButtonKind::Ghost, "Run in background")
                        .icon(Icon::ArrowRight)
                        .show(ui, &p);
                    if tooltip(
                        promote,
                        &p,
                        "Keep this command running in the background while the agent continues",
                        None,
                    )
                    .clicked()
                    {
                        state.ask(Ask::TerminalHandoff {
                            terminal_id: terminal_id.to_owned(),
                            owner: None,
                        });
                    }
                }
                if handoff.promoted {
                    centered_badge(ui, &p, row_h, Tone::Info, "Background job");
                }
            });
        });
    if let Some(g) = p.glass
        && (top_corners.nw > 0 || top_corners.ne > 0)
    {
        super::glass::paint_top_specular_rim(
            ui.painter(),
            banner.response.rect,
            f32::from(top_corners.nw.max(top_corners.ne)),
            g.rim_top.gamma_multiply(0.75),
        );
    }
    hairline(ui, &p);
    ui.spacing_mut().item_spacing.y = prev_gap_y;
    true
}

/// Keeps inline status badges vertically centered alongside `CONTROL_HEIGHT` buttons inside
/// `horizontal_wrapped` toolbars while reporting their true width so wrapping stays accurate.
fn centered_badge(
    ui: &mut egui::Ui,
    p: &crate::theme::Palette,
    row_height: f32,
    tone: Tone,
    text: &str,
) {
    let width = badge_width(ui, text);
    ui.allocate_ui_with_layout(
        Vec2::new(width, row_height),
        Layout::left_to_right(Align::Center),
        |ui| {
            let resp = badge(ui, p, tone, text);
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text));
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::protocol::{ServerFeatures, ServerInfo, TerminalHandoffInfo, TerminalInfo};

    fn run_handoff(state: &AppState, terminal_id: &str) -> (bool, Vec<String>) {
        let ctx = egui::Context::default();
        let mut shown = false;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(640.0, 120.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            shown = show_with_corners(ui, state, terminal_id, CornerRadius::ZERO);
        });
        out.textures_delta.clear();
        let texts = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        (shown, texts)
    }

    #[test]
    fn hides_banner_when_unsupported_or_disconnected() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.terminal_tabs.entries.push(TerminalInfo {
            id: "term-1".into(),
            name: "shell".into(),
            handoff: Some(TerminalHandoffInfo {
                owner: TerminalControlOwner::Agent,
                can_promote: true,
                promoted: false,
            }),
            ..Default::default()
        });
        assert!(!run_handoff(&state, "term-1").0);

        state.connection = ConnectionState::Connected(ServerInfo {
            features: ServerFeatures {
                terminal_handoff: false,
                ..Default::default()
            },
            ..Default::default()
        });
        assert!(!run_handoff(&state, "term-1").0);
    }

    #[test]
    fn renders_owner_badge_and_handoff_controls_for_agent_and_user() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel::<UiCommand>();
        let (_ev_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(ServerInfo {
            features: ServerFeatures {
                terminal_handoff: true,
                ..Default::default()
            },
            ..Default::default()
        });
        state.terminal_tabs.entries.push(TerminalInfo {
            id: "term-1".into(),
            name: "shell".into(),
            handoff: Some(TerminalHandoffInfo {
                owner: TerminalControlOwner::Agent,
                can_promote: true,
                promoted: false,
            }),
            ..Default::default()
        });

        let (shown, texts) = run_handoff(&state, "term-1");
        assert!(shown);
        assert!(texts.iter().any(|t| t == "Agent in control"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Take control"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Run in background"), "{texts:?}");

        state.terminal_tabs.entries[0].handoff = Some(TerminalHandoffInfo {
            owner: TerminalControlOwner::User,
            can_promote: false,
            promoted: true,
        });
        let (shown, texts) = run_handoff(&state, "term-1");
        assert!(shown);
        assert!(texts.iter().any(|t| t == "You have control"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Hand back to agent"), "{texts:?}");
        assert!(texts.iter().any(|t| t == "Background job"), "{texts:?}");
    }

    #[test]
    fn narrow_pane_wraps_badges_within_available_width() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(ServerInfo {
            features: ServerFeatures {
                terminal_handoff: true,
                ..Default::default()
            },
            ..Default::default()
        });
        state.terminal_tabs.entries.push(TerminalInfo {
            id: "term-1".into(),
            name: "shell".into(),
            handoff: Some(TerminalHandoffInfo {
                owner: TerminalControlOwner::User,
                can_promote: true,
                promoted: true,
            }),
            ..Default::default()
        });

        let ctx = egui::Context::default();
        let pane_w = 240.0;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(pane_w, 160.0),
            )),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            assert!(show_with_corners(ui, &state, "term-1", CornerRadius::ZERO));
        });
        out.textures_delta.clear();
        for shape in &out.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                let right = t.pos.x + t.galley.size().x;
                assert!(
                    right <= pane_w + 1.0,
                    "handoff text {:?} overflowed narrow pane: right={right} > {pane_w}",
                    t.galley.text()
                );
            }
        }
    }
}
