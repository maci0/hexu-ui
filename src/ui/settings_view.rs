use crate::client::UiCommand;
use crate::state::{ActiveView, AppState, ConnectionState, LastPick, starting_thinking};
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::settings::ConnectionTone;
use crate::ui::{bug_reports, daemon_settings, settings, setup, voice_settings};
use egui::Ui;

pub(super) fn dispatch_settings(state: &mut AppState, patch: Option<serde_json::Value>, voice: Option<voice_settings::VoiceAction>) {
    if let Some(patch) = patch {
        state.submit_daemon_config_patch(patch);
    }
    if let Some(va) = voice {
        match va {
            voice_settings::VoiceAction::RefreshModels => {
                state.send_cmd(UiCommand::ListLocalSpeechModels);
            }
            voice_settings::VoiceAction::DownloadModel(model_id) => {
                state.send_cmd(UiCommand::DownloadLocalSpeechModel { model_id });
            }
            voice_settings::VoiceAction::DeleteModel(model_id) => {
                state.send_cmd(UiCommand::DeleteLocalSpeechModel { model_id });
            }
        }
    }
}

pub(super) fn show_settings(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    state.poll_plugin_storage(ui.ctx());
    let storage_local = state.is_local_host() && !cfg!(target_arch = "wasm32");
    let manager_install = state.manager_install_available().then(|| state.manager_install_busy());
    let profile_controls = state.daemon_drafts.profiles.controls_key()
        .filter(|_| state.supports_profiles())
        .and_then(|key| state.ensure_provider_controls_loaded(key, &Default::default()));
    let (tone, status) = match &state.connection {
        ConnectionState::Connected(info) => {
            let proto = match info.wire_protocol_version() {
                3 => " · TP3",
                1 => " · TP1",
                _ if !info.is_hexu_daemon() => " · Standard Paseo",
                _ => "",
            };
            (
                ConnectionTone::Connected,
                format!("{}, version {}{}", info.hostname, info.version, proto),
            )
        }
        ConnectionState::Connecting(url) => (ConnectionTone::Connecting, url.clone()),
        ConnectionState::Disconnected(reason) => (ConnectionTone::Offline, reason.clone()),
    };
    let previous_starts = [state.config.sidebar.inbox.start, state.config.sidebar.working.start, state.config.sidebar.tools.start];
    let previous_budgets = state.config.budgets;
    let previous_alert_mode = state.config.alert_mode();
    let previous_terminal_theme = state.config.terminal_theme;
    let previous_experimental = settings::experimental_state_fingerprint(&state.config);
    let previous_vsync = state.config.vsync;
    let previous_max_fps = state.config.effective_max_fps();
    let hexu_skills_host = match &state.connection {
        ConnectionState::Connected(info) if info.features.skill_management => {
            Some(if info.hostname.is_empty() {
                "Connected daemon"
            } else {
                info.hostname.as_str()
            })
        }
        _ => None,
    };
    let speech_supported = matches!(
        &state.connection,
        ConnectionState::Connected(info) if info.features.speech_settings
    );
    let bug_obstacle = crate::bug_reports::obstacle(state);
    let features = state.features();
    let is_local_daemon = crate::local_diff::is_local_daemon(&state.daemon_url);
    let connected_local_runtime = if is_local_daemon {
        match &state.connection {
            ConnectionState::Connected(info) => Some(if info.is_hexu_daemon() {
                crate::hexu_cli::DaemonRuntime::Hexu
            } else {
                crate::hexu_cli::DaemonRuntime::StandardPaseo
            }),
            _ => None,
        }
    } else {
        None
    };
    state.daemon_control.set_connected_local_runtime(connected_local_runtime);
    let local_workspace = state.selected_workspace_id.as_ref()
        .filter(|_| connected_local_runtime == Some(crate::hexu_cli::DaemonRuntime::Hexu))
        .and_then(|id| state.workspaces.get(id));
    state.daemon_control.set_shadow_workspace(local_workspace.map(|ws| (ws.id.as_str(), ws.display_name())));
    let local_agents = if is_local_daemon {
        settings::LocalAgents {
            working: state.agents.values().filter(|agent| !agent.snapshot.is_finished()).count(),
            survive_restart: features.agents_survive_restart,
        }
    } else {
        settings::LocalAgents::default()
    };
    let clipboard_sync_summary = state
        .clipboard_sync
        .summary_text(&state.config.clipboard_sync, (tone == ConnectionTone::Connected).then_some(features.clipboard_sync));
    let supports_profiles = state.supports_profiles();
    let microvm_install = state.microvm_install_view();
    let repo_host = match &state.connection {
        ConnectionState::Connected(info) if state.is_local_host() && features.plugin_source_installation => Some(info.server_id.as_str()),
        _ => None,
    };
    let workspace_folder = state.selected_workspace_id.as_ref().and_then(|id| state.workspaces.get(id)).map(|ws| ws.directory());
    let computer = match &state.connection {
        ConnectionState::Connected(info) if state.is_remote_host() && !info.hostname.is_empty() => info.hostname.clone(),
        _ if state.is_remote_host() => "the other computer".to_owned(),
        _ => "this computer".to_owned(),
    };
    let active_workspace_pair = state
        .selected_workspace_id
        .as_ref()
        .and_then(|id| state.workspaces.get(id))
        .map(|ws| (ws.id.clone(), ws.display_name().to_owned()));
    let is_hexu_daemon = matches!(
        &state.connection,
        ConnectionState::Connected(info) if info.is_hexu_daemon()
    );
    let daemon_mcp_servers = state
        .daemon_config
        .as_ref()
        .filter(|_| tone == ConnectionTone::Connected)
        .map(|cfg| cfg.mcp_servers.clone());
    let agent_choice = state.new_workspace.agent_choice();
    let mut new_chat = agent_choice.clone();
    let prefetch_diag = state.prefetch_diagnostics();
    let host_statuses = state.config.hosts.iter().map(|host| super::sidebar::saved_host_status(state, host)).collect();
    let playback = super::vibe::Playback::read(state);
    let action = settings::show_settings_screen(
        ui,
        &mut state.config,
        p,
        (tone, &status),
        &mut state.settings_url_draft,
        &mut state.settings_password_draft,
        settings::Build {
            time: state.build_time.as_deref(),
            update_ready: state.update_ready,
            updates_itself: state.updates_itself,
            managed_by_hexu: crate::releases::is_managed_by_hexu(),
            package_label: crate::releases::package_label(),
            skipped: state.update_skipped.as_ref(),
            status: &state.update_status,
        },
        &mut state.hexu_updates,
        daemon_settings::DaemonView {
            supports_profiles,
            profile_controls,
            features,
            saving: state.pending_daemon_config_saves > 0,
            connected: tone == ConnectionTone::Connected,
            config: state.daemon_config.as_mut().filter(|_| tone == ConnectionTone::Connected),
            providers: &mut state.providers,
            drafts: &mut state.daemon_drafts,
        },
        settings::VoiceParams {
            playback,
            supported: speech_supported,
            models: &mut state.voice_models,
            drafts: &mut state.voice_drafts,
        },
        &mut state.connectors_ui,
        settings::connectors::ConnectorsContext {
            connected: tone == ConnectionTone::Connected,
            is_hexu_daemon,
            daemon_servers: daemon_mcp_servers.as_ref(),
            active_workspace: active_workspace_pair
                .as_ref()
                .map(|(id, name)| (id.as_str(), name.as_str())),
        },
        &mut state.mcp_settings,
        settings::PluginsView {
            connected: tone == ConnectionTone::Connected,
            manager_install,
            repo_host,
            workspace_folder,
            gallery: &state.gallery,
            features,
            plugins: &state.plugins,
            catalog: &state.plugin_catalog,
            logs: &state.plugin_logs,
            aot: &state.aot_plugins,
            storage: Some(super::plugin_settings::storage::View {
                panel: &state.plugin_storage,
                local: storage_local,
                connected: tone == ConnectionTone::Connected,
                available: tone == ConnectionTone::Connected && (features.plugin_storage || storage_local),
            }),
        },
        settings::LanConnectionView {
            computer,
            relay_controls: features.relay_controls,
            supported: features.lan_pairing,
            pairing: &mut state.pairing,
            remote_devices: &mut state.remote_devices,
            pairing_supported: features.daemon_status_rpc,
            remote_devices_supported: features.daemon_accounts,
            standard_paseo: matches!(&state.connection, ConnectionState::Connected(info) if !info.is_hexu_daemon()),
            current_daemon_url: &state.daemon_url,
            host_statuses,
            relay_status: state
                .daemon_status
                .as_ref()
                .and_then(|st| st.relay.as_ref()),
            state: &mut state.lan,
            clipboard_sync_supported: features.clipboard_sync,
            clipboard_sync_paused: state.clipboard_sync.paused,
            clipboard_sync_summary,
        },
        hexu_skills_host,
        bug_reports::SettingsView { reports: &state.bug_reports, obstacle: bug_obstacle.as_deref(), features },
        &mut state.daemon_control,
        local_agents,
        &microvm_install,
        &mut state.keybinding_recorder,
        &mut new_chat,
        &prefetch_diag,
    );
    if new_chat != agent_choice {
        new_chat.thinking_option_id =
            starting_thinking(&state.config, &state.providers, &new_chat.provider, new_chat.model.as_deref());
        let pick = (new_chat.provider == agent_choice.provider).then(|| (new_chat.provider.clone(), new_chat.model.clone()));
        state.new_workspace.choose_agent(new_chat);
        if let Some((provider, model)) = pick {
            state.remember_pick(&provider, LastPick::Model(model));
        }
        state.restore_last_picks();
    }
    if let Some(command) = action.mcp_command
        && !state.try_send_cmd(command)
    {
        state.mcp_settings.send_failed();
        ui.ctx().request_repaint();
    }
    if let Some(plan) = action.install_microvm {
        state.start_microvm_install(ui.ctx(), plan);
    }
    if action.view_microvm_terminal {
        state.open_microvm_install_terminal();
    }
    if let Some(action) = action.bug_report {
        state.bug_reports.act(action);
        ui.ctx().request_repaint();
    }
    if action.start_setup {
        setup::open(state);
        ui.ctx().request_repaint();
    }
    if action.start_tour {
        setup::open_tour(state);
        ui.ctx().request_repaint();
    }
    state.restart_requested |= action.restart;
    state.check_updates_requested |= action.check_updates;
    state.install_update_requested |= action.install_hexu_ui_update;
    dispatch_settings(state, action.daemon_patch, action.voice_action);
    if let Some(playback) = action.playback {
        playback.apply(ui.ctx(), state);
    }
    if action.test_alert {
        state.test_alert();
    }
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    if action.install_hexu_ui_skills {
        match crate::tabbar::install_local_skills() {
            Ok(()) => state.show_toast(
                Toast::done("The hexu skills are installed").detail("Reload the skills of your running agents"),
            ),
            Err(error) => state.show_toast(Toast::failed("Could not install all hexu skills").detail(error)),
        }
        if !state.skills.busy() {
            state.skills.refresh(ui.ctx(), false);
        }
        settings::skills::refresh(ui.ctx());
    }
    if action.install_hexu_skills {
        state.send_cmd(UiCommand::ReconcileAgentSkills);
    }
    if let Some((id, storage)) = action.plugin_storage {
        state.manage_plugin_storage(ui.ctx(), id, storage);
    }
    if let Some(pa) = action.plugin_action {
        match pa {
            settings::PluginAction::InstallManager => state.install_bundled_manager_now(ui.ctx()),
            settings::PluginAction::Browse => {
                state.gallery.loading = true;
                state.gallery.error = None;
                state.ask(crate::ask::Ask::PluginRegistry);
            }
            settings::PluginAction::EnableAndInstall(path) => {
                state.gallery.installing = Some(path.clone());
                state.gallery.error = None;
                state.changes.pane(crate::pane::Pane::Conversation);
                state.ask(crate::ask::Ask::EnablePluginsForRepo(path));
            }
            settings::PluginAction::Install(source) => {
                state.gallery.installing = Some(source.clone());
                state.gallery.error = None;
                state.changes.pane(crate::pane::Pane::Conversation);
                state.ask(crate::ask::Ask::InstallPlugin(source));
            }
            settings::PluginAction::CheckUpdates => {
                state.send_cmd(UiCommand::PluginList);
                state.gallery.error = None;
                if features.plugin_registry && !state.gallery.loading {
                    state.gallery.loading = true;
                    state.ask(crate::ask::Ask::PluginRegistry);
                }
                if features.plugin_source_updates && !state.gallery.checking {
                    state.gallery.checking = true;
                    state.ask(crate::ask::Ask::CheckPluginUpdates);
                }
            }
            settings::PluginAction::Update(id) => state.update_plugins(Some(&id)),
            settings::PluginAction::UpdateAll => state.update_plugins(None),
            settings::PluginAction::SetEnabled(plugin_id, enabled) => {
                if enabled {
                    state.send_cmd(UiCommand::PluginEnable { plugin_id });
                } else {
                    state.send_cmd(UiCommand::PluginDisable { plugin_id });
                }
            }
            settings::PluginAction::Reload(plugin_id) => {
                state.send_cmd(UiCommand::PluginReload { plugin_id });
            }
            settings::PluginAction::Remove(plugin_id) => {
                if let Err(message) = state.remove_plugin_preserving_storage(plugin_id) {
                    state.show_toast(Toast::warning(message));
                }
            }
            settings::PluginAction::FetchLogs(plugin_id) => {
                state.send_cmd(UiCommand::PluginLogsGet { plugin_id });
            }
            settings::PluginAction::FetchCatalog => state.send_cmd(UiCommand::PluginCatalogGet),
            settings::PluginAction::CompileAot(plugin_id) => {
                let ctx = ui.ctx().clone();
                state.compile_aot_plugin(&plugin_id, &ctx);
            }
            settings::PluginAction::CompileAllAot => {
                let ctx = ui.ctx().clone();
                state.compile_all_aot_plugins(&ctx);
            }
            settings::PluginAction::OpenAotScreen(plugin_id, screen_id) => {
                state.open_aot_screen(plugin_id, screen_id);
            }
            settings::PluginAction::ConfigureComputerUse => {
                if state.cua_available() {
                    state.open_view(ActiveView::Conversation);
                    state.open_cua_explorer();
                }
            }
            settings::PluginAction::OpenPage(view) => state.open_view(view),
            settings::PluginAction::ApplyPluginTheme(theme) => {
                state.set_plugin_theme(ui.ctx(), theme.id);
            }
        }
    }
    if let Some(kind) = action.theme_changed {
        state.set_theme(ui.ctx(), kind);
    }
    if let Some(theme) = action.plugin_theme_changed {
        state.set_plugin_theme(ui.ctx(), theme.id);
    }
    if action.manager_name_changed {
        let next_name = state.config.manager_name.clone();
        state.set_manager_name(&next_name, true);
    }
    if action.reset_prefetch_model {
        state.reset_prefetch_model();
        state.show_toast(Toast::done("Reset learned prefetch model"));
    }
    if action.config_changed {
        state.adaptive_prefetch.set_enabled(state.config.adaptive_prefetch);
        if action.sidebar_reset {
            for category in crate::config::ToolCategory::ALL {
                crate::session::remember_flag(category.fold_key(), false);
            }
            [state.inbox_open, state.working_open, state.tools_open] = [false; 3];
            state.sidebar_navigation_height = None;
        } else {
            let sidebar = &state.config.sidebar;
            for ((start, open), previous) in [
                (sidebar.inbox.start, &mut state.inbox_open),
                (sidebar.working.start, &mut state.working_open),
                (sidebar.tools.start, &mut state.tools_open),
            ].into_iter().zip(previous_starts) {
                if start != previous {
                    *open = start.open(*open);
                }
            }
        }
        state.changes.pane(crate::pane::Pane::Sidebar);
        if previous_budgets != state.config.budgets {
            state.refresh_agent_budgets();
        }
        if previous_terminal_theme != state.config.terminal_theme
            || previous_experimental != settings::experimental_state_fingerprint(&state.config)
        {
            state.changes.everything();
            ui.ctx().request_repaint();
        }
        if previous_max_fps != state.config.effective_max_fps() {
            state.sync_max_fps(ui.ctx());
        }
        if previous_vsync != state.config.vsync {
            state.on_vsync_changed(ui.ctx());
        }
        state.sync_saved_preferences(ui.ctx());
        if previous_alert_mode != state.config.alert_mode() {
            crate::config::AppConfig::flush_saves();
        }
    }
    if action.clipboard_sync_changed {
        if state.config.clipboard_sync.enabled {
            state.clipboard_sync.paused = false;
        }
        state.sync_clipboard_subscription();
    }
    if action.clipboard_sync_toggle_pause {
        state.toggle_clipboard_sync_paused();
    }
    if action.clipboard_sync_push_now {
        state.request_local_clipboard_sync_read(ui.ctx());
    }
    if let Some((url, password)) = action.reconnect {
        state.connect_to(url, password);
        state.show_toast(Toast::working("Reconnecting"));
    }
    if let Some(host) = action.connect_host {
        let name = host.label.clone();
        state.connect_to_saved_host(&host);
        state.show_toast(Toast::working(format!("Switching to {name}")));
    }
    if let Some(pairing) = action.pairing {
        state.apply_pairing_action(ui.ctx(), pairing);
    }
    if let Some(devices) = action.remote_devices {
        state.apply_remote_device_action(ui.ctx(), devices);
    }
    if let Some(lan_action) = action.lan_action {
        match lan_action {
            settings::LanSettingsAction::RefreshDiscovery => {
                state.send_cmd(UiCommand::LanDiscoveryRefresh);
            }
            settings::LanSettingsAction::StartPairing {
                discovery_id,
                include_relay,
            } => {
                state.send_cmd(UiCommand::LanPairingStart {
                    discovery_id,
                    include_relay,
                });
            }
            settings::LanSettingsAction::SubmitPin {
                pairing_id,
                pin,
                include_relay,
            } => {
                state.send_cmd(UiCommand::LanPairingSubmitPin {
                    pairing_id,
                    pin,
                    include_relay,
                });
            }
            settings::LanSettingsAction::CancelPairing { pairing_id } => {
                state.send_cmd(UiCommand::LanPairingCancel { pairing_id });
            }
            settings::LanSettingsAction::AddRelayToRemote { host_id } => {
                if let Some(host) = state.config.hosts.iter().find(|h| h.id == host_id).cloned() {
                    state.send_cmd(UiCommand::AddRelayToRemote {
                        host_id: host.id,
                        target_url: host.ws_url,
                        password: host.password,
                        expected_server_id: host.server_id,
                    });
                }
            }
        }
    }
}

