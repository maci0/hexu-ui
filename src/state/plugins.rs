#[cfg(test)]
mod tests;

use super::{ActiveView, AppState, ComposerDraft, ConnectionState, ExplorerTab};
use crate::ask::Ask;
use crate::client::{PluginNews, UiCommand};
use crate::display::plural;
use crate::plugin_facts;
use crate::plugins::{AliasChange, AliasCompressSummary, AliasCompression, StuckAgent, SubscriptionsStateView};
use crate::protocol::AgentStatus;
use crate::toast::Toast;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;
use crate::time::{Duration, Instant};

pub(super) const SUBSCRIPTIONS_INTERVAL: Duration = Duration::from_secs(15);
pub(super) const ALIAS_COMPRESSION_SUB_START: u64 = 1 << 62;

/// What the compiled plugins last got to see of the app.
pub(super) struct AotFeed {
    input: Arc<str>,
    built: Option<Instant>,
    /// A hash of what the user looks at.
    place: u64,
    minute: i64,
    composer_text: String,
    /// Whether the app changed since.
    stale: bool,
    /// Whether a plugin's own request was answered since.
    answered: bool,
}

impl Default for AotFeed {
    fn default() -> Self {
        Self {
            input: Arc::from(""),
            built: None,
            place: 0,
            minute: 0,
            composer_text: String::new(),
            stale: true,
            answered: false,
        }
    }
}

impl AppState {
    pub(crate) fn update_plugins(&mut self, only: Option<&str>) {
        if self.gallery.busy() || !self.features().plugin_source_updates {
            return;
        }
        let mut seen = BTreeSet::new();
        self.gallery.updates = self.plugins.iter()
            .filter(|p| only.is_none_or(|id| p.id == id) && seen.insert(&p.id))
            .filter(|p| self.gallery.proposal(p).is_some())
            .map(|p| p.id.clone())
            .collect();
        if !self.gallery.updates.is_empty() {
            self.gallery.update_total = self.gallery.updates.len();
            self.gallery.error = None;
            self.next_plugin_update();
        }
    }

    pub(crate) fn next_plugin_update(&mut self) {
        self.changes.pane(crate::pane::Pane::Conversation);
        while let Some(id) = self.gallery.updates.front() {
            if !self.features().plugin_source_updates {
                let pending: Vec<_> = self.gallery.updates.drain(..).collect();
                self.plugin_update_failed(&pending, "The daemon disconnected or no longer supports updates.");
                break;
            }
            // A list refresh can remove or replace a plugin while it waits.
            if let Some(proposal) = self.plugins.iter().find(|p| p.id == *id)
                .and_then(|p| self.gallery.proposal(p))
            {
                self.ask(Ask::UpdatePlugin { id: id.clone(), proposal: proposal.clone() });
                return;
            }
            let skipped = self.gallery.updates.pop_front().unwrap();
            self.plugin_update_failed(&[skipped], "The installation changed. Check for updates again.");
        }
        self.gallery.update_total = 0;
    }

    pub(crate) fn plugin_update_failed(&mut self, ids: &[String], reason: &str) {
        let names: Vec<_> = ids.iter().map(|id| self.plugin_name(id)).collect();
        let names = names.join(", ");
        self.gallery.update_failed(&names, reason);
    }

    pub fn has_plugin(&self, id: &str) -> bool {
        self.plugins.iter().any(|plugin| plugin.is_running(id))
    }

    /// Resolves a canonical plugin ID to the actual ID advertised by the connected daemon
    /// (preferring canonical if present, else falling back to its legacy `paseo-*` ID).
    pub fn resolve_plugin_id(&self, id: &str) -> String {
        let canonical = crate::plugins::canonical_plugin_id(id);
        if self
            .plugins
            .iter()
            .any(|p| p.id == canonical && p.enabled && p.status == "running")
        {
            return canonical.to_owned();
        }
        if let Some(legacy) = crate::plugins::legacy_plugin_id(canonical)
            && self
                .plugins
                .iter()
                .any(|p| p.id == legacy && p.enabled && p.status == "running")
        {
            return legacy.to_owned();
        }
        if self.plugins.iter().any(|p| p.id == canonical) {
            return canonical.to_owned();
        }
        if let Some(legacy) = crate::plugins::legacy_plugin_id(canonical)
            && self.plugins.iter().any(|p| p.id == legacy)
        {
            return legacy.to_owned();
        }
        canonical.to_owned()
    }

    pub const fn use_builtin_subscriptions(&self) -> bool {
        self.config.builtin_plugin_uis.use_subscriptions()
    }

    pub const fn use_builtin_aliases(&self) -> bool {
        self.config.builtin_plugin_uis.use_aliases()
    }

    /// Expands plugin aliases locally until an agent exists to receive them.
    pub fn use_draft_aliases(&self) -> bool {
        self.use_builtin_aliases()
            || (self.lists_compiled("alias") && self.has_plugin("alias"))
    }

    pub const fn use_builtin_cleanup(&self) -> bool {
        self.config.builtin_plugin_uis.use_cleanup()
    }

    pub const fn use_builtin_daybreak(&self) -> bool {
        self.config.builtin_plugin_uis.use_daybreak()
    }

