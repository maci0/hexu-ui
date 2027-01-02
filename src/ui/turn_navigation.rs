use crate::ask::Ask;
use crate::client::UiCommand;
use crate::icons::Icon;
use crate::protocol::ForkContext;
use crate::state::{AgentTimeline, AppState, TimelineRowKind};
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, badge_width, confirm_removal,
    paint_icon, paint_truncated_text, tooltip,
};
use egui::{Align, Color32, CornerRadius, Layout, Margin, Pos2, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use serde_json::Value;

pub(crate) fn can_fork(state: &AppState, agent_id: &str) -> bool {
    !cfg!(target_arch = "wasm32")
        && state.features().agent_fork_context
        && source_workspace(state, agent_id).is_some()
}

fn source_workspace<'a>(state: &'a AppState, agent_id: &str) -> Option<&'a str> {
    let id = state
        .agents
        .get(agent_id)?
        .snapshot
        .workspace_id
        .as_deref()?;
    state.workspaces.contains_key(id).then_some(id)
}

/// The message that ends the turn of `prompt`, or the latest turn. A turn that still runs has no end yet.
pub(crate) fn fork_message(
    rows: &[crate::state::TimelineRow],
    prompt: Option<u64>,
    running: bool,
) -> Result<String, &'static str> {
    let (_, turn, latest) = super::execution_timeline::prompt_turn(rows, prompt)?;
    if running && latest {
        return Err("The turn is still running.");
    }
    turn.iter()
        .rev()
        .find_map(|row| match &row.kind {
            TimelineRowKind::Assistant { message_id: Some(id), .. } if !id.is_empty() => Some(id.clone()),
            _ => None,
        })
        .ok_or("The turn has no reply to fork from.")
}

impl AppState {
    pub(crate) fn fork_turn(&mut self, agent_id: &str, message_id: String) {
        if !can_fork(self, agent_id) || self.pending_turn_fork.is_some() || self.creating {
            return;
        }
        if !self.new_workspace.prompt.trim().is_empty()
            || !self.new_workspace_images.is_empty()
            || self.new_workspace.fork_context.is_some()
        {
            self.show_toast(Toast::warning(
                "Finish or clear the current new chat draft first",
            ));
            return;
        }
        let request = Ask::ForkTurn {
            agent_id: agent_id.to_owned(),
            message_id: message_id.clone(),
        };
        if self.try_send_cmd(UiCommand::Ask(request)) {
            self.pending_turn_fork = Some((agent_id.to_owned(), message_id));
        } else {
            self.show_toast(Toast::failed("Could not request the turn fork"));
        }
    }

    pub(crate) fn finish_turn_fork(
        &mut self,
        agent_id: String,
        message_id: String,
        output: Result<Value, String>,
    ) {
        if !self
            .pending_turn_fork
            .as_ref()
            .is_some_and(|(agent, message)| agent == &agent_id && message == &message_id)
        {
            return;
        }
        self.pending_turn_fork = None;
        let context = match output.and_then(|value| {
            if value.get("agentId").and_then(Value::as_str) != Some(agent_id.as_str())
                || value.get("boundaryMessageId").and_then(Value::as_str)
                    != Some(message_id.as_str())
            {
                return Err("The service returned history for a different turn".to_owned());
            }
            ForkContext::from_response(&value)
                .ok_or_else(|| "No chat history was returned".to_owned())
        }) {
            Ok(context) => context,
            Err(reason) => {
                self.show_toast(Toast::failed("Could not fork the turn").detail(reason));
                return;
            }
        };
        let Some(workspace) = source_workspace(self, &agent_id).map(str::to_owned) else {
            return;
        };
        if self.active_view != crate::state::ActiveView::Conversation
            || !self.shows_conversation(&agent_id)
        {
            self.show_toast(Toast::warning(
                "Return to the source chat to fork this turn",
            ));
            return;
        }
        if self.creating
            || !self.new_workspace.prompt.trim().is_empty()
            || !self.new_workspace_images.is_empty()
            || self.new_workspace.fork_context.is_some()
        {
            self.show_toast(Toast::warning(
                "Finish or clear the current new chat draft first",
            ));
            return;
        }
        let source = &self.agents[&agent_id].snapshot;
        self.new_workspace = crate::state::NewWorkspaceDraft {
            workspace_id: Some(workspace.clone()),
            cwd: source.cwd.clone(),
            provider: source.provider.clone(),
            model: source.model.clone(),
            mode_id: source.current_mode_id.clone(),
            thinking_option_id: source.thinking_option_id.clone(),
            provider_options: source.options.clone().unwrap_or_default(),
            fork_context: Some(context),
            ..Default::default()
        };
        self.open_new_agent_in_workspace(Some(workspace));
        self.focus_composer = true;
    }

