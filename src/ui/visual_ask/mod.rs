//! Native Visual Ask widgets, interactive Playground screen, and live agent prompt modal.

pub mod ab_picker;
pub mod annotator;
pub mod model;
pub mod motion_curve;
pub mod nudger;
pub mod priority_board;
pub mod sketchpad;
#[cfg(test)]
mod tests;
pub mod tradeoff;

use crate::bug_reports::needs::{self, AgentChoice};
use crate::client::{PluginNews, UiCommand};
use crate::display::{model_name, plural, provider_name};
use crate::icons::Icon;
use crate::pane::Pane;
use crate::protocol::ProviderSnapshotEntry;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono};
use crate::toast::Toast;
use crate::ui::manager_dictation;
use crate::ui::new_workspace::provider_menu;
use crate::ui::plugins::PAGE_WIDTH;
use crate::ui::widgets::{
    ButtonKind, IconButton, SelectStyle, TextButton, Tone, badge, confirm_dialog, confirm_removal,
    dialog_backdrop, keep_question, model_menu, model_menu_width, muted, notice, open_question,
    page, page_header, select, tool_chip, tooltip,
};
use egui::{CornerRadius, Key, Modifiers, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use model::{
    PLUGIN_ID, VisualAskKind, VisualAskSession, VisualAskWatchEvent, WidgetAction, WidgetState,
};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;

/// Subscription ID namespace reserved for Visual Ask (`visual_ask.watch`).
pub const WATCH_SUB_BASE: u64 = 900_000;

/// Theme-aware corner radius matching dialogs and cards across classic and modern themes.
pub(super) fn card_radius(p: &Palette, base: u8) -> CornerRadius {
    if p.macos9 || p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(base.min(4))
    } else {
        CornerRadius::same(base)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ContextPreviewKey {
    revision: u64,
    has_modal: bool,
    playground_kind: VisualAskKind,
    resolved_provider: Option<String>,
    resolved_model: Option<String>,
    resolved_thinking: Option<String>,
    is_most_used: bool,
}

#[derive(Clone, Debug)]
struct ContextPreviewCache {
    key: ContextPreviewKey,
    pretty_json: String,
}

#[derive(Clone, Debug)]
struct InFlightReply {
    session: VisualAskSession,
    status: &'static str,
}

/// Persistent UI + plugin-bridge state owned by [`AppState`].
pub struct VisualAskState {
    pub revision: u64,
    pub playground_kind: VisualAskKind,
    pub playground_sessions: Vec<VisualAskSession>,
    pub last_playground_json: Option<String>,
    pub pending_queue: VecDeque<VisualAskSession>,
    pub selected_agent: AgentChoice,
    pub show_context_preview: bool,
    pub(crate) confirm_discard_modal: bool,
    confirm_discard_reason: &'static str,
    confirm_reset_playground: bool,
    confirm_reset_playground_dialog: bool,
    context_preview_cache: Option<ContextPreviewCache>,
    #[cfg(test)]
    context_preview_cache_hits: u64,
    most_used: Vec<AgentChoice>,
    most_used_rx: Option<mpsc::Receiver<Vec<AgentChoice>>>,
    most_used_loaded: bool,
    watch_sub: Option<u64>,
    next_sub: u64,
    next_call: u64,
    in_flight_replies: HashMap<u64, InFlightReply>,
}

impl Default for VisualAskState {
    fn default() -> Self {
        Self {
            revision: 0,
            playground_kind: VisualAskKind::Annotator,
            playground_sessions: VisualAskKind::ALL
                .into_iter()
                .map(VisualAskSession::playground)
                .collect(),
            last_playground_json: None,
            pending_queue: VecDeque::new(),
            selected_agent: AgentChoice::default(),
            show_context_preview: false,
            confirm_discard_modal: false,
            confirm_discard_reason: "Cancelled by user",
            confirm_reset_playground: false,
            confirm_reset_playground_dialog: false,
            context_preview_cache: None,
            #[cfg(test)]
            context_preview_cache_hits: 0,
            most_used: Vec::new(),
            most_used_rx: None,
            most_used_loaded: false,
            watch_sub: None,
            next_sub: WATCH_SUB_BASE,
            next_call: 1,
            in_flight_replies: HashMap::new(),
        }
    }
}

impl VisualAskState {
    pub fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn has_modal(&self) -> bool {
        !self.pending_queue.is_empty()
    }

    pub fn is_watch_sub(&self, sub: u64) -> bool {
        self.watch_sub == Some(sub)
    }

    pub fn set_most_used(&mut self, used: Vec<AgentChoice>) {
        self.most_used = used;
        self.most_used_loaded = true;
        self.most_used_rx = None;
        self.bump();
    }

    pub fn poll_most_used(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.most_used_rx
            && let Ok(used) = rx.try_recv()
        {
            self.most_used = used;
            self.most_used_rx = None;
            self.most_used_loaded = true;
            self.bump();
            return;
        }
        if self.most_used_loaded || self.most_used_rx.is_some() || cfg!(test) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = crate::session::state_dir() else {
                self.most_used_loaded = true;
                return;
            };
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            self.most_used_rx = Some(rx);
            std::thread::spawn(move || {
                let used = needs::most_used(&dir);
                let _ = tx.send(used);
                wake.request_repaint();
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.most_used_loaded = true;
        }
    }

    /// Resolves the active provider + model for Visual Ask dictation/context:
    /// uses the user's explicit selection if set, otherwise the most frequently used
    /// available model from usage statistics, falling back to the first available provider.
    pub fn resolved_model(
        &self,
        providers: &[ProviderSnapshotEntry],
    ) -> Option<(AgentChoice, bool)> {
        if let Some(choice) = needs::choose(&self.selected_agent, &self.most_used, providers) {
            let is_most_used = self.selected_agent.provider.is_empty();
            return Some((choice, is_most_used));
        }
        let first = providers
            .iter()
            .find(|entry| crate::arena::available(entry))?;
        let model = first
            .models
            .as_deref()
            .and_then(|models| {
                models
                    .iter()
                    .find(|m| m.is_default == Some(true) && m.is_selectable != Some(false))
                    .or_else(|| models.iter().find(|m| m.is_selectable != Some(false)))
            })
            .map(|m| m.id.clone());
        Some((
            AgentChoice {
                provider: first.provider.clone(),
                model,
                thinking: None,
            },
            false,
        ))
    }

    pub fn active_session(&self) -> &VisualAskSession {
        if let Some(live) = self.pending_queue.front() {
            return live;
        }
        let kind = self.playground_kind;
        self.playground_sessions
            .iter()
            .find(|s| s.kind == kind)
            .unwrap_or(&self.playground_sessions[0])
    }

    /// Concise 1-line summary of the active Visual Ask UI state for display in the Playground.
    pub fn ui_context_summary(&self) -> String {
        let session = self.active_session();
        let detail = match &session.widget {
            WidgetState::Annotator(s) => plural(s.entries.len(), "mark"),
            WidgetState::Nudger(s) => format!("{} · {}", plural(s.tokens.len(), "token"), s.accent_hex),
            WidgetState::Tradeoff(s) => format!("({:.2}, {:.2})", s.x, s.y),
            WidgetState::AbPicker(s) => format!("variant {}", s.selected_id),
            WidgetState::Sketchpad(s) => format!(
                "{} · {}",
                plural(s.nodes.len(), "node"),
                plural(s.edges.len(), "wire")
            ),
            WidgetState::PriorityBoard(s) => plural(s.columns.len(), "column"),
            WidgetState::MotionCurve(s) => format!("{} ms · {}", s.duration_ms, s.preset),
            WidgetState::Unknown(_) => "custom".to_owned(),
        };
        format!("{} · {detail}", session.kind.label())
    }

    /// Structured snapshot of the live Visual Ask UI attached to dictation and Manager context
    /// so the model knows exactly what is currently rendered and edited in Visual Ask.
    pub fn ui_context_snapshot(&self, providers: &[ProviderSnapshotEntry]) -> Value {
        let session = self.active_session();
        let mode = if self.has_modal() {
            "live_prompt"
        } else {
            "playground"
        };
        let selected_model = self.resolved_model(providers).map(|(choice, is_most_used)| {
            json!({
                "provider": choice.provider,
                "model": choice.model,
                "thinking": choice.thinking,
                "isMostUsedDefault": is_most_used,
            })
        });
        json!({
            "mode": mode,
            "widget": session.kind.key(),
            "label": session.kind.label(),
            "title": session.title,
            "prompt": session.prompt,
            "uiState": session.widget.to_response_json(),
            "selectedModel": selected_model,
        })
    }

    pub(crate) fn cached_context_preview(&mut self, providers: &[ProviderSnapshotEntry]) -> &str {
        let resolved = self.resolved_model(providers);
        let key = ContextPreviewKey {
            revision: self.revision,
            has_modal: self.has_modal(),
            playground_kind: self.playground_kind,
            resolved_provider: resolved.as_ref().map(|(c, _)| c.provider.clone()),
            resolved_model: resolved.as_ref().and_then(|(c, _)| c.model.clone()),
            resolved_thinking: resolved.as_ref().and_then(|(c, _)| c.thinking.clone()),
            is_most_used: resolved.as_ref().is_some_and(|(_, m)| *m),
        };
        let is_hit = self
            .context_preview_cache
            .as_ref()
            .is_some_and(|entry| entry.key == key);
        if is_hit {
            #[cfg(test)]
            {
                self.context_preview_cache_hits = self.context_preview_cache_hits.saturating_add(1);
            }
        } else {
            let snap = self.ui_context_snapshot(providers);
            let pretty_json = serde_json::to_string_pretty(&snap).unwrap_or_else(|_| snap.to_string());
            self.context_preview_cache = Some(ContextPreviewCache { key, pretty_json });
        }
        &self.context_preview_cache.as_ref().expect("cache populated").pretty_json
    }

    #[cfg(test)]
    pub(crate) fn context_preview_cache_hits(&self) -> u64 {
        self.context_preview_cache_hits
    }

    pub fn reset_playground_active(&mut self) {
        let kind = self.playground_kind;
        if let Some(slot) = self.playground_sessions.iter_mut().find(|s| s.kind == kind) {
            *slot = VisualAskSession::playground(kind);
        }
        self.last_playground_json = None;
        self.confirm_reset_playground = false;
        self.confirm_reset_playground_dialog = false;
        self.bump();
    }

    fn active_playground_mut(&mut self) -> &mut VisualAskSession {
        let kind = self.playground_kind;
        let idx = self
            .playground_sessions
            .iter()
            .position(|s| s.kind == kind)
            .unwrap_or(0);
        &mut self.playground_sessions[idx]
    }
}

/// Synchronizes the `visual-ask` subscription with daemon connection & plugin state.
pub fn sync(state: &mut AppState) {
    let want_sub = matches!(state.connection, ConnectionState::Connected(_))
        && state.features().plugin_subscriptions
        && state.has_plugin(PLUGIN_ID);

    if want_sub && state.visual_ask.watch_sub.is_none() {
        let sub = state.visual_ask.next_sub;
        state.visual_ask.next_sub = state.visual_ask.next_sub.wrapping_add(1);
        state.visual_ask.watch_sub = Some(sub);
        let plugin_id = state.resolve_plugin_id(PLUGIN_ID);
        state.send_cmd(UiCommand::PluginRpcSubscribe {
            plugin_id,
            method: "visual_ask.watch".to_owned(),
            input: json!({}),
            sub,
        });
    } else if !want_sub && let Some(sub) = state.visual_ask.watch_sub.take() {
        let plugin_id = state.resolve_plugin_id(PLUGIN_ID);
        state.send_cmd(UiCommand::PluginRpcRelease {
            plugin_id,
            sub,
        });
        if !state.visual_ask.pending_queue.is_empty() {
            state.visual_ask.pending_queue.clear();
            state.visual_ask.confirm_discard_modal = false;
            state.visual_ask.bump();
            state.changes.pane(Pane::Page);
        }
    }
}

/// Handles incoming `DaemonEvent::PluginSubscription` updates for `visual-ask`.
pub fn handle_subscription_news(state: &mut AppState, sub: u64, news: PluginNews) {
    if !state.visual_ask.is_watch_sub(sub) {
        return;
    }
    match news {
        PluginNews::Live => {}
        PluginNews::Event(raw) => {
            if let Ok(event) = serde_json::from_value::<VisualAskWatchEvent>(raw) {
                match event {
                    VisualAskWatchEvent::Snapshot { pending } => {
                        for req in pending {
                            enqueue_unique(&mut state.visual_ask.pending_queue, req);
                        }
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Prompt { request } => {
                        enqueue_unique(&mut state.visual_ask.pending_queue, request);
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Resolved { request_id, .. } => {
                        let front_resolved = state
                            .visual_ask
                            .pending_queue
                            .front()
                            .is_some_and(|s| s.request_id == request_id);
                        state
                            .visual_ask
                            .pending_queue
                            .retain(|s| s.request_id != request_id);
                        if front_resolved || state.visual_ask.pending_queue.is_empty() {
                            state.visual_ask.confirm_discard_modal = false;
                        }
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Unknown => {}
                }
            }
        }
        PluginNews::Ended | PluginNews::Lost | PluginNews::Refused(_) => {
            state.visual_ask.watch_sub = None;
        }
    }
}

fn enqueue_unique(queue: &mut VecDeque<VisualAskSession>, req: model::VisualAskRequest) {
    if req.request_id.is_empty() || queue.iter().any(|s| s.request_id == req.request_id) {
        return;
    }
    queue.push_back(VisualAskSession::from_request(req));
}

/// Sends a reply (`submitted` or `cancelled`) via `UiCommand::PluginCall` with optimistic removal
/// and full rollback + error toast if delivery fails.
pub fn submit_live_reply(
    state: &mut AppState,
    status: &'static str,
    response: Option<Value>,
    reason: Option<&str>,
) {
    let Some(mut session) = state.visual_ask.pending_queue.pop_front() else {
        return;
    };
    session.submitting = true;
    let call = state.visual_ask.next_call;
    state.visual_ask.next_call = state.visual_ask.next_call.wrapping_add(1);

    let mut input = json!({
        "requestId": session.request_id,
        "status": status,
    });
    if let Some(resp) = response {
        input["response"] = resp;
    }
    if let Some(r) = reason {
        input["reason"] = Value::String(r.to_owned());
    }

    let command = UiCommand::PluginCall {
        plugin_id: state.resolve_plugin_id(PLUGIN_ID),
        method: "visual_ask.reply".to_owned(),
        input,
        call,
    };

    let sent = state
        .client
        .as_ref()
        .is_some_and(|client| client.cmd_tx.send(command).is_ok());
    if !sent {
        // Revert optimistic removal immediately when not connected
        session.submitting = false;
        state.visual_ask.pending_queue.push_front(session);
        state.visual_ask.bump();
        state.show_toast(
            Toast::failed("Could not send Visual Ask response")
                .detail(crate::client::NOT_CONNECTED),
        );
        return;
    }

    state.visual_ask.in_flight_replies.insert(
        call,
        InFlightReply {
            session,
            status,
        },
    );
    state.visual_ask.bump();
}

/// Handles `DaemonEvent::PluginCallAnswered` for `visual-ask`, reverting optimistic UI on failure.
pub fn handle_call_answered(
    state: &mut AppState,
    method: &str,
    call: u64,
    output: Result<Value, String>,
) {
    if method != "visual_ask.reply" {
        return;
    }
    let Some(mut pending) = state.visual_ask.in_flight_replies.remove(&call) else {
        return;
    };
    match output {
        Ok(val) if val.get("accepted").and_then(Value::as_bool).unwrap_or(true) => {
            if pending.status == "submitted" {
                state.show_toast(Toast::done("Visual response sent"));
            }
        }
        Ok(val) => {
            let msg = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The agent prompt is no longer active.")
                .to_owned();
            // Do not re-open if the daemon already resolved it, but inform the user cleanly.
            state.show_toast(Toast::warning("Visual Ask reply was not accepted").detail(msg));
        }
        Err(err) => {
            // Transport/RPC error: revert optimistic removal so the user never loses their work!
            pending.session.submitting = false;
            state.visual_ask.pending_queue.push_front(pending.session);
            state.visual_ask.bump();
            state.show_toast(
                Toast::failed("Failed to send Visual Ask response").detail(err),
            );
        }
    }
}

/// Renders the active widget body inside any container (modal or playground).
pub fn render_widget(ui: &mut Ui, p: &Palette, session: &mut VisualAskSession) -> WidgetAction {
    let req_id = session.request_id.clone();
    match &mut session.widget {
        WidgetState::Annotator(s) => annotator::show(ui, p, s, &req_id, "Send annotations"),
        WidgetState::Nudger(s) => nudger::show(ui, p, s, &req_id),
        WidgetState::Tradeoff(s) => tradeoff::show(ui, p, s, &req_id),
        WidgetState::AbPicker(s) => ab_picker::show(ui, p, s, &req_id),
        WidgetState::Sketchpad(s) => sketchpad::show(ui, p, s, &req_id),
        WidgetState::PriorityBoard(s) => priority_board::show(ui, p, s, &req_id),
        WidgetState::MotionCurve(s) => motion_curve::show(ui, p, s, &req_id),
        WidgetState::Unknown(raw) => {
            notice(
                ui,
                p,
                Icon::TriangleAlert,
                Tone::Warning,
                "This Visual Ask widget type is from a newer plugin version.",
            );
            if !raw.is_empty() {
                ui.add_space(8.0);
                egui::Frame::new()
                    .fill(p.surface1)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(card_radius(p, 8))
                    .inner_margin(egui::Margin::same(10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        egui::ScrollArea::vertical()
                            .id_salt(("visual_ask_unknown_raw", &req_id))
                            .max_height(140.0)
                            .show(ui, |ui| {
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(raw.as_str())
                                            .font(ui_mono(11.0))
                                            .color(p.foreground_muted),
                                    )
                                    .wrap(),
                                );
                            });
                    });
            }
            ui.add_space(10.0);
            let mut act = WidgetAction::None;
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if TextButton::new(ButtonKind::Ghost, "Dismiss").show(ui, p).clicked() {
                    act = WidgetAction::Cancel;
                }
            });
            act
        }
    }
}

fn show_dictation_and_model_bar(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let shortcut = manager_dictation::shortcut_label();
    let resolved = state.visual_ask.resolved_model(&state.providers);
    let summary = state.visual_ask.ui_context_summary();
    let has_override = !state.visual_ask.selected_agent.provider.is_empty();

    let bar_frame = egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(card_radius(p, 10))
        .inner_margin(egui::Margin::same(12));

    let mut trigger_dictation = false;

    bar_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        let avail_w = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(
                egui::RichText::new("Voice dictation & model")
                    .font(ui_font(Weight::SemiBold, 13.0))
                    .color(p.foreground),
            );
            badge(ui, p, Tone::Neutral, shortcut);

            if let Some((choice, is_most_used)) = resolved.as_ref() {
                if *is_most_used {
                    badge(ui, p, Tone::Accent, "Most used");
                }
                let prov_label = provider_name(&state.providers, &choice.provider);
                let prov_style = SelectStyle {
                    width: Some(avail_w.min(132.0)),
                    ..SelectStyle::default()
                };
                let mut picked_provider = None;
                select(ui, p, "visual_ask_provider", &prov_label, prov_style, |ui| {
                    picked_provider = provider_menu(ui, p, &state.providers, &choice.provider);
                });
                if let Some(next_provider) = picked_provider
                    && next_provider != choice.provider
                {
                    let default_model = state
                        .providers
                        .iter()
                        .find(|entry| entry.provider == next_provider)
                        .and_then(|entry| entry.models.as_deref())
                        .and_then(|models| {
                            models
                                .iter()
                                .find(|m| m.is_default == Some(true) && m.is_selectable != Some(false))
                                .or_else(|| models.iter().find(|m| m.is_selectable != Some(false)))
                        })
                        .map(|m| m.id.clone());
                    state.visual_ask.selected_agent = AgentChoice {
                        provider: next_provider,
                        model: default_model,
                        thinking: None,
                    };
                    state.visual_ask.bump();
                }

                if let Some(provider_entry) = state
                    .providers
                    .iter()
                    .find(|entry| entry.provider == choice.provider)
                    && let Some(models) = provider_entry.models.as_deref().filter(|m| !m.is_empty())
                {
                    let current_label = choice
                        .model
                        .as_deref()
                        .map(|id| {
                            models
                                .iter()
                                .find(|m| m.id == id)
                                .map(|m| m.label.clone())
                                .unwrap_or_else(|| {
                                    model_name(&state.providers, &choice.provider, id).into_owned()
                                })
                        })
                        .unwrap_or_else(|| "Provider default".to_owned());
                    let menu_w = model_menu_width(ui, &provider_entry.provider, models, true);
                    let model_style = SelectStyle {
                        width: Some(avail_w.min(180.0)),
                        menu_width: menu_w,
                        ..SelectStyle::default()
                    };
                    let mut picked_model = None;
                    select(ui, p, "visual_ask_model", &current_label, model_style, |ui| {
                        picked_model = model_menu(
                            ui,
                            p,
                            &provider_entry.provider,
                            models,
                            choice.model.as_deref(),
                            true,
                            0.0,
                        );
                    });
                    if let Some(next_model) = picked_model
                        && next_model != choice.model
                    {
                        state.visual_ask.selected_agent = AgentChoice {
                            provider: choice.provider.clone(),
                            model: next_model,
                            thinking: None,
                        };
                        state.visual_ask.bump();
                    }
                }

                if has_override
                    && tooltip(
                        TextButton::new(ButtonKind::Ghost, "Use most used").show(ui, p),
                        p,
                        "Switch back to your most used model",
                        None,
                    )
                    .clicked()
                {
                    state.visual_ask.selected_agent = AgentChoice::default();
                    state.visual_ask.bump();
                }
            } else {
                badge(ui, p, Tone::Neutral, "Connect a provider to pick a model");
            }

            if tooltip(
                TextButton::new(ButtonKind::Secondary, "Dictate")
                    .icon(Icon::MicVocal)
                    .show(ui, p),
                p,
                "Speak edits to the active widget",
                Some(shortcut),
            )
            .clicked()
            {
                trigger_dictation = true;
            }
        });

        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                egui::RichText::new(format!(
                    "Hold {shortcut} (or click Dictate) to speak edits to the active widget, for example \"move pin 1 to the CTA\" or \"tighten card padding to 12px\". Visual Ask attaches a live snapshot of what is currently on screen so the model sees every mark, token, node, and column.",
                ))
                .font(ui_font(Weight::Regular, 12.0))
                .color(p.foreground_muted),
            )
            .wrap(),
        );

        ui.add_space(6.0);
        let (toggle_label, toggle_icon) = if state.visual_ask.show_context_preview {
            ("Hide context", Icon::ChevronDown)
        } else {
            ("Inspect context", Icon::ChevronRight)
        };
        let mut toggle_clicked = false;
        if ui.available_width() >= 480.0 {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    toggle_clicked = TextButton::new(ButtonKind::Ghost, toggle_label)
                        .icon(toggle_icon)
                        .show(ui, p)
                        .clicked();
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(format!("Live UI context attached · {summary}"))
                                    .font(ui_font(Weight::Medium, 11.5))
                                    .color(p.foreground_muted),
                            )
                            .truncate(),
                        );
                    });
                });
            });
        } else {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(format!("Live UI context attached · {summary}"))
                            .font(ui_font(Weight::Medium, 11.5))
                            .color(p.foreground_muted),
                    )
                    .wrap(),
                );
                toggle_clicked = TextButton::new(ButtonKind::Ghost, toggle_label)
                    .icon(toggle_icon)
                    .show(ui, p)
                    .clicked();
            });
        }
        if toggle_clicked {
            state.visual_ask.show_context_preview = !state.visual_ask.show_context_preview;
            state.visual_ask.bump();
        }

        if state.visual_ask.show_context_preview {
            let pretty = state
                .visual_ask
                .cached_context_preview(&state.providers)
                .to_owned();
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(card_radius(p, 8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    egui::ScrollArea::vertical()
                        .id_salt("visual_ask_ctx_preview")
                        .max_height(200.0)
                        .show(ui, |ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(&pretty)
                                        .font(ui_mono(11.0))
                                        .color(p.foreground_muted),
                                )
                                .wrap(),
                            );
                        });
                });
        }
    });

    if trigger_dictation {
        state.open_manager_dictation(ui.ctx());
    }
}