    /// Daybreak state for an existing Codex chat whenever `daybreak` is active and its
    /// built-in UI is enabled, including unavailable sessions so the Mode menu can explain why.
    pub fn chat_daybreak(&self, agent_id: &str) -> Option<crate::plugins::DaybreakState<'_>> {
        if !self.use_builtin_daybreak() || !self.has_plugin("daybreak") {
            return None;
        }
        let agent = self.agents.get(agent_id)?;
        if agent.snapshot.provider != "codex" {
            return None;
        }
        Some(crate::plugins::daybreak_state(&agent.snapshot))
    }

    /// Daybreak state for an existing chat only when `paseo-daybreak` is active, its built-in UI
    /// is enabled, the chat is Codex, and the session is confirmed hardware-key eligible on a
    /// supported model.
    pub fn eligible_daybreak(&self, agent_id: &str) -> Option<crate::plugins::DaybreakState<'_>> {
        self.chat_daybreak(agent_id).filter(|db| db.eligible())
    }

    fn daybreak_change(&self, agent_id: &str, value: Option<bool>) -> Result<bool, &'static str> {
        let Some(agent) = self.agents.get(agent_id).filter(|a| a.snapshot.provider == "codex") else {
            return Err("Daybreak requires Codex");
        };
        let db = crate::plugins::daybreak_state(&agent.snapshot);
        let value = value.unwrap_or(!db.requested);
        if value && let Some(reason) = db.blocked {
            return Err(reason);
        }
        Ok(value)
    }

    pub(crate) fn set_daybreak(&mut self, agent_id: &str, value: Option<bool>, from_command: bool) {
        if !from_command && self.daybreak_in_flight.contains_key(agent_id) {
            return self.show_toast(Toast::warning("Daybreak is already changing for this chat"));
        }
        let value = match self.daybreak_change(agent_id, value) {
            Ok(value) => value,
            Err(reason) => return self.show_toast(Toast::warning(reason)),
        };
        let command = from_command.then(|| std::mem::take(&mut self.composer_text));
        self.daybreak_seq = self.daybreak_seq.wrapping_add(1);
        let seq = self.daybreak_seq;
        self.daybreak_in_flight.insert(agent_id.to_owned(), seq);
        let plugin_id = self.resolve_plugin_id("daybreak");
        self.ask(Ask::Daybreak { plugin_id, agent_id: agent_id.to_owned(), value, command, seq });
        self.show_toast(Toast::working(if value { "Turning Daybreak on" } else { "Turning Daybreak off" }));
    }

    /// Whether the New workspace page has the Daybreak switch. It is there with the interface of
    /// the plugin too, as compiled items of a message box know only the agent on screen.
    pub fn offers_daybreak_for_draft(&self) -> bool {
        let draft = &self.new_workspace;
        if draft.provider != "codex" || !self.has_plugin("daybreak") {
            return false;
        }
        self.use_builtin_daybreak() || self.lists_compiled("daybreak")
    }

    pub fn use_builtin_nested_workspaces(&self) -> bool {
        self.config.effective_nested_workspaces()
            || (self.lists_compiled("nested-workspaces")
                && self.aot_plugins.is_loaded("nested-workspaces"))
    }

    /// Check on navigation and inventory changes, including a switch to a daemon with no plugins.
    pub(super) fn plugin_view_ready(&mut self) -> bool {
        let id = match self.active_view {
            ActiveView::Subscriptions => "subscriptions",
            ActiveView::Aliases => "alias",
            ActiveView::Cleanup => "cleanup",
            _ => return true,
        };
        if !self.plugins_listed {
            return false;
        }
        if self.has_plugin(id) {
            return true;
        }
        // Keep a restored Subscriptions page stable while the host has no plugin.
        // The dashboard renders an empty state and this guard suppresses its RPCs.
        if self.active_view == ActiveView::Subscriptions {
            return false;
        }
        self.active_view = ActiveView::Conversation;
        self.show_toast(Toast::warning(format!("This page needs the plugin {id}")).detail("Enable it in Settings → Plugins"));
        false
    }

    /// Leaves any built-in plugin view that is currently disabled.
    pub fn enforce_active_view_enabled(&mut self) {
        if !self.config.builtin_plugin_uis.use_yolo() {
            self.disable_yolo_mode();
        }
        let disabled = match self.active_view {
            ActiveView::Subscriptions => !self.use_builtin_subscriptions(),
            ActiveView::Aliases => !self.use_builtin_aliases(),
            ActiveView::Cleanup => !self.use_builtin_cleanup(),
            ActiveView::Yolo => !self.config.builtin_plugin_uis.use_yolo(),
            ActiveView::Statistics => !self.config.builtin_plugin_uis.use_statistics(),
            ActiveView::Spydr => !self.config.builtin_plugin_uis.use_spydr(),
            ActiveView::Skills => !self.config.builtin_plugin_uis.use_skills(),
            ActiveView::Schedules => !self.config.builtin_plugin_uis.use_schedules(),
            ActiveView::AgentGraph => !self.config.builtin_plugin_uis.use_agent_graph(),
            ActiveView::Arena => !self.config.builtin_plugin_uis.use_agent_arena(),
            ActiveView::Processes => !self.config.builtin_plugin_uis.use_resources(),
            ActiveView::Map => !self.config.builtin_plugin_uis.use_map(),
            ActiveView::Sweep => !self.config.builtin_plugin_uis.use_sweep(),
            ActiveView::ImportSessions => !self.config.builtin_plugin_uis.use_import_sessions(),
            ActiveView::BugReports => !self.config.builtin_plugin_uis.use_bug_reports(),
            ActiveView::VisualAsk => !self.config.builtin_plugin_uis.use_visual_ask(),
            // A page stays while its plugin compiles or waits for the daemon's list.
            ActiveView::AotPlugin => {
                !self.config.experimental_aot_plugins
                    || self.selected_aot_screen.as_ref().is_none_or(|(id, _)| {
                        self.config.is_plugin_ui_disabled(id)
                            // The app draws this page itself.
                            || (id != crate::cua::PLUGIN
                                && !self.plugins.is_empty()
                                && self.aot_plugins.status(id)
                                    == &crate::plugin_aot::AotLoadStatus::Idle)
                    })
            }
            _ => false,
        };
        if disabled {
            self.active_view = ActiveView::Conversation;
        }
        if !self.config.timeline_tasks.use_block_details() {
            self.block_details = None;
        }
    }

    /// Plugin name, or its ID until the daemon lists it.
    pub fn plugin_name<'a>(&'a self, id: &'a str) -> &'a str {
        self.plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .and_then(|plugin| plugin.name.as_deref())
            .unwrap_or(id)
    }

    /// What a plugin says it does, as a sentence under the title of its page.
    pub fn plugin_description(&self, id: &str) -> String {
        let own = self
            .plugins
            .iter()
            .find(|plugin| plugin.id == id)
            .and_then(|plugin| plugin.description.as_deref())
            .and_then(|text| text.lines().next())
            .map_or("", |line| line.trim().trim_end_matches('.'));
        if own.is_empty() {
            return format!("From the plugin {}.", self.plugin_name(id));
        }
        format!("{own}.")
    }

    /// Whether the compiled UI of `plugin_id` is enabled (compiled plugins on, not disabled for
    /// this plugin, and not superseded by an active built-in UI).
    pub fn lists_compiled(&self, plugin_id: &str) -> bool {
        self.config.uses_compiled_plugin_ui(plugin_id)
    }

    /// Unloads any loaded compiled plugin whose UI is disabled or superseded by a built-in UI.
    pub fn sync_compiled_plugin_uis(&mut self) {
        let to_unload: Vec<String> = self
            .aot_plugins
            .status_views()
            .into_iter()
            .filter(|sv| {
                sv.status == crate::plugin_aot::AotLoadStatus::Loaded
                    && !self.lists_compiled(&sv.plugin_id)
            })
            .map(|sv| sv.plugin_id)
            .collect();
        for id in to_unload {
            self.aot_plugins.unload(&id);
        }
    }

    pub fn open_aot_screen(&mut self, plugin_id: String, screen_id: String) {
        self.selected_aot_screen = Some((plugin_id, screen_id));
        self.active_view = ActiveView::AotPlugin;
    }

    fn compile_changed(&mut self, id: &str) {
        self.changes.pane(crate::pane::Pane::Conversation);
        if id == "sortie" && self.explorer.active_tab == ExplorerTab::Sortie {
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    pub fn compile_aot_plugin(&mut self, plugin_id: &str, ctx: &egui::Context) {
        let Some(plugin) = self.plugins.iter().find(|p| p.id == plugin_id) else {
            self.show_toast(Toast::failed(format!("The plugin {plugin_id} is not installed")));
            return;
        };
        let path = std::path::PathBuf::from(&plugin.path);
        self.compile_changed(plugin_id);
        match self
            .aot_plugins
            .start_compile(plugin_id.to_owned(), path, ctx.clone())
        {
            Ok(()) => self.show_toast(Toast::working(format!("Compiling {}", self.plugin_name(plugin_id)))),
            Err(err) => self.show_compile_error(plugin_id, &err),
        }
    }

    fn show_compile_error(&mut self, plugin_id: &str, err: &str) {
        let name = self.plugin_name(plugin_id);
        let reason = crate::display::single_line_summary(err, 120);
        self.show_toast(Toast::failed(format!("Could not compile {name}")).detail(reason));
    }

    pub fn compile_all_aot_plugins(&mut self, ctx: &egui::Context) {
        if self.aot_plugins.compiling() > 0 {
            return;
        }
        let targets: Vec<(String, std::path::PathBuf)> = self
            .plugins
            .iter()
            .filter(|p| p.enabled && !p.path.is_empty())
            .filter_map(|p| {
                let dir = std::path::PathBuf::from(&p.path);
                self.gallery.files.entries.get(&p.id).filter(|local| local.code).map(|_| (p.id.clone(), dir))
            })
            .collect();
        if targets.is_empty() {
            self.show_toast(Toast::warning("No enabled plugin has an interface to compile"));
            return;
        }
        let count = targets.len();
        let mut failure = None;
        for (id, dir) in targets {
            self.compile_changed(&id);
            if let Err(error) = self.aot_plugins.start_compile(id.clone(), dir, ctx.clone()) {
                failure = Some((id, error));
            }
        }
        if let Some((id, error)) = failure {
            self.show_compile_error(&id, &error);
        } else {
            self.show_toast(Toast::working(format!("Compiling {}", plural(count, "plugin"))));
        }
    }

    /// Serializes live app state (including active theme palette and optional UI event) for Porffor AOT plugins.
    /// The event comes with the run of the plugin that it was made in.
    pub fn build_aot_input_json(
        &self,
        event: Option<(u64, &crate::plugin_aot::PluginUiEvent)>,
        answers: &[serde_json::Value],
    ) -> String {
        let p = &self.palette;
        let hex = |c: egui::Color32| {
            let c = crate::plugin_aot::opaque(p, c);
            format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b())
        };
        let mut workspaces_map = serde_json::Map::new();
        for (id, ws) in &self.workspaces {
            let status = match self.workspace_status(id) {
                AgentStatus::NeedsInput => "needs_input",
                AgentStatus::Failed => "failed",
                AgentStatus::RateLimited => "rate_limited",
                AgentStatus::Running => "running",
                AgentStatus::Unread => "unread",
                AgentStatus::Idle => "idle",
            };
            workspaces_map.insert(id.clone(), plugin_facts::workspace(ws, status));
        }
        let mut agents_map = serde_json::Map::new();
        for (id, entry) in &self.agents {
            agents_map.insert(id.clone(), plugin_facts::agent(&entry.snapshot));
        }
        let mut settings_map = serde_json::Map::new();
        let mut revisions_map = serde_json::Map::new();
        for (sid, (rev, vals)) in &self.plugin_settings_cache {
            settings_map.insert(sid.clone(), vals.clone());
            revisions_map.insert(sid.clone(), json!(rev));
        }
        settings_map
            .entry("aliases".to_owned())
            .or_insert_with(|| json!({ "aliases": self.aliases.aliases }));
        revisions_map
            .entry("aliases".to_owned())
            .or_insert_with(|| json!(self.aliases.revision));
        let empty = self.empty_projects.iter().filter(|prj| !self.projects.contains_key(&prj.project_id));
        let projects_list: Vec<_> = self.projects.values().chain(empty).map(plugin_facts::project).collect();
        let now_secs = self.frame_now_secs;
        let connection = match self.connection {
            ConnectionState::Connected(_) => "online",
            ConnectionState::Connecting(_) => "connecting",
            ConnectionState::Disconnected(_) => "offline",
        };
        let hosts_list: Vec<serde_json::Value> = self
            .config
            .hosts
            .iter()
            .map(|h| {
                let status = if h.is_at(&self.daemon_url) {
                    connection
                } else if h.status.is_empty() {
                    "saved"
                } else {
                    h.status.as_str()
                };
                json!({
                    "serverId": h.id,
                    "id": h.id,
                    "label": h.label,
                    "status": status,
                })
            })
            .collect();
        let saved_host = self.config.hosts.iter().position(|h| h.is_at(&self.daemon_url));
        let host = saved_host.map_or_else(
            || {
                let id: &str = if cfg!(any(target_os = "ios", target_os = "android")) {
                    match &self.connection {
                        ConnectionState::Connected(info) if !info.server_id.is_empty() => &info.server_id,
                        _ => "Current host",
                    }
                } else {
                    &self.daemon_url
                };
                let label = self.last_connected_hostname.as_deref().unwrap_or(id);
                json!({ "id": id, "label": label, "status": connection })
            },
            |at| hosts_list[at].clone(),
        );
        let viewport_w = self.aot_viewport_width.max(320.0);
        let draft = self.active_view == ActiveView::NewWorkspace;
        let mut root = json!({
            "workspaceId": if draft { &self.new_workspace.workspace_id } else { &self.selected_workspace_id },
            "agentId": self.selected_agent_id.as_deref().filter(|_| !draft),
            "composerText": if draft { &self.new_workspace.prompt } else { &self.composer_text },
            // Runs the plugins again for texts such as "2m ago".
            "minute": now_secs / 60,
            "layout": {
                "width": viewport_w,
                "compact": viewport_w < 620.0,
            },
            "host": host,
            "hosts": hosts_list,
            "theme": {
                "colors": {
                    "surface0": hex(p.surface0),
                    "surface1": hex(p.surface1),
                    "surface2": hex(p.surface2),
                    "border": hex(p.border),
                    "foreground": hex(p.foreground),
                    "foregroundMuted": hex(p.foreground_muted),
                    "foregroundExtraMuted": hex(p.foreground_extra_muted),
                    "accent": hex(p.accent),
                    "accentForeground": hex(p.accent_foreground),
                    "statusSuccess": hex(p.status_success),
                    "statusWarning": hex(p.status_warning),
                    "statusDanger": hex(p.status_danger),
                },
            },
            "workspaces": workspaces_map,
            "agents": agents_map,
            "projects": projects_list,
            "settings": settings_map,
            "settingsRevisions": revisions_map,
            "openScreen": self.open_aot_screen_id().map(|(_, screen_id)| screen_id),
            "sortieExplorer": self.sortie_explorer_input(),
            "answers": answers,
        });
        if let Some(ev) = event
            && let Some(obj) = root.as_object_mut()
        {
            let (run, ev) = ev;
            let ev_json = match ev {
                crate::plugin_aot::PluginUiEvent::Press(id) => {
                    json!({ "kind": "press", "id": id, "gen": run })
                }
                crate::plugin_aot::PluginUiEvent::InputChanged { id, value } => {
                    json!({ "kind": "input", "id": id, "value": value, "gen": run })
                }
                crate::plugin_aot::PluginUiEvent::Describe { call } => json!({ "kind": "describe", "call": call }),
                crate::plugin_aot::PluginUiEvent::Act { id, input, call } => {
                    json!({ "kind": "act", "id": id, "input": input, "call": call })
                }
                crate::plugin_aot::PluginUiEvent::Command { id, args } => {
                    json!({ "kind": "command", "id": id, "value": args, "gen": run })
                }
            };
            obj.insert("event".into(), ev_json);
        }
        crate::plugin_aot::input_with_versions(&root)
    }

    /// Dispatches an interactive UI event into a loaded AOT plugin and executes returned host effects.
    pub fn dispatch_aot_event(
        &mut self,
        plugin_id: &str,
        event: &crate::plugin_aot::PluginUiEvent,
        ctx: &egui::Context,
    ) {
        let run = self.aot_plugins.output_for(plugin_id).map_or(0, |out| out.run);
        let input = self.build_aot_input_json(Some((run, event)), &[]);
        self.aot_plugins.run_now(plugin_id, input.into(), Some(event), ctx);
    }

    /// Sends a compiled plugin's request, or rejects it when disconnected.
    fn ask_for_plugin(&mut self, plugin_id: &str, call: u64, request: UiCommand) {
        if matches!(self.connection, ConnectionState::Connected(_)) {
            self.aot_calls.insert((plugin_id.to_owned(), call));
            self.send_cmd(request);
        } else {
            self.answer_plugin(plugin_id.to_owned(), call, Err("The daemon is not connected".to_owned()));
        }
    }

    /// Keeps the answer for the plugin's next run.
    pub(super) fn answer_plugin(&mut self, plugin_id: String, call: u64, output: Result<serde_json::Value, String>) {
        let answer = match output {
            Ok(output) => json!({ "call": call, "output": output }),
            Err(error) => json!({ "call": call, "error": error }),
        };
        self.aot_answers.entry(plugin_id).or_default().push(answer);
    }

    /// Asks for what the compiled plugins newly listen to, and ends what they no longer do.
    fn sync_aot_subscriptions(&mut self) {
        if !self.features().plugin_subscriptions {
            return;
        }
        let subs = || {
            let shown = self.aot_plugins.loaded_outputs().filter(|(plugin_id, _)| self.lists_compiled(plugin_id));
            shown.flat_map(|(plugin_id, out)| out.subscriptions.iter().map(move |sub| (plugin_id, sub)))
        };
        let is_open = |plugin_id: &str, id: u64| self.aot_subs.iter().any(|(plugin, sub)| *sub == id && plugin == plugin_id);
        // Most frames change nothing.
        if subs().count() == self.aot_subs.len() && subs().all(|(plugin_id, sub)| is_open(plugin_id, sub.id)) {
            return;
        }
        for (plugin_id, sub) in subs().filter(|(plugin_id, sub)| !is_open(plugin_id, sub.id)) {
            self.send_cmd(UiCommand::PluginRpcSubscribe {
                plugin_id: plugin_id.to_owned(),
                method: sub.name.clone(),
                input: sub.input.clone(),
                sub: sub.id,
            });
        }
        let wanted: BTreeSet<(String, u64)> = subs().map(|(plugin_id, sub)| (plugin_id.to_owned(), sub.id)).collect();
        for (plugin_id, sub) in self.aot_subs.difference(&wanted) {
            self.send_cmd(UiCommand::PluginRpcRelease { plugin_id: plugin_id.clone(), sub: *sub });
        }
        self.aot_subs = wanted;
    }

    pub(super) fn hear_for_plugin(&mut self, plugin_id: String, sub: u64, news: PluginNews) {
        let key = (plugin_id, sub);
        if !self.aot_subs.contains(&key) {
            return;
        }
        let news = match news {
            PluginNews::Live => json!({ "sub": sub, "kind": "live" }),
            PluginNews::Event(event) => json!({ "sub": sub, "kind": "event", "event": event }),
            PluginNews::Ended => json!({ "sub": sub, "kind": "closed" }),
            PluginNews::Refused(error) => json!({ "sub": sub, "kind": "closed", "error": error }),
            PluginNews::Lost => {
                self.aot_subs_lost.insert(key);
                return;
            }
        };
        self.aot_answers.entry(key.0).or_default().push(news);
    }

    pub(super) fn apply_aot_effects(
        &mut self,
        plugin_id: &str,
        effects: Vec<crate::plugin_aot::PluginEffect>,
        ctx: &egui::Context,
    ) {
        for effect in effects {
            // A compiled plugin may predate session eligibility or have rendered before a login change.
            if let crate::plugin_aot::PluginEffect::Rpc { method, input, call } = &effect
                && crate::plugins::canonical_plugin_id(plugin_id) == "daybreak" && method == "daybreak.toggle"
                && input["value"] != false
                && let Err(reason) = self.daybreak_change(input["agentId"].as_str().unwrap_or_default(), Some(true))
            {
                if let Some(call) = call {
                    self.answer_plugin(plugin_id.to_owned(), *call, Err(reason.to_owned()));
                }
                self.show_toast(Toast::warning(reason));
                continue;
            }
            match effect {
                crate::plugin_aot::PluginEffect::Answer { call, output, error } => {
                    if !self.manager_server_action(plugin_id, call) {
                        self.answer_plugin_action(ctx, plugin_id, call, error.map_or(Ok(output), Err));
                    }
                }
                crate::plugin_aot::PluginEffect::Copy { text } => {
                    crate::clipboard::write_clipboard_text(ctx, &text);
                }
                crate::plugin_aot::PluginEffect::Toast { message, variant } => {
                    self.show_toast(match variant.as_str() {
                        "success" => Toast::done(message),
                        "warning" => Toast::warning(message),
                        "error" => Toast::failed(message),
                        _ => Toast::note(message),
                    });
                }
                crate::plugin_aot::PluginEffect::Rpc {
                    method,
                    input,
                    call: Some(call),
                } => {
                    let plugin_id = plugin_id.to_owned();
                    if plugin_id == "sortie" && method == "sessions.list" && input["job"] == 0
                        && let Some(warm) = &mut self.sidebar_prefetch.sortie
                        && warm.matches(input["workspaceId"].as_str())
                    {
                        if let Some(reply) = warm.reply.take() {
                            self.answer_sortie_prefetch(call, Ok(reply));
                            continue;
                        }
                        if warm.awaiting && warm.waiting_call.is_none() {
                            warm.waiting_call = Some(call);
                            self.aot_calls.insert((plugin_id, call));
                            continue;
                        }
                    }
                    if plugin_id == "sortie" && method == "terminals.start"
                        && matches!(input["action"].as_str(), Some("stop" | "release" | "sync"))
                    {
                        if self.sortie_confirmation.is_some() {
                            self.answer_plugin(plugin_id, call, Err("Another Sortie action needs confirmation.".into()));
                        } else {
                            self.sortie_confirmation = Some((call, input));
                            ctx.request_repaint();
                        }
                        continue;
                    }
                    if crate::plugins::canonical_plugin_id(&plugin_id) == "subscriptions"
                        && matches!(
                            method.as_str(),
                            "subscriptions.accounts.browser_profile.reset"
                                | "subscriptions.accounts.remove"
                        )
                        && let Some(account_id) = input.get("accountId").and_then(serde_json::Value::as_str)
                    {
                        self.shutdown_account_browser_profile(account_id);
                    }
                    let request = UiCommand::PluginCall { plugin_id: plugin_id.clone(), method, input, call };
                    self.ask_for_plugin(&plugin_id, call, request);
                }
                crate::plugin_aot::PluginEffect::Rpc { method, input, .. } => {
                    if crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions"
                        && matches!(
                            method.as_str(),
                            "subscriptions.accounts.browser_profile.reset"
                                | "subscriptions.accounts.remove"
                        )
                        && let Some(account_id) = input.get("accountId").and_then(serde_json::Value::as_str)
                    {
                        self.shutdown_account_browser_profile(account_id);
                    }
                    self.send_cmd(UiCommand::PluginRpc {
                        plugin_id: plugin_id.to_owned(),
                        method,
                        input,
                    });
                }
                crate::plugin_aot::PluginEffect::OpenUrl { url } => {
                    if !url.is_empty() {
                        if crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions"
                            && let Some((profile_dir, label, account_id)) =
                                self.isolated_login_for_url(&url)
                        {
                            if let Err(err) = self.open_in_isolated_browser_profile(
                                ctx,
                                &url,
                                std::path::Path::new(&profile_dir),
                                &label,
                                account_id,
                            ) {
                                self.show_toast(
                                    Toast::failed("Could not open isolated browser profile")
                                        .detail(err),
                                );
                            }
                        } else if let Err(err) = crate::browser::open_external_url(&url) {
                            self.show_toast(Toast::failed("Could not open the link").detail(err));
                        }
                    }
                }
                crate::plugin_aot::PluginEffect::OpenBrowser {
                    url,
                    profile_dir,
                    profile_label,
                } => {
                    // The address can hold a sign-in token, so the message leaves it out.
                    if plugin_id == "sortie" && !sortie_manager_link(&url) {
                        self.show_toast(Toast::failed("Sortie gave a sign-in address that is not valid"));
                    } else if let Some(dir) = profile_dir.as_deref().filter(|d| !d.trim().is_empty()) {
                        let label = profile_label.as_deref().unwrap_or("");
                        if let Err(err) = self.open_in_isolated_browser_profile(
                            ctx,
                            &url,
                            std::path::Path::new(dir),
                            label,
                            None,
                        ) {
                            self.show_toast(
                                Toast::failed("Could not open isolated browser profile")
                                    .detail(err),
                            );
                        }
                    } else if crate::browser::open_link_in_built_in_browser(ctx, &url).is_err() {
                        self.show_toast(Toast::failed("The plugin gave an address that is not a web page"));
                    }
                }
                crate::plugin_aot::PluginEffect::OpenScreen { screen_id } => {
                    self.open_aot_screen(plugin_id.to_owned(), screen_id);
                }
                crate::plugin_aot::PluginEffect::SetComposerText { text } => {
                    if self.active_view == ActiveView::NewWorkspace {
                        if self.creating {
                            continue;
                        }
                        self.new_workspace.prompt = text;
                    } else {
                        self.composer_text = text;
                    }
                    self.focus_composer = true;
                    self.cursor_to_end = true;
                }
                crate::plugin_aot::PluginEffect::ArchiveAgent { agent_id } => {
                    self.archive_agent(agent_id);
                }
                crate::plugin_aot::PluginEffect::ArchiveWorkspace { workspace_id } => {
                    self.archive_workspace(workspace_id, false);
                }
                crate::plugin_aot::PluginEffect::ReloadAgent { agent_id, call } => {
                    let plugin_id = plugin_id.to_owned();
                    let request = UiCommand::PluginReloadAgent { plugin_id: plugin_id.clone(), agent_id, call };
                    self.ask_for_plugin(&plugin_id, call, request);
                }
                crate::plugin_aot::PluginEffect::SendMessage { agent_id, text, call } => {
                    let sent = if !matches!(self.connection, ConnectionState::Connected(_)) {
                        Err("The daemon is not connected".to_owned())
                    } else if !self.agents.contains_key(&agent_id) {
                        Err("The agent is not open".to_owned())
                    } else {
                        let draft = ComposerDraft { text: text.clone(), images: Vec::new() };
                        let behavior = self.config.send_behavior;
                        self.dispatch_message_to_agent(agent_id, text, Vec::new(), draft, behavior);
                        Ok(serde_json::Value::Null)
                    };
                    self.answer_plugin(plugin_id.to_owned(), call, sent);
                }
            }
        }
    }

    /// Polls finished Porffor builds, loads cached `.so` plugins, and compiles and runs plugins
    /// when state changes. `had_events` says that the daemon sent something since the last frame.
    pub fn poll_aot_plugins(&mut self, ctx: &egui::Context, had_events: bool) {
        for (plugin_id, res) in self.aot_plugins.poll_compiles(self.config.experimental_aot_plugins) {
            self.compile_changed(&plugin_id);
            match res {
                Ok(outcome) => {
                    if self.config.experimental_aot_plugins && !self.lists_compiled(&plugin_id) {
                        self.aot_plugins.unload(&plugin_id);
                    }
                    if let Some(outcome) = outcome {
                        self.show_toast(Toast::done(format!("{outcome} {}", self.plugin_name(&plugin_id))));
                    }
                }
                Err(err) => self.show_compile_error(&plugin_id, &err),
            }
        }
        if !self.config.experimental_aot_plugins {
            if self.aot_plugins.compiling() == 0 {
                self.aot_plugins.unload_all();
            }
            return;
        }
        self.sync_compiled_plugin_uis();
        let enabled: Vec<(String, std::path::PathBuf)> = self
            .plugins
            .iter()
            .filter(|p| p.enabled && !p.path.is_empty() && self.lists_compiled(&p.id))
            .map(|p| (p.id.clone(), std::path::PathBuf::from(&p.path)))
            .collect();
        for (id, dir) in enabled {
            if self.aot_plugins.needs_load(&id) {
                self.compile_changed(&id);
                let _ = self.aot_plugins.start_load(id, dir, ctx.clone(), true);
            }
        }
        let sortie_visible = self.sortie_explorer_workspace().is_some();
        let sortie_before = sortie_visible.then(|| self.aot_plugins.output_for("sortie").cloned()).flatten();
        for (pid, effect) in self.aot_plugins.poll_runs() {
            self.apply_aot_effects(&pid, vec![effect], ctx);
        }
        if sortie_visible {
            let sortie_after = self.aot_plugins.output_for("sortie");
            if sortie_before.as_ref().map(Arc::as_ptr) != sortie_after.map(Arc::as_ptr) {
                self.changes.pane(crate::pane::Pane::Explorer);
            }
        }
        self.sync_aot_subscriptions();
        if self.aot_plugins.any_loaded() {
            self.feed_aot_plugins(ctx, had_events);
        }
    }

    /// Active compiled page's `(plugin, screen)`.
    fn open_aot_screen_id(&self) -> Option<(&str, &str)> {
        if self.sortie_explorer_workspace().is_some() {
            return Some(("sortie", "sessions"));
        }
        let (plugin_id, screen_id) = self.selected_aot_screen.as_ref()?;
        if self.active_view != ActiveView::AotPlugin {
            return None;
        }
        let screens = self.aot_plugins.output_for(plugin_id).map_or(&[][..], |out| &out.screens);
        let known = screens.iter().any(|s| s.id == *screen_id);
        let shown = screens.first().filter(|_| !known).map_or(screen_id, |first| &first.id);
        Some((plugin_id, shown))
    }

    /// Runs the compiled plugins once the app has changed.
    fn feed_aot_plugins(&mut self, ctx: &egui::Context, had_events: bool) {
        /// Minimum interval between state snapshots (each takes a few ms).
        const LEAST_WAIT: Duration = Duration::from_millis(250);
        // What the user just changed shows at once, and all else soon.
        let draft = self.active_view == ActiveView::NewWorkspace;
        let composer_text = if draft { &self.new_workspace.prompt } else { &self.composer_text };
        let place = {
            let mut hasher = std::hash::DefaultHasher::new();
            draft.hash(&mut hasher);
            if draft {
                self.new_workspace.workspace_id.hash(&mut hasher);
            }
            self.selected_workspace_id.hash(&mut hasher);
            self.selected_agent_id.hash(&mut hasher);
            self.aot_viewport_width.to_bits().hash(&mut hasher);
            self.palette.surface0.hash(&mut hasher);
            self.palette.accent.hash(&mut hasher);
            self.open_aot_screen_id().hash(&mut hasher);
            if let Some(workspace) = self.sortie_explorer_workspace() {
                workspace.hash(&mut hasher);
                self.sortie_explorer_width().to_bits().hash(&mut hasher);
            }
            hasher.finish()
        };
        let feed = &mut self.aot_feed;
        let urgent = feed.place != place || feed.answered;
        feed.stale |= had_events
            || urgent
            || feed.minute != self.frame_now_secs / 60
            || feed.composer_text != *composer_text;
        let waited = feed.built.map_or(Duration::MAX, |at| at.elapsed());
        if feed.stale && (urgent || waited >= LEAST_WAIT) {
            let input = self.build_aot_input_json(None, &[]);
            self.aot_feed = AotFeed {
                input: input.into(),
                built: Some(Instant::now()),
                place,
                minute: self.frame_now_secs / 60,
                composer_text: composer_text.clone(),
                stale: false,
                answered: false,
            };
        } else if feed.stale {
            ctx.request_repaint_after(LEAST_WAIT - waited);
        }
        let open = self.open_aot_screen_id().map(|(plugin_id, _)| plugin_id.to_owned());
        for (plugin_id, event) in std::mem::take(&mut self.plugin_events) {
            self.dispatch_aot_event(&plugin_id, &event, ctx);
        }
        for (plugin_id, answers) in std::mem::take(&mut self.aot_answers) {
            // A plugin that asks again after each answer would never pause.
            let wait = self.aot_plugins.answer_wait(&plugin_id, open.as_deref() == Some(&plugin_id));
            if wait > Duration::ZERO {
                ctx.request_repaint_after(wait);
                self.aot_answers.insert(plugin_id, answers);
                continue;
            }
            let input = self.build_aot_input_json(None, &answers);
            self.aot_plugins.run_now(&plugin_id, input.into(), None, ctx);
        }
        let input = &self.aot_feed.input;
        if let Some(wait) = self.aot_plugins.run_due(input, urgent, open.as_deref(), ctx) {
            ctx.request_repaint_after(wait);
        }
        if self.active_view == ActiveView::AotPlugin || self.sortie_explorer_workspace().is_some() {
            ctx.request_repaint_after(Duration::from_secs(60 - self.frame_now_secs.rem_euclid(60) as u64));
        }
    }

    /// Asks the plugin to store `change`. The list and the typed text stay until it did.
    pub fn save_alias(&mut self, change: crate::plugins::AliasChange) {
        if self.aliases.is_saving() {
            return;
        }
        let is_connected = matches!(self.connection, ConnectionState::Connected(_));
        if !is_connected || self.aliases.revision.is_empty() {
            let reason = if is_connected { "the aliases are not loaded yet" } else { "the daemon is not connected" };
            self.aliases.error = Some(format!("Not saved: {reason}."));
            return;
        }
        let mut aliases = self.aliases.aliases.clone();
        match &change.text {
            Some(text) => _ = aliases.insert(change.name.clone(), text.clone()),
            None => _ = aliases.remove(&change.name),
        }
        self.aliases.error = None;
        self.aliases.saving = Some(change);
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id("alias"),
            method: "settings.aliases.write".into(),
            input: json!({ "revision": self.aliases.revision, "values": { "aliases": aliases } }),
        });
    }

    pub(crate) fn alias_compression_available(&self) -> bool {
        self.manager_available() && self.features().plugin_subscriptions
    }

    pub(crate) fn compress_aliases(&mut self) {
        if !self.alias_compression_available() || !self.aliases.can_compress() {
            return;
        }
        let sub = ALIAS_COMPRESSION_SUB_START + self.aliases.next_compression_sub;
        self.aliases.next_compression_sub += 1;
        let command = UiCommand::PluginRpcSubscribe {
            plugin_id: self.resolve_plugin_id(crate::manager::PLUGIN),
            method: "manager.aliases.compress".into(),
            input: json!({ "aliases": self.aliases.aliases }),
            sub,
        };
        if !self.client.as_ref().is_some_and(|client| client.cmd_tx.send(command).is_ok()) {
            self.show_toast(Toast::failed("Could not compress aliases").detail(crate::client::NOT_CONNECTED));
            return;
        }
        self.aliases.error = None;
        self.aliases.compression = Some(AliasCompression {
            sub,
            revision: self.aliases.revision.clone(),
        });
        self.changes.pane(crate::pane::Pane::Page);
    }

    pub(crate) fn alias_compression_news(&mut self, sub: u64, news: PluginNews) {
        let output = match news {
            PluginNews::Live => return,
            PluginNews::Event(event) => {
                self.send_cmd(UiCommand::PluginRpcRelease {
                    plugin_id: self.resolve_plugin_id(crate::manager::PLUGIN),
                    sub,
                });
                event
                    .get("aliases")
                    .cloned()
                    .and_then(|v| serde_json::from_value::<BTreeMap<String, String>>(v).ok())
                    .ok_or_else(|| {
                        event
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("The Manager returned an invalid reply")
                            .to_owned()
                    })
            }
            PluginNews::Refused(reason) => Err(reason),
            PluginNews::Ended | PluginNews::Lost => Err("The connection to the Manager ended".into()),
        };

        let Some(request) = self.aliases.compression.take_if(|r| r.sub == sub) else { return };
        self.changes.pane(crate::pane::Pane::Page);

        let compressed = match output {
            Ok(map) => map,
            Err(reason) => {
                self.show_toast(Toast::failed("Could not compress aliases").detail(reason));
                return;
            }
        };

        if self.aliases.revision != request.revision || self.aliases.is_saving() {
            self.show_toast(
                Toast::warning("Aliases changed while compressing").detail("Try compressing again"),
            );
            return;
        }

        let mut next = self.aliases.aliases.clone();
        let mut changed = 0usize;
        let mut before_words = 0usize;
        let mut after_words = 0usize;
        for (name, original) in &self.aliases.aliases {
            let Some(candidate) = compressed.get(name).map(|s| s.trim()) else { continue };
            if candidate.is_empty() {
                continue;
            }
            if original.contains("{args}") && !candidate.contains("{args}") {
                continue;
            }
            if candidate.chars().count() < original.trim().chars().count() {
                before_words += original.split_whitespace().count();
                after_words += candidate.split_whitespace().count();
                next.insert(name.clone(), candidate.to_owned());
                changed += 1;
            }
        }

        if changed == 0 {
            self.show_toast(
                Toast::done("Aliases unchanged").detail("The Manager found no shorter wording"),
            );
            return;
        }

        self.aliases.error = None;
        self.aliases.compress_saving = Some(AliasCompressSummary {
            changed,
            before_words,
            after_words,
        });
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id("alias"),
            method: "settings.aliases.write".into(),
            input: json!({ "revision": self.aliases.revision, "values": { "aliases": next } }),
        });
    }

    pub(super) fn alias_compression_disconnected(&mut self) {
        if let Some(request) = self.aliases.compression.as_ref() {
            self.alias_compression_news(request.sub, PluginNews::Lost);
        }
        if self.aliases.compress_saving.take().is_some() {
            self.show_toast(
                Toast::failed("Compressed aliases not saved")
                    .detail("The connection dropped before the daemon answered"),
            );
        }
    }

    pub fn read_aliases(&mut self) {
        self.aliases.load_error = None;
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id("alias"),
            method: "settings.aliases.read".into(),
            input: json!({}),
        });
    }

    pub(super) fn alias_not_saved(&mut self, reason: &str) {
        if let Some(change) = self.aliases.saving.take() {
            let verb = if change.text.is_some() { "saved" } else { "removed" };
            let error = format!("/{} was not {verb}: {reason}", change.name);
            if let Some((agent_id, command)) = self.aliases.unsent.take() {
                if let Some(agent_id) = agent_id {
                    self.restore_draft(
                        &agent_id,
                        ComposerDraft {
                            text: command,
                            images: Vec::new(),
                        },
                    );
                } else if self.composer_text.is_empty() {
                    self.composer_text = command;
                }
            }
            if self.active_view != ActiveView::Aliases {
                self.show_toast(Toast::failed(error.clone()));
            }
            self.aliases.error = Some(error);
        } else if self.aliases.compress_saving.take().is_some() {
            let error = format!("Compressed aliases were not saved: {reason}");
            self.show_toast(Toast::failed("Compressed aliases not saved").detail(reason));
            self.aliases.error = Some(error);
        }
    }

    pub(super) fn answer_sortie_prefetch(&mut self, call: u64, result: Result<serde_json::Value, String>) {
        self.aot_calls.remove(&("sortie".into(), call));
        if let Ok(reply) = &result {
            self.handle_plugin_rpc_response("sortie", "sessions.list", false, reply.clone());
        } else {
            self.aot_feed.answered = true;
        }
        self.answer_plugin("sortie".into(), call, result);
    }

    pub(crate) fn sortie_available(&self) -> bool {
        self.explorer_workspace_id().is_some()
            && self.plugins.iter().any(|plugin| plugin.id == "sortie")
    }

    pub(crate) fn sortie_running(&self) -> Option<usize> {
        let (workspace, running) = self.sortie_running.as_ref()?;
        (self.explorer_workspace_id() == Some(workspace.as_str())
            && matches!(self.connection, ConnectionState::Connected(_))
            && self.has_plugin("sortie")
            && self.lists_compiled("sortie"))
            .then_some(*running)
    }

    pub(crate) fn sortie_explorer_open(&self) -> bool {
        self.show_right_explorer
            && !self.focus_mode
            && self.explorer.active_tab == ExplorerTab::Sortie
    }

    pub(crate) fn show_sortie_composer_pill(&self) -> bool {
        self.sortie_available()
            && (self.sortie_running().is_some_and(|n| n > 0) || self.sortie_explorer_open())
    }

    #[cfg(test)]
    pub(crate) fn set_sortie_running(&mut self, value: Option<(String, usize)>) {
        self.sortie_running = value;
    }

    pub(crate) fn open_sortie_explorer(&mut self) {
        if !self.sortie_available() {
            return;
        }
        self.focus_mode = false;
        self.show_right_explorer = true;
        self.sync_explorer_for_selected();
        self.explorer.active_tab = ExplorerTab::Sortie;
        self.changes.pane(crate::pane::Pane::Explorer);
        self.changes.pane(crate::pane::Pane::Composer);
    }

    pub(crate) fn sortie_explorer_workspace(&self) -> Option<&str> {
        (self.active_view == ActiveView::Conversation
            && self.show_right_explorer
            && !self.focus_mode
            && self.explorer.active_tab == ExplorerTab::Sortie
            && matches!(self.connection, ConnectionState::Connected(_))
            && self.lists_compiled("sortie")
            && self.has_plugin("sortie"))
            .then(|| self.explorer_workspace_id())
            .flatten()
    }

    fn sortie_explorer_width(&self) -> f32 {
        (self.right_explorer_width / 16.0).floor() * 16.0
    }

    fn sortie_explorer_input(&self) -> Option<serde_json::Value> {
        self.sortie_explorer_workspace().map(|id| {
            json!({ "workspaceId": id, "width": self.sortie_explorer_width() })
        })
    }

    pub(super) fn refresh_subscriptions(&mut self) {
        if self.use_builtin_subscriptions() && self.has_plugin("subscriptions") {
            self.subscriptions_asked = Some(Instant::now());
            self.send_cmd(UiCommand::PluginRpc {
                plugin_id: self.resolve_plugin_id("subscriptions"),
                method: "subscriptions.state".into(),
                input: json!({ "refreshUsage": false }),
            });
        }
    }

    pub fn refresh_subscriptions_usage(&mut self) {
        self.refresh_usage_for(json!({}));
    }

    pub fn refresh_usage_for(&mut self, mut input: serde_json::Value) {
        input["refreshUsage"] = json!(true);
        if self.subscriptions_refreshing || !matches!(self.connection, ConnectionState::Connected(_)) {
            return;
        }
        self.subscriptions_refreshing = true;
        self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id("subscriptions"),
            method: "subscriptions.state".into(),
            input,
        });
    }

    pub(crate) fn handle_plugin_rpc_response(
        &mut self,
        plugin_id: &str,
        method: &str,
        refresh_usage: bool,
        output: serde_json::Value,
    ) {
        self.aot_feed.answered = true;
        if (plugin_id, method) != ("sortie", "manager.open") {
            self.plugin_rpc_cache.insert(method.to_owned(), output.clone());
        }
        if let Some(rest) = method.strip_prefix("settings.")
            && let Some(sid) = rest
                .strip_suffix(".read")
                .or_else(|| rest.strip_suffix(".write"))
            && let Some(values) = output.get("values").cloned()
        {
            let rev = output
                .get("revision")
                .and_then(|v| v.as_str())
                .unwrap_or("1")
                .to_owned();
            self.plugin_settings_cache
                .insert(sid.to_owned(), (rev, values));
        }
        match (crate::plugins::canonical_plugin_id(plugin_id), method) {
            ("sortie", "sessions.list") => {
                let workspace = output.pointer("/workspace/id").and_then(serde_json::Value::as_str);
                if workspace.is_some() && workspace == self.explorer_workspace_id()
                    && output.get("pending").and_then(serde_json::Value::as_bool) == Some(false)
                {
                    self.sortie_running = output.pointer("/snapshot/sessions")
                        .and_then(serde_json::Value::as_array)
                        .map(|sessions| {
                            let running = sessions.iter().filter(|session| {
                                session.get("machine").and_then(serde_json::Value::as_str) == Some("running")
                            }).count();
                            (workspace.unwrap_or_default().to_owned(), running)
                        });
                    self.changes.pane(crate::pane::Pane::Composer);
                }
            }
            ("subscriptions", "subscriptions.state") => {
                // Skip overwriting optimistic account edits with a stale background poll
                // that was in flight while an account mutation was submitted.
                if self.account_changes.in_flight_mutations == 0
                    && let Ok(view) = serde_json::from_value::<SubscriptionsStateView>(output)
                {
                    self.subscriptions = view;
                    self.accounts_read();
                    self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
                }
                if refresh_usage && std::mem::take(&mut self.subscriptions_refreshing) {
                    self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
                    self.show_toast(Toast::done("Usage refreshed"));
                }
            }
            ("subscriptions", "subscriptions.agents.account") => {
                self.finish_account_switch(output["failed"].as_array().is_some_and(|v| !v.is_empty()));
                if let Some(failed) =
                    output.get("failed").and_then(serde_json::Value::as_array).filter(|arr| !arr.is_empty())
                {
                    let detail = failed
                        .first()
                        .and_then(|item| item.get("error").and_then(serde_json::Value::as_str))
                        .unwrap_or("account reload failed");
                    self.show_toast(Toast::failed("Account not switched").detail(detail));
                } else if let Some(continued_id) = output
                    .pointer("/continuedIn/agentId")
                    .and_then(serde_json::Value::as_str)
                {
                    let title = self.agents.get(continued_id).map(|agent| agent.snapshot.display_title());
                    self.show_toast(Toast::done("Account switched").detail(title.map_or_else(
                        || "The chat goes on in a new agent".to_owned(),
                        |title| format!("The chat goes on in “{title}”"),
                    )));
                } else if output
                    .get("deferred")
                    .and_then(serde_json::Value::as_array)
                    .is_some_and(|arr| !arr.is_empty())
                {
                    self.show_toast(Toast::note("The account changes when the running turn ends"));
                }
                self.send_cmd(UiCommand::PluginRpc {
                    plugin_id: self.resolve_plugin_id("subscriptions"),
                    method: "subscriptions.state".into(),
                    input: json!({ "refreshUsage": false }),
                });
            }
            ("subscriptions", "subscriptions.accounts.browser_profile.open") => {
                self.handle_browser_profile_open_response(&output);
                self.send_cmd(UiCommand::PluginRpc {
                    plugin_id: self.resolve_plugin_id("subscriptions"),
                    method: "subscriptions.state".into(),
                    input: json!({ "refreshUsage": false }),
                });
            }
            ("subscriptions", "subscriptions.accounts.browser_profile.reset") => {
                if let Some(account_id) = output.get("accountId").and_then(serde_json::Value::as_str) {
                    self.shutdown_account_browser_profile(account_id);
                }
                self.account_answered(method, Ok(&output));
                self.send_cmd(UiCommand::PluginRpc {
                    plugin_id: self.resolve_plugin_id("subscriptions"),
                    method: "subscriptions.state".into(),
                    input: json!({ "refreshUsage": false }),
                });
            }
            ("subscriptions", _) => {
                if method == "subscriptions.login.start"
                    && self.account_dialog.is_none()
                    && let Ok(login) = serde_json::from_value::<crate::plugins::LoginView>(output.clone())
                {
                    self.record_isolated_login(&login);
                    if let Err(err) = self.maybe_queue_isolated_login_open(&login, "") {
                        self.show_toast(
                            Toast::failed("Could not open isolated browser profile").detail(err),
                        );
                    }
                }
                self.account_answered(method, Ok(&output));
                // After any mutation RPC, refresh subscriptions state so UI stays exact.
                self.send_cmd(UiCommand::PluginRpc {
                    plugin_id: self.resolve_plugin_id("subscriptions"),
                    method: "subscriptions.state".into(),
                    input: json!({ "refreshUsage": false }),
                });
            }
            ("alias", "settings.aliases.read") | ("alias", "settings.aliases.write") => {
                let is_write = method == "settings.aliases.write";
                let status = output.get("status").and_then(serde_json::Value::as_str).unwrap_or_default();
                let reason = output.get("error").and_then(serde_json::Value::as_str).unwrap_or("the plugin gave no reason");
                match (is_write, status) {
                    (true, "conflict") => {
                        self.alias_not_saved("the aliases changed in the meantime. Check the list and try again.");
                        self.read_aliases();
                        return;
                    }
                    (true, "invalid") => return self.alias_not_saved(reason),
                    (true, _) => {
                        if let (Some(_), Some(change)) = (self.aliases.unsent.take(), &self.aliases.saving) {
                            let done = if change.text.is_some() { "Saved" } else { "Removed" };
                            self.show_toast(Toast::done(format!("{done} /{}", change.name)));
                        }
                        if let Some(AliasChange { name, text: Some(text) }) = self.aliases.saving.take()
                            && name == self.aliases.new_name.trim().trim_start_matches('/')
                            && text == self.aliases.new_expansion.trim()
                        {
                            self.aliases.new_name.clear();
                            self.aliases.new_expansion.clear();
                        }
                        if let Some(summary) = self.aliases.compress_saving.take() {
                            let count = if summary.changed == 1 {
                                "1 alias".to_owned()
                            } else {
                                format!("{} aliases", summary.changed)
                            };
                            self.show_toast(Toast::done("Aliases compressed").detail(format!(
                                "{count} · Words {} → {}",
                                summary.before_words,
                                summary.after_words,
                            )));
                        }
                    }
                    (false, "invalid") => {
                        self.aliases.load_error = Some(reason.to_owned());
                        return;
                    }
                    (false, _) => self.aliases.load_error = None,
                }
                if let Some(rev) = output.get("revision").and_then(|v| v.as_str()) {
                    self.aliases.revision = rev.to_owned();
                }
                if let Some(map_val) = output
                    .get("values")
                    .and_then(|v| v.get("aliases"))
                    .cloned()
                    && let Ok(map) = serde_json::from_value::<BTreeMap<String, String>>(map_val)
                {
                    self.aliases.aliases = map;
                }
            }
            ("cleanup", "stuck.list") => {
                self.cleanup.scanning = false;
                self.cleanup.claude_scan_failed = !output.is_object();
                if let Some(arr) = output.get("agents").cloned()
                    && let Ok(agents) = serde_json::from_value::<Vec<StuckAgent>>(arr)
                {
                    for agent in &agents {
                        self.ensure_provider_subagents_listed(&agent.agent_id);
                    }
                    self.cleanup.stuck_agents = agents;
                }
                self.cleanup.unresolved = output
                    .get("unresolved")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0) as u32;
            }
            ("cleanup", "stuck.purge") => {
                let count = output
                    .get("purged")
                    .and_then(|v| v.as_array())
                    .map_or(0, Vec::len);
                let purged = self.cleanup.purging.take();
                self.cleanup.error = None;
                self.cleanup.last_message = None;
                if count == 0 {
                    self.cleanup.error = Some("No subagent was ended. It may have finished by itself. Rescan to check.".to_owned());
                    return;
                }
                let ended = format!("Ended {}.", plural(count, "subagent"));
                // A reload would interrupt a turn that runs.
                let agent = purged.filter(|agent| self.agents.contains_key(&agent.agent_id));
                let runs = |agent: &StuckAgent| {
                    agent.running || self.agents.get(&agent.agent_id).is_some_and(|entry| entry.snapshot.is_running())
                };
                match agent {
                    Some(agent) if !runs(&agent) => {
                        self.send_cmd(UiCommand::PluginReloadAgent {
                            plugin_id: self.resolve_plugin_id("cleanup"),
                            agent_id: agent.agent_id,
                            call: Self::CLEANUP_RELOAD,
                        });
                        self.cleanup.last_message = Some(ended);
                    }
                    Some(_) => {
                        self.cleanup.last_message =
                            Some(format!("{ended} The agent is running, so its list changes at its next reload."));
                    }
                    None => self.cleanup.last_message = Some(ended),
                }
            }
            ("cleanup", "cleanup.missing_paths") => {
                let missing = output.get("missing").cloned().unwrap_or_default();
                self.cleanup.missing_paths = serde_json::from_value(missing).unwrap_or_default();
                self.cleanup.stale.0 = Default::default();
            }
            ("yolo", "yolo.status" | "yolo.disable") => {
                self.yolo_plugin = serde_json::from_value(output).ok();
            }
            ("daybreak", "daybreak.toggle") => {
                self.show_toast(Toast::done("Daybreak updated"));
            }
            _ => {}
        }
    }
}