    pub(crate) fn jump_to_previous_turn(&mut self, agent_id: &str, row_id: u64) {
        self.pending_timeline_jump = None;
        self.pending_previous_turn = Some((agent_id.to_owned(), row_id));
        self.changes.pane(crate::pane::Pane::Conversation);
    }
}

#[derive(Default)]
pub(super) struct PreviousTurn {
    pub row: Option<u64>,
    pub fetch: bool,
}

/// Keep the source row fixed across page arrivals and jump only once its predecessor exists.
pub(super) fn resolve_previous_turn(
    pending: &mut Option<(String, u64)>,
    agent_id: &str,
    timeline: &AgentTimeline,
    active: bool,
) -> PreviousTurn {
    let mut result = PreviousTurn::default();
    let Some((_, row_id)) = pending
        .as_ref()
        .filter(|(agent, _)| active && agent == agent_id)
    else {
        return result;
    };
    if timeline.is_fetching() || timeline.is_fetching_older() {
        return result;
    }
    if let Some(index) = timeline.rows.iter().position(|row| row.id == *row_id) {
        result.row = timeline
            .last_user_index(index)
            .map(|index| timeline.rows[index].id);
        result.fetch =
            result.row.is_none() && timeline.older_than().is_some() && timeline.error.is_none();
        if result.fetch {
            return result;
        }
    }
    *pending = None;
    result
}

pub(super) fn previous_button(ui: &mut Ui, palette: &Palette) -> bool {
    IconButton::new(Icon::ArrowUp, "Previous turn")
        .small()
        .show(ui, palette)
        .clicked()
}

pub(super) fn fork_button(ui: &mut Ui, palette: &Palette) -> bool {
    IconButton::new(Icon::GitFork, "Fork from here")
        .small()
        .show(ui, palette)
        .clicked()
}

fn panel_radius(palette: &Palette) -> CornerRadius {
    if palette.win2k || palette.macos9 || palette.nextstep {
        CornerRadius::ZERO
    } else if palette.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(8)
    }
}

fn panel_fill(palette: &Palette) -> Color32 {
    if let Some(g) = palette.glass {
        Color32::from_rgba_unmultiplied(
            palette.surface1.r(),
            palette.surface1.g(),
            palette.surface1.b(),
            g.card_alpha,
        )
    } else {
        palette.surface1
    }
}