/// Interactive Visual Ask Playground screen (reachable from Command Palette `"Visual Ask"`).
pub fn show_playground(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    state.visual_ask.poll_most_used(ui.ctx());
    page(ui, "visual_ask_playground_scroll", PAGE_WIDTH, |ui| {
        let active_dirty = state.visual_ask.active_playground_mut().dirty;
        page_header(
            ui,
            &p,
            "Visual Ask Playground",
            "Try all 7 interactive visual prompts that coding agents can invoke with the visual_ask tool.",
            |ui| {
                if state.visual_ask.confirm_reset_playground {
                    if let Some(confirmed) = confirm_removal(ui, &p, "Reset") {
                        if confirmed {
                            state.visual_ask.reset_playground_active();
                        } else {
                            state.visual_ask.confirm_reset_playground = false;
                        }
                    }
                } else if tooltip(
                    TextButton::new(ButtonKind::Ghost, "Reset sample")
                        .icon(Icon::RotateCcw)
                        .show(ui, &p),
                    &p,
                    "Reset the active sample widget to its defaults",
                    None,
                )
                .clicked()
                {
                    if active_dirty {
                        state.visual_ask.confirm_reset_playground = true;
                    } else {
                        state.visual_ask.reset_playground_active();
                    }
                }
                badge(ui, &p, Tone::Accent, "7 native widgets");
            },
        );
        ui.add_space(12.0);

        show_dictation_and_model_bar(ui, state, &p);
        ui.add_space(12.0);

        // 7-widget tab switcher bar (plain keys 1..=7 switch tabs when no modal or text field is focused)
        if !state.visual_ask.has_modal() && !ui.ctx().egui_wants_keyboard_input() {
            const TAB_KEYS: [Key; 7] = [
                Key::Num1,
                Key::Num2,
                Key::Num3,
                Key::Num4,
                Key::Num5,
                Key::Num6,
                Key::Num7,
            ];
            ui.input_mut(|i| {
                for (idx, &key) in TAB_KEYS.iter().enumerate() {
                    if i.consume_key(Modifiers::NONE, key) {
                        state.visual_ask.playground_kind = VisualAskKind::ALL[idx];
                        state.visual_ask.confirm_reset_playground = false;
                        state.visual_ask.confirm_reset_playground_dialog = false;
                        state.visual_ask.bump();
                        break;
                    }
                }
            });
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (idx, kind) in VisualAskKind::ALL.into_iter().enumerate() {
                let on = state.visual_ask.playground_kind == kind;
                let label = format!("{}. {}", idx + 1, kind.short_label());
                let resp = tool_chip(ui, &p, None, &label, on, kind.subtitle());
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Tab, true, on, kind.label())
                });
                if resp.clicked() {
                    state.visual_ask.playground_kind = kind;
                    state.visual_ask.confirm_reset_playground = false;
                    state.visual_ask.confirm_reset_playground_dialog = false;
                    state.visual_ask.bump();
                }
            }
        });

        ui.add_space(12.0);

        // Active widget card
        let card_frame = egui::Frame::new()
            .fill(p.surface0)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(card_radius(&p, 12))
            .inner_margin(egui::Margin::same(16));

        let mut submitted_json: Option<Value> = None;
        let mut cancelled = false;
        let mut changed = false;

        card_frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let session = state.visual_ask.active_playground_mut();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&session.title)
                            .font(ui_font(Weight::SemiBold, 15.0))
                            .color(p.foreground),
                    )
                    .wrap(),
                );
                if session.is_playground {
                    badge(ui, &p, Tone::Neutral, "Sample");
                }
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    egui::RichText::new(&session.prompt)
                        .font(ui_font(Weight::Regular, 12.5))
                        .color(p.foreground_muted),
                )
                .wrap(),
            );
            ui.add_space(12.0);

            match render_widget(ui, &p, session) {
                WidgetAction::Submit(val) => submitted_json = Some(val),
                WidgetAction::Cancel => cancelled = true,
                WidgetAction::Changed => {
                    session.dirty = true;
                    changed = true;
                }
                WidgetAction::None => {}
            }
        });

        if changed {
            state.visual_ask.bump();
        }
        if let Some(val) = submitted_json {
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            state.visual_ask.last_playground_json = Some(pretty);
            state.visual_ask.bump();
            state.show_toast(Toast::done("Captured Visual Ask payload"));
        } else if cancelled {
            if state.visual_ask.active_playground_mut().dirty {
                state.visual_ask.confirm_reset_playground_dialog = true;
            } else {
                state.visual_ask.reset_playground_active();
            }
        }

        // Live structured response preview box
        if let Some(json_text) = state.visual_ask.last_playground_json.clone() {
            ui.add_space(12.0);
            let out_frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(card_radius(&p, 10))
                .inner_margin(egui::Margin::same(12));
            out_frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                    ui.label(
                        egui::RichText::new("Structured JSON returned to agent")
                            .font(ui_font(Weight::SemiBold, 12.5))
                            .color(p.foreground),
                    );
                    if ui.available_width() >= 200.0 {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if TextButton::new(ButtonKind::Ghost, "Clear")
                                .show(ui, &p)
                                .clicked()
                            {
                                state.visual_ask.last_playground_json = None;
                                state.visual_ask.bump();
                            }
                            if TextButton::new(ButtonKind::Ghost, "Copy JSON")
                                .icon(Icon::Copy)
                                .show(ui, &p)
                                .clicked()
                            {
                                ui.ctx().copy_text(json_text.clone());
                                state.show_toast(Toast::done("Copied JSON payload"));
                            }
                        });
                    } else {
                        if TextButton::new(ButtonKind::Ghost, "Copy JSON")
                            .icon(Icon::Copy)
                            .show(ui, &p)
                            .clicked()
                        {
                            ui.ctx().copy_text(json_text.clone());
                            state.show_toast(Toast::done("Copied JSON payload"));
                        }
                        if TextButton::new(ButtonKind::Ghost, "Clear")
                            .show(ui, &p)
                            .clicked()
                        {
                            state.visual_ask.last_playground_json = None;
                            state.visual_ask.bump();
                        }
                    }
                });
                ui.add_space(6.0);
                egui::ScrollArea::vertical()
                    .id_salt("visual_ask_playground_json")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&json_text)
                                    .font(ui_mono(11.5))
                                    .color(p.foreground_muted),
                            )
                            .wrap(),
                        );
                    });
            });
        }
    });

    if state.visual_ask.confirm_reset_playground_dialog {
        let answer = confirm_dialog(
            ui.ctx(),
            &p,
            "visual_ask_playground_reset_confirm",
            380.0,
            "Reset sample edits?",
            |ui| {
                ui.add(
                    egui::Label::new(muted(
                        &p,
                        "Your in-progress edits in this playground widget will be cleared and restored to defaults.",
                    ))
                    .wrap(),
                );
            },
            TextButton::new(ButtonKind::Danger, "Reset"),
        );
        if let Some(confirmed) = answer {
            state.visual_ask.confirm_reset_playground_dialog = false;
            if confirmed {
                state.visual_ask.reset_playground_active();
            }
        }
    }
}