impl AppState {
    pub(crate) fn confirm_sortie(&mut self, ctx: &egui::Context) -> bool {
        use crate::ui::widgets::{ButtonKind, TextButton, confirm_dialog};

        let Some((_, input)) = &self.sortie_confirmation else { return false };
        let (label, warning) = match input["action"].as_str() {
            Some("release") => ("Release machine", "This may permanently delete the machine, files and associated conversation."),
            Some("sync") => ("Sync workspace", "Upload the workspace to ~/sortie-sync. Matching files will be overwritten. Check for secrets first."),
            _ => ("Stop workload", "The machine and its files will remain available."),
        };
        let id = input["sessionId"].as_str().unwrap_or_default();
        let answer = if self.lists_compiled("sortie") && self.open_aot_screen_id() == Some(("sortie", "sessions")) {
            confirm_dialog(ctx, &self.palette, "sortie_confirm", 420., label, |ui| {
                ui.strong(id);
                ui.label(warning);
            }, TextButton::new(ButtonKind::Danger, label))
        } else {
            Some(false)
        };
        if let Some(yes) = answer {
            let (call, input) = self.sortie_confirmation.take().unwrap();
            ctx.request_repaint();
            if yes {
                self.ask_for_plugin("sortie", call, UiCommand::PluginCall {
                    plugin_id: "sortie".into(), method: "terminals.start".into(), input, call,
                });
            } else {
                self.answer_plugin("sortie".into(), call, Ok(json!({
                    "title": "", "error": null
                })));
            }
        }
        true
    }
}

pub(crate) fn sortie_manager_link(url: &str) -> bool {
    let Some((port, token)) = url.strip_prefix("http://127.0.0.1:")
        .and_then(|rest| rest.split_once("/login#")) else { return false };
    port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|p| p > 0)
        && !token.is_empty()
        && token.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