pub(super) fn show_fork_context(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let confirm_key = ui.make_persistent_id("confirm_remove_fork_context");
    if state.new_workspace.fork_context.is_none() {
        ui.data_mut(|data| data.remove::<bool>(confirm_key));
        return;
    }

    let mut confirming = if state.creating {
        ui.data_mut(|data| data.remove::<bool>(confirm_key));
        false
    } else {
        ui.data(|data| data.get_temp::<bool>(confirm_key))
            .unwrap_or(false)
    };

    let column = crate::ui::composer::composer_column(ui, state);
    let radius = panel_radius(palette);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(column)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            ui.set_width(column.width());
            let shown = egui::Frame::new()
                .fill(panel_fill(palette))
                .stroke(Stroke::new(1.0, palette.border))
                .corner_radius(radius)
                .inner_margin(Margin::symmetric(10, 4))
                .show(ui, |ui| {
                    let row_w = ui.available_width();
                    let row_h = ui_row(CONTROL_HEIGHT);
                    ui.allocate_ui_with_layout(
                        Vec2::new(row_w, row_h),
                        Layout::right_to_left(Align::Center),
                        |ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            if !state.creating {
                                if confirming {
                                    if let Some(remove) = confirm_removal(ui, palette, "Remove") {
                                        if remove {
                                            state.new_workspace.fork_context = None;
                                        }
                                        confirming = false;
                                    }
                                } else if IconButton::new(Icon::X, "Remove forked history")
                                    .small()
                                    .danger()
                                    .show(ui, palette)
                                    .clicked()
                                {
                                    confirming = true;
                                }
                            }

                            let left_w = ui.available_width().max(0.0);
                            let icon_size = icon_px(14.0);
                            if left_w >= icon_size {
                                let (rect, resp) = ui.allocate_exact_size(
                                    Vec2::new(left_w, row_h),
                                    Sense::hover(),
                                );
                                let cy = rect.center().y;
                                paint_icon(
                                    ui,
                                    Icon::GitFork,
                                    Pos2::new(rect.left() + icon_size * 0.5, cy),
                                    14.0,
                                    palette.accent_text(),
                                );
                                let text_left = rect.left() + icon_size + 6.0;
                                let text_room = (rect.right() - text_left).max(0.0);
                                if text_room > 0.0 {
                                    paint_truncated_text(
                                        ui.painter(),
                                        text_left,
                                        cy,
                                        text_room,
                                        "Forked chat history attached",
                                        ui_font(Weight::Regular, 12.0),
                                        palette.status_text(
                                            palette.foreground_muted,
                                            palette.surface1,
                                        ),
                                    );
                                }
                                tooltip(
                                    resp,
                                    palette,
                                    "The next message will start with the forked chat history",
                                    None,
                                );
                            }
                        },
                    );
                });
            if let Some(g) = palette.glass {
                super::glass::paint_glass_overlay_chrome(
                    ui.painter(),
                    shown.response.rect,
                    f32::from(radius.nw),
                    g,
                    0.72,
                );
            }
        },
    );

    ui.data_mut(|data| {
        if confirming && state.new_workspace.fork_context.is_some() {
            data.insert_temp(confirm_key, true);
        } else {
            data.remove::<bool>(confirm_key);
        }
    });
}

pub(super) fn compaction_label(status: &str) -> &'static str {
    let status = status.trim();
    if status.eq_ignore_ascii_case("loading")
        || status.eq_ignore_ascii_case("running")
        || status.eq_ignore_ascii_case("in_progress")
    {
        "Compacting context"
    } else if status.eq_ignore_ascii_case("failed") || status.eq_ignore_ascii_case("error") {
        "Context compaction failed"
    } else if status.eq_ignore_ascii_case("canceled") || status.eq_ignore_ascii_case("cancelled") {
        "Context compaction canceled"
    } else {
        "Context compacted"
    }
}

fn compaction_status_badge(status: &str) -> (Tone, &'static str) {
    let status = status.trim();
    if status.eq_ignore_ascii_case("loading")
        || status.eq_ignore_ascii_case("running")
        || status.eq_ignore_ascii_case("in_progress")
    {
        (Tone::Accent, "Running")
    } else if status.eq_ignore_ascii_case("failed") || status.eq_ignore_ascii_case("error") {
        (Tone::Danger, "Failed")
    } else if status.eq_ignore_ascii_case("canceled") || status.eq_ignore_ascii_case("cancelled") {
        (Tone::Warning, "Canceled")
    } else {
        (Tone::Success, "Completed")
    }
}

