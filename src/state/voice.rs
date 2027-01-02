use super::{ActiveView, AppState, ComposerDraft, ConnectionState, WorkspacePlacement};
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::dictation::ListenMode;
use crate::protocol::AgentStatus;
use crate::toast::Toast;
use crate::ui::vibe::VibeView;

enum SpaceDictationTarget {
    Agent(String),
    NewWorkspace {
        workspace_id: Option<String>,
        placement: WorkspacePlacement,
        cwd: String,
    },
}

pub(crate) struct SpaceDictation {
    target: SpaceDictationTarget,
    pub(crate) released: bool,
    transcript: Option<String>,
}

fn append_transcript(draft: &mut String, text: &str) {
    if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
        draft.push(' ');
    }
    draft.push_str(text);
}

impl AppState {
    pub(crate) fn track_space_dictation(&mut self, agent_id: Option<String>) {
        let target = match agent_id {
            Some(id) => SpaceDictationTarget::Agent(id),
            None => SpaceDictationTarget::NewWorkspace {
                workspace_id: self.new_workspace.workspace_id.clone(),
                placement: self.new_workspace.placement,
                cwd: self.new_workspace.cwd.trim().to_owned(),
            },
        };
        self.space_dictation = Some(SpaceDictation { target, released: false, transcript: None });
    }