/// Modal dialog displayed when a live coding agent sends a `visual_ask` prompt.
pub fn show_modal(ctx: &egui::Context, state: &mut AppState) -> bool {
    if state.visual_ask.pending_queue.is_empty() {
        state.visual_ask.confirm_discard_modal = false;
        return false;
    }
    let p = state.palette;
    let modal_id = egui::Id::unique("visual_ask_live_modal");
    dialog_backdrop(ctx, &p, modal_id);

    let queue_len = state.visual_ask.pending_queue.len();
    let confirming_discard = state.visual_ask.confirm_discard_modal;

    let mut action = WidgetAction::None;
    let content_rect = ctx.content_rect();
    const PAD: f32 = 18.0;
    let max_outer_w = (content_rect.width() - 24.0).min(856.0).max(220.0);
    let max_w = (max_outer_w - PAD * 2.0).max(184.0);
    let max_body_h = (content_rect.height() - 150.0).max(200.0);

    egui::Area::new(modal_id)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let radius = card_radius(&p, 14);
            let frame = egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(radius)
                .shadow(ui.visuals().window_shadow)
                .inner_margin(egui::Margin::same(PAD as i8));

            let shown = frame.show(ui, |ui| {
                ui.set_width(max_w);
                if let Some(session) = state.visual_ask.pending_queue.front_mut() {
                    let body_enabled = !session.submitting && !confirming_discard;
                    ui.horizontal(|ui| {
                        let title_w = (ui.available_width() - 34.0).max(120.0);
                        ui.allocate_ui(Vec2::new(title_w, 0.0), |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
                                badge(ui, &p, Tone::Accent, session.kind.label());
                                if queue_len > 1 {
                                    badge(ui, &p, Tone::Neutral, &format!("1 of {queue_len}"));
                                }
                                if !session.title.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            egui::RichText::new(&session.title)
                                                .font(ui_font(Weight::SemiBold, 15.0))
                                                .color(p.foreground),
                                        )
                                        .wrap(),
                                    );
                                }
                                if let Some(agent_id) = session.agent_id.as_deref() {
                                    badge(ui, &p, Tone::Neutral, agent_id);
                                }
                                if session.submitting {
                                    badge(ui, &p, Tone::Neutral, "Sending…");
                                }
                            });
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let close = IconButton::new(Icon::X, "Cancel prompt")
                                .shortcut("Esc")
                                .small()
                                .enabled(body_enabled)
                                .show(ui, &p);
                            if close.clicked() {
                                action = WidgetAction::Cancel;
                            }
                        });
                    });
                    if !session.prompt.is_empty() {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&session.prompt)
                                    .font(ui_font(Weight::Regular, 13.0))
                                    .color(p.foreground_muted),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(10.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("visual_ask_modal_body", &session.request_id))
                        .max_height(max_body_h)
                        .show(ui, |ui| {
                            ui.add_enabled_ui(body_enabled, |ui| {
                                let w_act = render_widget(ui, &p, session);
                                if matches!(action, WidgetAction::None) {
                                    action = w_act;
                                }
                            });
                        });
                }
            });
            if let Some(g) = p.glass {
                super::glass::paint_glass_overlay_chrome(ui.painter(), shown.response.rect, 14.0, g, 0.92);
            }
        });

    if confirming_discard {
        let answer = confirm_dialog(
            ctx,
            &p,
            "visual_ask_discard_confirm",
            400.0,
            "Discard Visual Ask changes?",
            |ui| {
                ui.add(
                    egui::Label::new(muted(
                        &p,
                        "Your in-progress edits to this prompt will be lost and the agent will be notified that you cancelled.",
                    ))
                    .wrap(),
                );
            },
            TextButton::new(ButtonKind::Danger, "Discard"),
        );
        if let Some(discard) = answer {
            state.visual_ask.confirm_discard_modal = false;
            if discard {
                let reason = state.visual_ask.confirm_discard_reason;
                submit_live_reply(state, "cancelled", None, Some(reason));
            }
        }
        return true;
    }

    let is_submitting = state
        .visual_ask
        .pending_queue
        .front()
        .is_some_and(|s| s.submitting);
    let esc_pressed = !is_submitting && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    if esc_pressed {
        if let Some(question) = open_question(ctx) {
            keep_question(ctx, question);
            return true;
        }
        if let Some(session) = state.visual_ask.pending_queue.front_mut()
            && let WidgetState::AbPicker(picker) = &mut session.widget
            && picker.annotating.is_some()
        {
            picker.annotating = None;
            state.visual_ask.bump();
            return true;
        }
        if state
            .visual_ask
            .pending_queue
            .front()
            .is_some_and(|s| s.dirty)
        {
            state.visual_ask.confirm_discard_modal = true;
            state.visual_ask.confirm_discard_reason = "Dismissed with Escape";
            return true;
        }
        submit_live_reply(state, "cancelled", None, Some("Dismissed with Escape"));
        return true;
    }

    match action {
        WidgetAction::Submit(val) => {
            state.visual_ask.confirm_discard_modal = false;
            submit_live_reply(state, "submitted", Some(val), None);
        }
        WidgetAction::Cancel => {
            if state
                .visual_ask
                .pending_queue
                .front()
                .is_some_and(|s| s.dirty)
            {
                state.visual_ask.confirm_discard_modal = true;
                state.visual_ask.confirm_discard_reason = "Cancelled by user";
            } else {
                submit_live_reply(state, "cancelled", None, Some("Cancelled by user"));
            }
        }
        WidgetAction::Changed => {
            if let Some(session) = state.visual_ask.pending_queue.front_mut() {
                session.dirty = true;
            }
            state.visual_ask.bump();
        }
        WidgetAction::None => {}
    }
    true
}