impl AppState {
    fn sync_saved_preferences(&mut self, ctx: &egui::Context) {
        self.config.retain_custom_interface_preset();
        self.restore_last_picks();
        self.sync_resource_qos(ctx);
        self.sync_compiled_plugin_uis();
        self.enforce_active_view_enabled();
        self.sync_theme(ctx);
        self.frame_stats.show_hud = self.config.show_fps_hud;
        self
            .dictation
            .set_mute_output_while_dictating(self.config.mute_output_while_dictating);
        self.dictation.tinyasr = self.config.tinyasr;
        self.dictation.set_input_device(self.config.dictation_input_device.clone());
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        self.sidebar_tree.mark_dirty();
        self.config.save();
    }

    pub(crate) fn apply_live_preferences(&mut self, ctx: &egui::Context, previous: &crate::config::AppConfig) {
        if previous.budgets != self.config.budgets {
            self.refresh_agent_budgets();
        }
        if previous.effective_max_fps() != self.config.effective_max_fps() {
            self.sync_max_fps(ctx);
        }
        if previous.vsync != self.config.vsync {
            self.on_vsync_changed(ctx);
        }
        self.sync_saved_preferences(ctx);
        if previous.alert_mode() != self.config.alert_mode() {
            crate::config::AppConfig::flush_saves();
        }
    }
}