pub(super) fn show_compaction(
    ui: &mut Ui,
    palette: &Palette,
    row_id: u64,
    status: &str,
    trigger: Option<&str>,
    pre_tokens: Option<u64>,
    time: &str,
) -> bool {
    let key = ui.make_persistent_id(("compaction", row_id));
    let mut open = ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(false);
    let label = compaction_label(status);
    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronRight };
    let tip = if open {
        "Hide compaction checkpoint details"
    } else {
        "Inspect compaction checkpoint details"
    };
    let resp = TextButton::new(ButtonKind::Secondary, label)
        .icon(chevron)
        .show(ui, palette);
    let clicked = tooltip(resp, palette, tip, None).clicked();
    if clicked {
        open = !open;
        ui.data_mut(|data| {
            if open {
                data.insert_temp(key, true);
            } else {
                data.remove::<bool>(key);
            }
        });
    }
    if open {
        ui.add_space(6.0);
        let radius = panel_radius(palette);
        let muted_color = palette.status_text(palette.foreground_muted, palette.surface1);
        let shown = egui::Frame::new()
            .fill(panel_fill(palette))
            .stroke(Stroke::new(1.0, palette.border))
            .corner_radius(radius)
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                let inner_w = ui.available_width().max(0.0);
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing.y = 6.0;

                let (tone, status_text) = compaction_status_badge(status);
                let status_w = badge_width(ui, status_text);
                let time_room = (inner_w - status_w - 8.0).max(0.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(inner_w, ui_row(20.0)),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        badge(ui, palette, tone, status_text);
                        if !time.is_empty() && time_room > 12.0 {
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(time)
                                            .font(ui_font(Weight::Regular, 12.0))
                                            .color(muted_color),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            });
                        }
                    },
                );

                let mut has_details = false;
                if let Some(trigger) = trigger.map(str::trim).filter(|s| !s.is_empty()) {
                    has_details = true;
                    let trigger = if trigger.eq_ignore_ascii_case("auto") {
                        "Automatic"
                    } else if trigger.eq_ignore_ascii_case("manual") {
                        "Manual"
                    } else {
                        trigger
                    };
                    ui.label(
                        egui::RichText::new(format!("Trigger: {trigger}"))
                            .font(ui_font(Weight::Regular, 12.5))
                            .color(palette.foreground),
                    );
                }
                if let Some(tokens) = pre_tokens {
                    has_details = true;
                    ui.label(
                        egui::RichText::new(format!(
                            "{} tokens before compaction",
                            crate::ui::timeline_tasks::format_tokens(tokens)
                        ))
                        .font(ui_font(Weight::Regular, 12.5))
                        .color(palette.foreground),
                    );
                }
                if !has_details {
                    ui.label(
                        egui::RichText::new("No additional checkpoint details recorded.")
                            .font(ui_font(Weight::Regular, 12.0))
                            .color(muted_color),
                    );
                }
            });
        if let Some(g) = palette.glass {
            super::glass::paint_glass_overlay_chrome(
                ui.painter(),
                shown.response.rect,
                f32::from(radius.nw),
                g,
                0.78,
            );
        }
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonEvent, TimelinePage};
    use crate::protocol::{TimelineCursor, TimelineItem};
    use crate::state::{ActiveView, ConnectionState};
    use serde_json::json;

    #[test]
    fn fork_requires_capability_and_preserves_the_source_boundary() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.selected_agent_id = Some("agent-0".into());
        let workspace = "fork-workspace".to_owned();
        state.workspaces.insert(
            workspace.clone(),
            crate::protocol::WorkspaceDescriptor {
                id: workspace.clone(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        state
            .agents
            .get_mut("agent-0")
            .unwrap()
            .snapshot
            .workspace_id = Some(workspace.clone());
        state.connection = ConnectionState::Connected(Default::default());

        state.fork_turn("agent-0", "answer-3".into());
        assert!(cmd_rx.try_recv().is_err());

        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({
                "features": {"agentForkContext": true}
            }))
            .unwrap(),
        );
        state.fork_turn("agent-0", "answer-3".into());
        state.fork_turn("agent-0", "other-answer".into());
        let UiCommand::Ask(ask) = cmd_rx.try_recv().unwrap() else {
            panic!("expected fork request")
        };
        assert!(cmd_rx.try_recv().is_err());
        let wire: Value = serde_json::from_str(&ask.message("test")).unwrap();
        assert_eq!(
            wire["message"],
            json!({
                "type": "agent.fork_context.request", "requestId": "test",
                "agentId": "agent-0", "boundaryMessageId": "answer-3",
            })
        );

        state.take_answer(
            ask,
            Ok(json!({
                "agentId": "agent-0",
                "boundaryMessageId": "answer-3",
                "attachment": {"type": "text", "mimeType": "text/plain", "text": "Selected history"}
            })),
        );
        assert_eq!(state.active_view, ActiveView::NewWorkspace);
        assert_eq!(state.starts_agent_in(), Some(workspace.as_str()));
        assert_ne!(state.selected_agent_id.as_deref(), Some("fork-child"));
        assert!(state.new_workspace.fork_context.is_some());

        while cmd_rx.try_recv().is_ok() {}
        state.new_workspace.prompt = "Continue with the tests".into();
        let ctx = egui::Context::default();
        state.create_new_agent(&ctx);
        let UiCommand::CreateFork { params, context } = cmd_rx.try_recv().unwrap() else {
            panic!("expected child creation with the fork context");
        };
        let wire: Value = serde_json::from_str(&crate::protocol::build_create_fork(
            "child", &params, &context,
        ))
        .unwrap();
        assert_eq!(wire["message"]["workspaceId"], workspace);
        assert_eq!(wire["message"]["initialPrompt"], "Continue with the tests");
        assert_eq!(
            wire["message"]["attachments"][0]["contextKind"],
            "chat_history"
        );
        assert_eq!(
            wire["message"]["attachments"][0]["text"],
            "Selected history"
        );

        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut child = state.agents["agent-0"].snapshot.clone();
        child.id = "fork-child".into();
        event_tx
            .send(DaemonEvent::AgentCreated {
                agent: child,
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.selected_agent_id.as_deref(), Some("fork-child"));
        assert!(state.new_workspace.fork_context.is_none());
    }

    #[test]
    fn older_page_resolution_keeps_the_source_until_a_previous_turn_exists() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let agent_id = "w05-backfill-test";
        state
            .timelines
            .insert(agent_id.into(), AgentTimeline::new(agent_id));
        let load = |state: &mut AppState, page| {
            event_tx
                .send(DaemonEvent::TimelineLoaded {
                    agent_id: agent_id.into(),
                    page,
                    prepared: None,
                })
                .unwrap();
            state.drain_daemon_events(&ctx);
        };
        let entry = |seq, kind| {
            serde_json::from_value(json!({
                "seqStart": seq, "seqEnd": seq, "timestamp": "2026-01-01T00:00:00Z",
                "item": {"type": kind, "text": format!("Message {seq}")}
            }))
            .unwrap()
        };
        let cursor = |seq| TimelineCursor {
            epoch: "epoch".into(),
            seq,
        };
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(3, "user_message")],
                start: Some(cursor(3)),
                has_older: true,
                ..Default::default()
            },
        );
        let source = state.timelines[agent_id].rows[0].id;
        state.timelines.get_mut(agent_id).unwrap().stick_to_bottom = false;
        crate::session::remember(
            &crate::state::reading_key(agent_id),
            crate::state::Reading {
                row: source,
                top: -13.0,
                rows: 1,
            },
        );
        let mut pending = Some((agent_id.into(), source));
        let first = resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(first.fetch);
        assert!(first.row.is_none());

        // The intermediate page contains only the tail of an earlier turn.
        state.fetch_older(agent_id);
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(2, "assistant_message")],
                start: Some(cursor(2)),
                is_older: true,
                has_older: true,
                ..Default::default()
            },
        );
        let intermediate =
            resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(intermediate.fetch);
        assert_eq!(pending, Some((agent_id.into(), source)));
        let reading = state.timelines[agent_id]
            .restoring
            .as_ref()
            .unwrap()
            .reading;
        assert_eq!((reading.row, reading.top), (source, -13.0));

        state.fetch_older(agent_id);
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(1, "user_message")],
                is_older: true,
                ..Default::default()
            },
        );
        let found = resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(!found.fetch);
        let timeline = &state.timelines[agent_id];
        assert_eq!(found.row, Some(timeline.rows[0].id));
        assert!(pending.is_none());
        assert_eq!(timeline.rows.last().unwrap().id, source);
    }

    #[test]
    fn checkpoint_inspector_expands_and_collapses_on_click() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut position = Pos2::ZERO;
        let mut frame = |events| {
            let mut height = 0.0;
            let mut clicked = false;
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                    ..Default::default()
                },
                |ui| {
                    let top = ui.cursor().min;
                    position = top + Vec2::new(24.0, 12.0);
                    clicked = show_compaction(
                        ui,
                        &state.palette,
                        42,
                        "completed",
                        Some("auto"),
                        Some(120_000),
                        "12:00",
                    );
                    height = ui.cursor().top() - top.y;
                },
            );
            output.textures_delta.clear();
            (position, height, clicked)
        };
        let (at, collapsed, _) = frame(Vec::new());
        let pointer = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(at), pointer(true)]);
        let (_, expanded, clicked) = frame(vec![pointer(false)]);
        assert!(clicked && expanded > collapsed + 20.0);
        frame(vec![pointer(true)]);
        let (_, closed, clicked) = frame(vec![pointer(false)]);
        assert!(clicked && (closed - collapsed).abs() < 0.5);
    }

    #[test]
    fn checkpoint_updates_keep_details_and_distinct_completed_checkpoints() {
        let mut timeline = AgentTimeline::new("agent");
        let mut push = |seq, status: &str, trigger: Option<&str>, pre_tokens| {
            timeline.push_item(
                TimelineItem::Compaction {
                    status: status.into(),
                    trigger: trigger.map(str::to_owned),
                    pre_tokens,
                },
                "2026-01-01T00:00:00Z",
                Some(seq),
            );
        };
        push(1, "loading", Some("auto"), Some(120_000));
        push(2, "completed", None, None);
        push(3, "completed", Some("manual"), None);

        assert_eq!(timeline.rows.len(), 2);
        assert!(
            matches!(&timeline.rows[0].kind, TimelineRowKind::Compaction {
            status, trigger: Some(trigger), pre_tokens: Some(120_000),
        } if status == "completed" && trigger == "auto")
        );
        assert_ne!(timeline.rows[0].id, timeline.rows[1].id);
    }

    #[test]
    fn fork_context_removal_requires_inline_confirmation() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.new_workspace.fork_context = ForkContext::from_response(&json!({
            "agentId": "agent-0",
            "boundaryMessageId": "answer-3",
            "attachment": {"type": "text", "mimeType": "text/plain", "text": "History"}
        }));
        let palette = state.palette;
        let run = |state: &mut AppState, events| {
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 200.0))),
                    ..Default::default()
                },
                |ui| show_fork_context(ui, state, &palette),
            );
            output.textures_delta.clear();
            output.shapes
        };
        let click = |state: &mut AppState, pos: Pos2| {
            let _ = run(state, vec![Event::PointerMoved(pos)]);
            let _ = run(
                state,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                }],
            );
            run(
                state,
                vec![Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                }],
            )
        };
        let find_text = |shapes: &[egui::epaint::ClippedShape], needle: &str| {
            shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == needle => {
                    Some(text.pos + Vec2::new(10.0, 6.0))
                }
                _ => None,
            })
        };

        let shapes = run(&mut state, Vec::new());
        // Click the X icon on the right side of the aligned banner.
        let remove_icon = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Mesh(mesh) => Some(mesh.calc_bounds().center()),
                _ => None,
            })
            .max_by(|a, b| a.x.total_cmp(&b.x))
            .expect("remove icon");
        let after_first = click(&mut state, remove_icon);
        assert!(
            state.new_workspace.fork_context.is_some(),
            "first click must ask for confirmation before clearing fork context"
        );
        let keep_pos = find_text(&after_first, "Keep").expect("Keep button");
        let _ = click(&mut state, keep_pos);
        assert!(state.new_workspace.fork_context.is_some());

        // Ask again and confirm removal.
        let after_second = click(&mut state, remove_icon);
        let remove_pos = find_text(&after_second, "Remove").expect("Remove button");
        let _ = click(&mut state, remove_pos);
        assert!(state.new_workspace.fork_context.is_none());
    }

    #[test]
    fn compaction_inspector_shows_fallback_when_no_details_exist() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut at = Pos2::ZERO;
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 300.0))),
                    ..Default::default()
                },
                |ui| {
                    at = ui.cursor().min + Vec2::new(24.0, 12.0);
                    show_compaction(ui, &state.palette, 99, "completed", None, None, "");
                },
            );
            output.textures_delta.clear();
            output.shapes
        };
        let _ = frame(Vec::new());
        let _ = frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let _ = frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        let shapes = frame(Vec::new());
        let texts: Vec<_> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text()),
                _ => None,
            })
            .collect();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("No additional checkpoint details recorded")),
            "{texts:?}"
        );
    }

    #[test]
    fn resolve_previous_turn_stops_on_timeline_error() {
        let mut timeline = AgentTimeline::new("agent");
        timeline.push_item(
            TimelineItem::UserMessage {
                text: "Latest".into(),
                images: Vec::new(),
            },
            "2026-01-01T00:00:00Z",
            Some(2),
        );
        timeline.older = Some(TimelineCursor {
            epoch: "epoch".into(),
            seq: 2,
        });
        timeline.error = Some("network failed".into());
        let source = timeline.rows[0].id;
        let mut pending = Some(("agent".into(), source));
        let resolved = resolve_previous_turn(&mut pending, "agent", &timeline, true);
        assert!(!resolved.fetch);
        assert!(resolved.row.is_none());
        assert!(pending.is_none());
    }

    #[test]
    fn compaction_status_matching_handles_case_and_in_progress() {
        assert_eq!(compaction_label("IN_PROGRESS"), "Compacting context");
        assert_eq!(compaction_label("  Failed "), "Context compaction failed");
        assert_eq!(compaction_label("CANCELLED"), "Context compaction canceled");
        assert_eq!(compaction_status_badge("in_progress"), (Tone::Accent, "Running"));
        assert_eq!(compaction_status_badge("ERROR"), (Tone::Danger, "Failed"));
    }

    #[test]
    fn compaction_inspector_keeps_badge_visible_on_narrow_width() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut at = Pos2::ZERO;
        let width = 120.0;
        let mut frame = |events| {
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 300.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_max_width(width);
                    at = ui.cursor().min + Vec2::new(24.0, 12.0);
                    show_compaction(
                        ui,
                        &state.palette,
                        101,
                        "completed",
                        Some("auto"),
                        Some(42_000),
                        "2027-01-02 12:34:56",
                    );
                },
            );
            output.textures_delta.clear();
            output.shapes
        };
        let _ = frame(Vec::new());
        let _ = frame(vec![
            Event::PointerMoved(at),
            Event::PointerButton {
                pos: at,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ]);
        let _ = frame(vec![Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        let shapes = frame(Vec::new());
        let badge_pos = shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Completed" => Some(text.pos),
                _ => None,
            })
            .expect("Completed badge must remain visible");
        assert!(badge_pos.x >= 0.0 && badge_pos.x < width, "{badge_pos:?}");
    }

    #[test]
    fn finish_turn_fork_warns_specifically_when_draft_exists_in_source_chat() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.active_view = ActiveView::Conversation;
        state.selected_agent_id = Some("agent-0".into());
        let workspace = "fork-workspace".to_owned();
        state.workspaces.insert(
            workspace.clone(),
            crate::protocol::WorkspaceDescriptor {
                id: workspace.clone(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        state
            .agents
            .get_mut("agent-0")
            .unwrap()
            .snapshot
            .workspace_id = Some(workspace);
        state.pending_turn_fork = Some(("agent-0".into(), "answer-1".into()));
        state.new_workspace.prompt = "existing draft".into();

        state.finish_turn_fork(
            "agent-0".into(),
            "answer-1".into(),
            Ok(json!({
                "agentId": "agent-0",
                "boundaryMessageId": "answer-1",
                "attachment": {"type": "text", "mimeType": "text/plain", "text": "History"}
            })),
        );
        let msg = state.toasts.back().map(|t| t.message.as_str());
        assert_eq!(msg, Some("Finish or clear the current new chat draft first"));
    }
}