    pub(crate) fn space_dictation_hint(&self) -> Option<&'static str> {
        let target = &self.space_dictation.as_ref()?.target;
        if !self.dictation.is_recording() {
            return None;
        }
        let command = matches!(target, SpaceDictationTarget::NewWorkspace { .. }) && self.launches_terminal();
        Some(if !command && !self.config.review_manager_dictation_before_send {
            "Release Space to send"
        } else {
            "Release Space to insert"
        })
    }

    pub(crate) fn has_space_transcript(&self) -> bool {
        self.space_dictation.as_ref().is_some_and(|hold| hold.transcript.is_some())
    }

    /// Whether hold-Space dictation is targeting a different chat/view than the active composer.
    pub(crate) fn space_dictation_targets_other_composer(&self) -> bool {
        let Some(hold) = &self.space_dictation else {
            return false;
        };
        match (&hold.target, self.active_view) {
            (SpaceDictationTarget::Agent(id), ActiveView::Conversation) => {
                self.selected_agent_id.as_deref() != Some(id.as_str())
            }
            (SpaceDictationTarget::NewWorkspace { .. }, ActiveView::NewWorkspace) => false,
            _ => true,
        }
    }

    /// Aborts any in-flight dictation stream after a daemon disconnect, reconnect, or host switch.
    pub(crate) fn abort_dictation_on_connection_change(
        &mut self,
        ctx: Option<&egui::Context>,
        toast_detail: Option<&str>,
    ) {
        let was_in_flight = self.dictation.stream_id().is_some()
            || self.dictation.is_recording()
            || self.dictation.is_transcribing();
        if !was_in_flight && self.space_dictation.is_none() {
            return;
        }
        self.manager.dictation.auto_send_on_final = false;
        if matches!(
            self.space_hold,
            Some(crate::ui::SpaceHold::Held { .. } | crate::ui::SpaceHold::Waiting { .. })
        ) {
            self.space_hold = None;
        }
        let draft = self.dictation.on_disconnected();
        if let Some(ctx) = ctx {
            self.apply_dictation_actions(ctx, draft.into_iter().collect());
            ctx.request_repaint();
        } else {
            self.space_dictation = None;
        }
        if was_in_flight && let Some(detail) = toast_detail && !self.vibe.active {
            self.show_toast(Toast::failed("Dictation stopped").detail(detail));
        }
        self.changes.everything();
    }

    /// Applies the transcript after this frame's composer edits and attachment drops.
    pub(crate) fn deliver_space_transcript(&mut self, ctx: &egui::Context) {
        let Some(SpaceDictation { target, released, transcript: Some(text) }) =
            self.space_dictation.take_if(|hold| hold.transcript.is_some())
        else {
            return;
        };
        match target {
            SpaceDictationTarget::Agent(id) if self.agents.contains_key(&id) => {
                let selected = self.selected_agent_id.as_deref() == Some(&id);
                let empty = if selected {
                    self.composer_text.is_empty() && self.pasted_images.is_empty()
                } else {
                    self.drafts.get(&id).is_none_or(|draft| draft.text.is_empty() && draft.images.is_empty())
                };
                if released && empty && !self.closed_tabs.contains(&id)
                    && !self.config.review_manager_dictation_before_send
                {
                    self.send_dictation_to_chat(id, ComposerDraft { text, images: Vec::new() });
                } else if selected {
                    append_transcript(&mut self.composer_text, &text);
                    if self.active_view == ActiveView::Conversation {
                        self.focus_composer = true;
                        self.cursor_to_end = true;
                    }
                } else {
                    append_transcript(&mut self.drafts.entry(id).or_default().text, &text);
                }
            }
            SpaceDictationTarget::Agent(_) => {
                if self.selected_agent_id.as_ref().is_none_or(|id| !self.agents.contains_key(id)) {
                    self.open_new_agent_in_workspace(None);
                }
                self.insert_dictated_text(&text);
                self.show_toast(Toast::warning("Original chat is gone").detail("Dictation kept as a draft"));
            }
            SpaceDictationTarget::NewWorkspace { workspace_id, placement, cwd } => {
                let same_target = self.new_workspace.workspace_id == workspace_id
                    && self.new_workspace.placement == placement
                    && self.new_workspace.cwd.trim() == cwd;
                if released
                    && same_target
                    && !self.creating
                    // Speech never runs as a command unseen.
                    && !self.launches_terminal()
                    && !self.config.review_manager_dictation_before_send
                    && self.new_workspace.prompt.is_empty()
                    && self.new_workspace_images.is_empty()
                {
                    self.new_workspace.prompt = text;
                    self.create_new_agent(ctx);
                    if !self.creating
                        && !self.new_workspace.prompt.is_empty()
                        && self.active_view == ActiveView::NewWorkspace
                    {
                        self.focus_composer = true;
                        self.cursor_to_end = true;
                    }
                } else {
                    append_transcript(&mut self.new_workspace.prompt, &text);
                    if self.active_view == ActiveView::NewWorkspace {
                        self.focus_composer = true;
                        self.cursor_to_end = true;
                    }
                }
            }
        }
        self.changes.everything();
        ctx.request_repaint();
    }

    fn stage_space_transcript(&mut self, text: String, draft: bool) {
        if let Some(hold) = &mut self.space_dictation {
            hold.released &= !draft;
            if !text.trim().is_empty() {
                hold.transcript = Some(text);
            }
        }
    }

    /// Polls active microphone dictation outside Vibe Mode (no-op when idle).
    pub fn poll_dictation(&mut self, ctx: &egui::Context) {
        if !self.dictation.is_active() {
            return;
        }
        let was_phase = self.dictation.phase.clone();
        let connected = matches!(self.connection, ConnectionState::Connected(_));
        let acts = self.dictation.poll_now(connected);
        let had_acts = !acts.is_empty();
        self.apply_dictation_actions(ctx, acts);
        self.finish_spoken_command(ctx);
        if (!self.vibe.active || self.manager.dictation.open)
            && let crate::dictation::DictationPhase::Error(err) = self.dictation.phase.clone()
        {
            self.manager.dictation.auto_send_on_final = false;
            self.dictation.phase = crate::dictation::DictationPhase::Muted;
            self.show_toast(Toast::failed(err));
        }
        if let Some(wait) = self.dictation.next_timeout_in() {
            ctx.request_repaint_after(wait);
        }
        if had_acts || self.dictation.phase != was_phase {
            self.changes.everything();
            ctx.request_repaint();
        }
    }

    /// Applies optional contextual rescoring to a finalized or fallback dictation transcript.
    pub(crate) fn apply_dictation_context_bias(&self, text: String) -> String {
        if !self.config.dictation_context_biasing || text.trim().is_empty() {
            return text;
        }
        let owned;
        let ctx = match self.dictation_bias_context.as_ref() {
            Some(snapshot) => snapshot,
            None => {
                owned = crate::dictation::context_bias::extract_from_state(self);
                &owned
            }
        };
        crate::dictation::context_bias::ContextBiaser::from_context(ctx).rescore(&text)
    }

    /// Executes commands or delivers finalized transcripts from `DictationController`.
    pub fn apply_dictation_actions(
        &mut self,
        ctx: &egui::Context,
        actions: Vec<crate::dictation::DictationAction>,
    ) {
        for action in actions {
            match action {
                crate::dictation::DictationAction::SendCommand(mut cmd) => {
                    if let UiCommand::DictationStreamStart {
                        ref mut context_terms,
                        ..
                    } = cmd
                    {
                        if self.config.dictation_context_biasing {
                            let bias_ctx = crate::dictation::context_bias::extract_from_state(self);
                            *context_terms = bias_ctx.wire_terms();
                            self.dictation_bias_context = Some(bias_ctx);
                        } else {
                            context_terms.clear();
                            self.dictation_bias_context = None;
                        }
                    }
                    let is_lifecycle = matches!(
                        cmd,
                        UiCommand::DictationStreamStart { .. }
                            | UiCommand::DictationStreamFinish { .. }
                    );
                    if self.client.is_some() && !self.try_send_cmd(cmd) && is_lifecycle {
                        self.abort_dictation_on_connection_change(Some(ctx), Some(NOT_CONNECTED));
                        return;
                    }
                }
                crate::dictation::DictationAction::RecordingLimitReached => {
                    self.manager.dictation.auto_send_on_final = false;
                    self.show_toast(Toast::warning("Dictation stopped after 30 minutes").detail("Check the text before you send it"));
                }
                crate::dictation::DictationAction::DraftTranscript(text) => {
                    let text = self.apply_dictation_context_bias(text);
                    if self.manager.dictation.open {
                        self.manager.dictation.auto_send_on_final = false;
                        self.handle_manager_dictation_final(ctx, text);
                    } else if self.space_dictation.is_some() {
                        self.stage_space_transcript(text, true);
                    } else {
                        if self.vibe.active {
                            self.minimize_vibe_mode(ctx);
                        }
                        self.insert_dictated_text(&text);
                    }
                }
                crate::dictation::DictationAction::FinalTranscript(text) => {
                    let text = self.apply_dictation_context_bias(text);
                    if self.manager.dictation.open {
                        self.handle_manager_dictation_final(ctx, text);
                    } else if self.vibe.active {
                        let now = ctx.input(|i| i.time);
                        crate::ui::vibe::handle_final_transcript(ctx, self, text, now);
                    } else if self.space_dictation.is_some() {
                        self.stage_space_transcript(text, false);
                    } else {
                        self.insert_dictated_text(&text);
                    }
                }
            }
        }
        if self.dictation.stream_id().is_none() {
            self.dictation_bias_context = None;
            if !self.has_space_transcript() {
                self.space_dictation = None;
            }
        }
    }

    /// Appends finalized dictation into the active message composer with smart spacing.
    pub fn insert_dictated_text(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        let target = match self.active_view {
            ActiveView::NewWorkspace => &mut self.new_workspace.prompt,
            _ => {
                if self.active_view != ActiveView::Conversation {
                    self.active_view = ActiveView::Conversation;
                }
                &mut self.composer_text
            }
        };
        append_transcript(target, trimmed);
        self.focus_composer = true;
        self.cursor_to_end = true;
    }

    /// Starts one-shot voice dictation, or finishes it if already recording.
    pub fn toggle_dictation(&mut self, ctx: &egui::Context) {
        if !crate::dictation::CAPTURE_AVAILABLE {
            self.show_toast(Toast::note("Voice dictation is available in the desktop app."));
            return;
        }
        let connected = matches!(self.connection, ConnectionState::Connected(_));
        if self.vibe.active && !self.manager.dictation.open {
            let acts = self
                .dictation
                .toggle_primary_action(Some(ctx.clone()), connected);
            self.apply_dictation_actions(ctx, acts);
            return;
        }
        if self.dictation.is_recording() {
            let acts = self.dictation.finish_recording();
            self.apply_dictation_actions(ctx, acts);
            return;
        }
        if self.dictation.is_transcribing() {
            return;
        }
        if !connected {
            self.show_toast(Toast::warning("Dictation needs a daemon").detail(NOT_CONNECTED));
            return;
        }
        if !matches!(
            self.active_view,
            ActiveView::Conversation | ActiveView::NewWorkspace
        ) && !self.manager.dictation.open
        {
            self.active_view = ActiveView::Conversation;
        }
        let acts = self.dictation.start_one_shot(Some(ctx.clone()), true);
        self.apply_dictation_actions(ctx, acts);
    }

    /// Finishes an active recording and waits for the final transcript.
    pub fn finish_dictation(&mut self, ctx: &egui::Context) {
        if self.manager.dictation.open && self.dictation.is_recording() {
            self.manager.log.released(self.dictation.silence_secs());
        }
        let acts = self.dictation.finish_recording();
        self.apply_dictation_actions(ctx, acts);
    }

    /// Cancels an active dictation stream and stops microphone capture in regular mode.
    pub fn cancel_dictation(&mut self, ctx: &egui::Context) {
        self.space_dictation = None;
        if matches!(
            self.space_hold,
            Some(crate::ui::SpaceHold::Held { .. } | crate::ui::SpaceHold::Waiting { .. })
        ) {
            self.space_hold = None;
        }
        self.manager.dictation.auto_send_on_final = false;
        let acts = if self.vibe.active {
            self.dictation.cancel_current()
        } else {
            self.dictation.stop_all()
        };
        self.apply_dictation_actions(ctx, acts);
        self.changes.everything();
        ctx.request_repaint();
    }

    /// Opens Vibe Mode, or restores it if it is currently minimized.
    pub fn enter_vibe_mode(&mut self, ctx: &egui::Context) {
        self.show_vibe_mode(ctx, self.vibe.restore_view);
    }

    pub(crate) fn show_vibe_mode(&mut self, ctx: &egui::Context, view: VibeView) {
        if self.vibe.active {
            return;
        }
        self.command_center.open = false;
        self.add_project.open = false;
        self.block_details = None;
        self.active_view = ActiveView::Conversation;
        let acts = self.dictation.cancel_current();
        self.apply_dictation_actions(ctx, acts);
        let hands_free = if self.vibe.minimized {
            self.vibe.restore(ctx, self.config.animates_interface(), view)
        } else {
            self.start_vibe_band(ctx, Some(view))
        };
        self.dictation.listen_mode = ListenMode::TapToTalk;
        if hands_free {
            self.dictation.listen_mode = ListenMode::HandsFree;
            self.dictation.start_mic(Some(ctx.clone()));
        }
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    /// Starts the music with every busy agent in it. Returns whether the microphone should listen.
    fn start_vibe_band(&mut self, ctx: &egui::Context, view: Option<VibeView>) -> bool {
        let hands_free = self.vibe.enter(ctx, self.config.animates_interface(), view);
        let mut busy: Vec<_> = self
            .agents
            .iter()
            .filter_map(|(id, agent)| {
                let status = agent.snapshot.agent_status();
                matches!(status, AgentStatus::Running | AgentStatus::NeedsInput)
                    .then_some((status != AgentStatus::NeedsInput, std::cmp::Reverse(agent.updated_secs), id, status))
            })
            .collect();
        busy.sort_unstable_by(|a, b| (a.0, a.1, a.2.as_str()).cmp(&(b.0, b.1, b.2.as_str())));
        for (_, _, id, status) in busy {
            self.vibe.band.seat(id, status);
        }
        self.send_cmd(UiCommand::PlayFor(Some(self.vibe.band.clone())));
        hands_free
    }

    /// Runs Vibe Mode in the footer dock without taking the screen, or moves it there.
    pub fn dock_vibe_mode(&mut self, ctx: &egui::Context) {
        if self.vibe.active {
            self.minimize_vibe_mode(ctx);
        } else if !self.vibe.minimized {
            self.start_vibe_band(ctx, None);
            self.changes.pane(crate::pane::Pane::Sidebar);
            self.changes.pane(crate::pane::Pane::Tabs);
        }
    }

    /// Minimizes the Vibe view into the footer dock orb while keeping the music playing.
    pub fn minimize_vibe_mode(&mut self, ctx: &egui::Context) {
        if !self.vibe.active {
            return;
        }
        let acts = self.dictation.stop_all();
        self.apply_dictation_actions(ctx, acts);
        self.vibe.minimize(ctx, &self.palette, self.config.animates_interface());
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    /// Reopens minimized Vibe Mode without restarting the music.
    pub fn restore_vibe_mode(&mut self, ctx: &egui::Context) {
        if self.vibe.minimized {
            self.enter_vibe_mode(ctx);
        }
    }

    /// Leaves Vibe Mode (from the Vibe view or the orb), closes the microphone, fades music out, and restores the window.
    pub fn exit_vibe_mode(&mut self, ctx: &egui::Context) {
        if !self.vibe.is_running() {
            return;
        }
        if self.vibe.active {
            let acts = self.dictation.stop_all();
            self.apply_dictation_actions(ctx, acts);
        }
        self.send_cmd(UiCommand::PlayFor(None));
        let summary = crate::ui::vibe::summary(self.vibe.band.tally());
        if !summary.is_empty() {
            self.show_toast(Toast::note("While Vibe Mode was on").detail(summary));
        }
        let was_following = !self.vibe.following.is_empty();
        self.vibe.exit(ctx, &self.palette, self.config.animates_interface());
        if was_following {
            self.subscribe_timelines();
        }
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    pub fn toggle_zen_mode(&mut self, ctx: &egui::Context) {
        self.config.zen_mode = !self.config.zen_mode;
        self.config.save();
        self.changes.pane(crate::pane::Pane::Sidebar);
        ctx.request_repaint();
    }

    pub fn toggle_vibe_mode(&mut self, ctx: &egui::Context) {
        if self.vibe.active {
            self.exit_vibe_mode(ctx);
        } else if self.vibe.minimized {
            self.restore_vibe_mode(ctx);
        } else {
            self.enter_vibe_mode(ctx);
        }
    }
}
