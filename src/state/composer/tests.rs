use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::AppConfig;
use crate::protocol::{
    AgentSnapshot, ProviderSnapshotEntry, ServerInfo, TimelineItem, WorkspaceSource,
};
use crate::state::test_support::{page, texts};
use crate::state::{
    ActiveView, AgentEntry, AgentTimeline, AppState, ConnectionState, NewWorkspaceDraft,
    WorkspacePlacement,
};
use crate::theme::ThemeKind;
use serde_json::json;

#[test]
fn a_refused_message_returns_to_the_composer() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
    let first_id = state.client_msg_seq;
    assert!(first_id > 1_700_000_000_000_000, "IDs must not start over with the app");
    for id in ["a1", "a2"] {
        let snap = crate::protocol::AgentSnapshot { id: id.into(), ..Default::default() };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    let mut answer = |state: &mut AppState, error: Option<&str>| {
        let id = std::iter::from_fn(|| sent.try_recv().ok())
            .find_map(|cmd| match cmd {
                UiCommand::SendMessage { client_message_id, .. } => Some(client_message_id),
                _ => None,
            })
            .expect("a message was sent");
        let error = error.map(ToOwned::to_owned);
        events.send(DaemonEvent::MessageAnswered { client_message_id: id, queued: false, error }).unwrap();
        state.drain_daemon_events(&egui::Context::default());
    };

    state.select_agent("a1".into());
    state.open_provider_subagent("a1".into(), "s1".into());
    state.composer_text = "one".into();
    state.send_composer_message();
    assert_eq!(state.viewing_provider_subagent, None, "the message is in view");
    state.composer_text = "two".into();
    answer(&mut state, Some("busy"));
    assert_eq!(state.composer_text, "one\n\ntwo");
    assert_eq!(texts(&state.timelines["a1"]), [""; 0], "a refused message is not in the conversation");
    assert_eq!(state.toast_text().as_deref(), Some("Message not sent: Busy"));

    state.send_composer_message();
    answer(&mut state, None);
    assert_eq!(state.composer_text, "");

    state.composer_text = "three".into();
    state.send_composer_message();
    state.select_agent("a2".into());
    answer(&mut state, Some("busy"));
    assert_eq!(state.composer_text, "");
    state.select_agent("a1".into());
    assert_eq!(state.composer_text, "three");
    assert!(state.unanswered.is_empty());
}

#[test]
fn staged_provider_switch_dispatches_and_recovers_pre_and_post_commit() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo {
        features: crate::protocol::ServerFeatures {
            provider_switching: true,
            agent_message_queue: true,
            ..Default::default()
        },
        ..Default::default()
    });
    state.providers.push(ProviderSnapshotEntry {
        provider: "codex".into(),
        default_mode_id: Some("auto".into()),
        ..Default::default()
    });
    let snap = crate::protocol::AgentSnapshot {
        id: "a1".into(),
        provider: "claude".into(),
        status: "idle".into(),
        ..Default::default()
    };
    state.agents.insert("a1".into(), AgentEntry::from_snapshot(snap, None));
    state.select_agent("a1".into());
    let ctx = egui::Context::default();

    // Staging current provider is a no-op; staging a different one saves target defaults.
    state.stage_provider_switch("a1", "claude".into());
    assert!(!state.staged_switches.contains_key("a1"));
    state.stage_provider_switch("a1", "codex".into());
    assert_eq!(state.staged_switches["a1"].mode_id.as_deref(), Some("auto"));

    // Sending emits SwitchProvider and clears the staged draft until answered.
    let next_switch = |sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>| {
        std::iter::from_fn(|| sent.try_recv().ok())
            .find_map(|cmd| match cmd {
                UiCommand::SwitchProvider(p) => Some(p),
                _ => None,
            })
            .expect("expected SwitchProvider")
    };
    state.composer_text = "continue".into();
    state.send_composer_message();
    assert!(!state.staged_switches.contains_key("a1"));
    let p1 = next_switch(&mut sent);
    assert_eq!(p1.provider, "codex");
    assert_eq!(p1.mode_id.as_deref(), Some("auto"));
    assert!(!p1.queue_if_running);
    let msg_id = p1.client_message_id;

    // Pre-commit rejection restores both draft text and staged switch.
    events
        .send(DaemonEvent::ProviderSwitchAnswered {
            client_message_id: msg_id,
            queued: false,
            committed: false,
            error: Some("offline".into()),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.composer_text, "continue");
    assert_eq!(state.staged_switches["a1"].provider, "codex");
    assert_eq!(state.agents["a1"].snapshot.status, "idle");
    assert!(state.running_agent_ids.is_empty());

    // Immediate imperative switch (local <-> cloud) sends no prompt and rolls back on failure.
    state.connection = ConnectionState::Connected(ServerInfo {
        features: crate::protocol::ServerFeatures {
            provider_switching: true,
            imperative_provider_switch: true,
            agent_message_queue: true,
            ..Default::default()
        },
        ..Default::default()
    });
    state.stage_provider_switch("a1", "claude-cloud".into());
    state
        .staged_switches
        .get_mut("a1")
        .unwrap()
        .provider_options
        .insert("account".into(), serde_json::json!("acct-2"));
    state.switch_provider_now("a1");
    assert!(!state.staged_switches.contains_key("a1"));
    let imm = next_switch(&mut sent);
    assert_eq!(imm.provider, "claude-cloud");
    assert_eq!(imm.provider_options.get("account"), Some(&serde_json::json!("acct-2")));
    assert!(imm.text.is_none());
    events
        .send(DaemonEvent::ProviderSwitchAnswered {
            client_message_id: imm.client_message_id,
            queued: false,
            committed: false,
            error: Some("no cloud account".into()),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.staged_switches["a1"].provider, "claude-cloud");
    assert_eq!(state.agents["a1"].snapshot.provider, "claude");
    state.stage_provider_switch("a1", "codex".into());

    // Post-commit rejection while running queues, updates agent, and does not re-stage.
    state.agents.get_mut("a1").unwrap().snapshot.status = "running".into();
    state.send_composer_message();
    let p2 = next_switch(&mut sent);
    assert!(p2.queue_if_running);
    let msg_id2 = p2.client_message_id;
    events
        .send(DaemonEvent::AgentUpsert(
            crate::protocol::AgentSnapshot {
                id: "a1".into(),
                provider: "codex".into(),
                status: "error".into(),
                ..Default::default()
            },
            None,
        ))
        .unwrap();
    events
        .send(DaemonEvent::ProviderSwitchAnswered {
            client_message_id: msg_id2,
            queued: false,
            committed: true,
            error: Some("rate limit".into()),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.agents["a1"].snapshot.provider, "codex");
    assert!(!state.staged_switches.contains_key("a1"));
    assert_eq!(state.composer_text, "continue");
    assert!(state.unanswered.is_empty());
}

#[test]
fn create_new_agent_forwards_thinking_and_valid_subscription_account() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(Default::default());
    state.subscriptions.providers.insert("claude".into(), "claude".into());
    state.subscriptions.accounts.push(crate::plugins::SubscriptionAccount {
        id: "work".into(),
        family: "claude".into(),
        label: "Work".into(),
        ..Default::default()
    });
    state.subscriptions.accounts.push(crate::plugins::SubscriptionAccount {
        id: "off".into(),
        family: "claude".into(),
        label: "Disabled".into(),
        disabled: true,
        ..Default::default()
    });
    state.new_workspace = NewWorkspaceDraft {
        provider: "claude".into(),
        cwd: "/repo".into(),
        thinking_option_id: Some("high".into()),
        subscription_account_id: Some("work".into()),
        prompt: "hello".into(),
        ..Default::default()
    };
    state.create_new_agent(&ctx);
    let first = match sent.try_recv().unwrap() {
        UiCommand::CreateWorkspace(ws) => ws.agent.expect("initial agent"),
        other => panic!("expected CreateWorkspace, got {other:?}"),
    };
    assert_eq!(first.thinking_option_id.as_deref(), Some("high"));
    assert_eq!(first.subscription_account_id.as_deref(), Some("work"));

    // Disabled account is filtered out, and existing workspace_id emits CreateAgent.
    let workspace = json!({ "id": "wks_existing", "name": "Old", "workspaceDirectory": "/repo" });
    let workspace = serde_json::from_value(workspace).expect("workspace");
    state.workspaces.insert("wks_existing".into(), workspace);
    state.creating = false;
    state.new_workspace.workspace_id = Some("wks_existing".into());
    state.new_workspace.subscription_account_id = Some("off".into());
    state.create_new_agent(&ctx);
    let second = match sent.try_recv().unwrap() {
        UiCommand::CreateAgent(p) => p,
        other => panic!("expected CreateAgent, got {other:?}"),
    };
    assert_eq!(second.subscription_account_id, None);
    assert_eq!(second.workspace_id.as_deref(), Some("wks_existing"));
}

#[test]
fn a_codex_draft_sends_the_daybreak_switch_only_after_it_was_used() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://elsewhere.invalid/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    // Another computer, so its login files are not looked at.
    let info = ServerInfo { hostname: "elsewhere.invalid".into(), ..Default::default() };
    state.connection = ConnectionState::Connected(info);
    let plugin = json!({ "id": "paseo-daybreak", "name": "Daybreak", "path": "/p", "enabled": true, "status": "running" });
    state.plugins = vec![serde_json::from_value(plugin).unwrap()];
    let mut created = |state: &mut AppState, provider: &str, daybreak| {
        state.creating = false;
        state.new_workspace =
            NewWorkspaceDraft { provider: provider.into(), cwd: "/repo".into(), daybreak, prompt: "hi".into(), ..Default::default() };
        state.create_new_agent(&ctx);
        loop {
            if let UiCommand::CreateWorkspace(made) = sent.try_recv().expect("a workspace") {
                return made.agent.expect("an agent").daybreak;
            }
        }
    };
    assert_eq!(created(&mut state, "codex", None), None);
    assert_eq!(created(&mut state, "codex", Some(false)), Some(false));
    assert_eq!(created(&mut state, "claude", Some(false)), None);
    state.plugins.clear();
    assert_eq!(created(&mut state, "codex", Some(false)), None);
}

#[test]
fn a_workspace_keeps_its_message_until_the_agent_has_it() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(Default::default());
    state.active_view = ActiveView::NewWorkspace;
    state.new_workspace = NewWorkspaceDraft {
        provider: "claude".into(),
        cwd: "/repo".into(),
        placement: WorkspacePlacement::NoProject,
        prompt: "/shot this".into(),
        ..Default::default()
    };
    state.aliases.aliases.insert("shot".into(), "Describe {args}".into());
    let image = egui::ColorImage::new([1, 1], vec![egui::Color32::BLUE]);
    let pasted = crate::clipboard::pasted_image_from_color_image(1, &image).unwrap();
    let data = pasted.base64_png.clone();
    state.paste_images([pasted]);
    let mut answer = |state: &mut AppState, event| {
        state.create_new_agent(&ctx);
        assert!(state.creating);
        state.create_new_agent(&ctx);
        let asked = sent.try_recv().expect("a request");
        assert!(sent.try_recv().is_err(), "a second Enter asks once");
        events.send(event).unwrap();
        state.focus_composer = false;
        state.drain_daemon_events(&ctx);
        assert!(!state.creating);
        asked
    };

    let asked = answer(&mut state, DaemonEvent::CreateFailed("no space".into()));
    let UiCommand::CreateWorkspace(params) = asked else {
        panic!("expected CreateWorkspace, got {asked:?}");
    };
    // The old folder of a draft must not tie a workspace without a project to it.
    assert!(matches!(params.source, WorkspaceSource::ManagedDirectory));
    let request = crate::protocol::build_workspace_create("first", &params);
    let request: serde_json::Value = serde_json::from_str(&request).unwrap();
    let agent = &request["message"]["agent"];
    assert_eq!(agent["initialPrompt"], "Describe this");
    assert_eq!(agent["images"], json!([{ "data": data, "mimeType": "image/png" }]));
    assert_eq!(params.agent.expect("an agent").cwd, "");
    assert_eq!(state.new_workspace.prompt, "/shot this");
    assert_eq!(state.new_workspace_images[0].base64_png, data);
    assert!(state.focus_composer);

    let workspace = json!({ "id": "w", "name": "New", "workspaceDirectory": "/work/w" });
    let workspace = serde_json::from_value(workspace).expect("workspace");
    let error = Some("not signed in".into());
    answer(&mut state, DaemonEvent::WorkspaceCreated { workspace, agent: None, error });
    assert_eq!(state.starts_agent_in(), Some("w"));
    assert_eq!(state.new_workspace.prompt, "/shot this");
    assert_eq!(state.new_workspace_images.len(), 1);

    let snap = crate::protocol::AgentSnapshot { id: "a".into(), ..Default::default() };
    let asked = answer(&mut state, DaemonEvent::AgentCreated { agent: snap, error: None });
    assert!(matches!(asked, UiCommand::CreateAgent(params)
        if params.cwd == "/work/w" && params.images[0].0 == data));
    assert_eq!(state.selected_agent_id.as_deref(), Some("a"));
    assert_eq!(state.new_workspace.prompt, "");
    assert!(state.new_workspace_images.is_empty());
    assert!(state.pasted_images.is_empty());
}

#[test]
fn a_refused_first_message_moves_with_its_image_into_the_new_chat() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.select_agent("previous".into());
    state.composer_text = "previous draft".into();
    state.open_new_agent_in_workspace(None);
    state.new_workspace.prompt = "describe this".into();
    let image = egui::ColorImage::new([1, 1], vec![egui::Color32::BLUE]);
    state.paste_images([crate::clipboard::pasted_image_from_color_image(1, &image).unwrap()]);
    let agent = AgentSnapshot { id: "new".into(), ..Default::default() };
    let id = state.accept_new_agent(agent, Some("refused".into()));
    state.select_agent(id);
    assert_eq!(state.composer_text, "describe this");
    assert_eq!(state.pasted_images.len(), 1);
    assert!(state.new_workspace.prompt.is_empty());
    assert!(state.new_workspace_images.is_empty());
    state.select_agent("previous".into());
    assert_eq!(state.composer_text, "previous draft");
    assert!(state.pasted_images.is_empty());
}

/// The daemon names a message itself when the client sends no id.
#[test]
fn the_first_message_of_a_new_agent_is_shown_once() {
    let mut wrong = Vec::new();
    for in_workspace in [true, false] {
        for history_first in [true, false] {
            let ctx = egui::Context::default();
            let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            let mut state = AppState::new(
                String::new(),
                None,
                ThemeKind::HexuDark,
                fastframe_text::detect(),
                Some(DaemonClientHandle { cmd_tx, event_rx }),
                AppConfig::default(),
            );
            state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
            state.active_view = ActiveView::NewWorkspace;
            state.new_workspace.cwd = "/work/demo".into();
            let workspace = crate::protocol::WorkspaceDescriptor {
                id: "w".into(),
                workspace_directory: Some("/work/demo".into()),
                ..Default::default()
            };
            state.workspaces.insert("w".into(), workspace);
            state.new_workspace.workspace_id = in_workspace.then(|| "w".to_owned());
            state.new_workspace.prompt = "zen mode button is gone".into();
            state.create_new_agent(&ctx);
            let params = std::iter::from_fn(|| sent.try_recv().ok())
                .find_map(|command| match command {
                    UiCommand::CreateAgent(params) => Some(params),
                    UiCommand::CreateWorkspace(params) => params.agent,
                    _ => None,
                })
                .expect("a request for the agent");
            let id = params.client_message_id.unwrap_or_else(|| "picked by the daemon".into());

            let mut history = page(1, 1, false);
            history.entries[0].item = TimelineItem::UserMessage {
                text: "zen mode button is gone".into(),
                message_id: Some("of the provider".into()),
                client_message_id: Some(id),
                images: Vec::new(),
            };
            let snapshot = || AgentSnapshot { id: "new".into(), cwd: "/work/demo".into(), ..Default::default() };
            let created = DaemonEvent::AgentCreated { agent: snapshot(), error: None };
            let loaded = DaemonEvent::TimelineLoaded { prepared: None, agent_id: "new".into(), page: history };
            let order = if history_first { [loaded, created] } else { [created, loaded] };
            events.send(DaemonEvent::AgentUpsert(snapshot(), None)).unwrap();
            if history_first {
                state.timelines.insert("new".into(), AgentTimeline::new("new"));
            }
            for event in order {
                events.send(event).unwrap();
                state.drain_daemon_events(&ctx);
            }
            let shown = texts(&state.timelines["new"]);
            if shown != ["zen mode button is gone"] {
                wrong.push((in_workspace, history_first, shown));
            }
        }
    }
    assert!(wrong.is_empty(), "(in a workspace, history first, rows): {wrong:?}");
}

#[test]
fn draft_chat_caches_controls_reconciles_on_model_switch_and_sends_options_across_harnesses() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "http://127.0.0.1:6767".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let mut info = ServerInfo::default();
    info.features.provider_option_controls = true;
    state.connection = ConnectionState::Connected(info);
    state.active_view = ActiveView::NewWorkspace;
    state.workspaces.insert(
        "ws-1".into(),
        crate::protocol::WorkspaceDescriptor {
            id: "ws-1".into(),
            workspace_directory: Some("/repo".into()),
            ..Default::default()
        },
    );
    state.new_workspace.provider = "codex".into();
    state.new_workspace.cwd = "/repo".into();
    state.new_workspace.workspace_id = Some("ws-1".into());
    state.new_workspace.model = Some("gpt-6.2-sol".into());
    state.new_workspace.prompt = "Ship it fast".into();

    // First call requests provider.controls.list from daemon.
    let sol_key = state.new_workspace_controls_key();
    assert!(state.ensure_provider_controls_loaded(sol_key.clone(), &serde_json::Map::new()).is_none());
    assert!(matches!(
        cmd_rx.try_recv().unwrap(),
        UiCommand::ListProviderControls { ref key, legacy: false, .. } if key == &sol_key
    ));

    let sol_controls: Vec<crate::protocol::AgentOptionControl> = serde_json::from_value(json!([{
        "type": "select",
        "key": "service_tier",
        "label": "Speed",
        "defaultValue": "default",
        "choices": [
            { "value": "default", "label": "Standard" },
            { "value": "fast", "label": "Fast" },
            { "value": "ultrafast", "label": "Ultrafast" }
        ]
    }]))
    .unwrap();
    event_tx
        .send(DaemonEvent::ProviderControlsLoaded {
            key: sol_key.clone(),
            controls: sol_controls.clone(),
            options: json!({ "service_tier": "default" }).as_object().unwrap().clone(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    // Second lookup hits the cache without issuing another RPC.
    let cached = state
        .ensure_provider_controls_loaded(sol_key.clone(), &serde_json::Map::new())
        .expect("cached controls");
    assert_eq!(cached.controls, sol_controls);
    assert_eq!(state.provider_controls_hits, 1);
    assert!(cmd_rx.try_recv().is_err());

    // Select Ultrafast on draft chat and submit: CreateAgent carries service_tier in providerOptions.
    state
        .new_workspace
        .provider_options
        .insert("service_tier".into(), json!("ultrafast"));
    state.create_new_agent(&ctx);
    match cmd_rx.try_recv().unwrap() {
        UiCommand::CreateAgent(params) => {
            assert_eq!(params.provider, "codex");
            assert_eq!(params.model.as_deref(), Some("gpt-6.2-sol"));
            assert_eq!(params.provider_options.get("service_tier"), Some(&json!("ultrafast")));
        }
        other => panic!("expected CreateAgent, got {other:?}"),
    }

    // Switching draft model to gpt-6.3-astra (no Ultrafast) resets service_tier cleanly.
    state.creating = false;
    state.new_workspace.model = Some("gpt-6.3-astra".into());
    let astra_key = state.new_workspace_controls_key();
    let astra_controls: Vec<crate::protocol::AgentOptionControl> = serde_json::from_value(json!([{
        "type": "select",
        "key": "service_tier",
        "label": "Speed",
        "defaultValue": "default",
        "choices": [
            { "value": "default", "label": "Standard" },
            { "value": "fast", "label": "Fast" }
        ]
    }]))
    .unwrap();
    event_tx
        .send(DaemonEvent::ProviderControlsLoaded {
            key: astra_key,
            controls: astra_controls,
            options: json!({ "service_tier": "default" }).as_object().unwrap().clone(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(
        state.new_workspace.provider_options.get("service_tier").is_none(),
        "unavailable Ultrafast tier must reset on model switch"
    );

    // Claude draft chat with fast_mode toggle sends fast_mode in providerOptions and resets on model without Fast.
    state.new_workspace.provider = "claude".into();
    state.new_workspace.model = Some("claude-opus-5-5".into());
    state.new_workspace.provider_options.clear();
    state
        .new_workspace
        .provider_options
        .insert("fast_mode".into(), json!(true));
    state.create_new_agent(&ctx);
    match cmd_rx.try_recv().unwrap() {
        UiCommand::CreateAgent(params) => {
            assert_eq!(params.provider, "claude");
            assert_eq!(params.provider_options.get("fast_mode"), Some(&json!(true)));
        }
        other => panic!("expected CreateAgent for claude, got {other:?}"),
    }

    // Switching Claude model to one without fast_mode control resets fast_mode.
    state.creating = false;
    state.new_workspace.model = Some("claude-haiku-5-5".into());
    let haiku_key = state.new_workspace_controls_key();
    event_tx
        .send(DaemonEvent::ProviderControlsLoaded {
            key: haiku_key,
            controls: Vec::new(),
            options: serde_json::Map::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(
        state.new_workspace.provider_options.get("fast_mode").is_none(),
        "fast_mode must reset on model without fast mode support"
    );

    // Legacy daemon without providerOptionControls uses legacy list_provider_features_request.
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.new_workspace.provider = "cursor".into();
    state.new_workspace.model = Some("grok-4.7-500k".into());
    let cursor_key = state.new_workspace_controls_key();
    assert!(state.ensure_provider_controls_loaded(cursor_key.clone(), &serde_json::Map::new()).is_none());
    assert!(matches!(
        cmd_rx.try_recv().unwrap(),
        UiCommand::ListProviderControls { ref key, legacy: true, .. } if key == &cursor_key
    ));
}

#[test]
fn timeline_keeps_stream_intact_when_a_sent_message_is_queued() {
    use crate::client::LiveItem;
    use crate::config::SendBehavior;
    use crate::state::test_support::{at, item, said};

    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.agents.insert("a".into(), AgentEntry::from_snapshot(AgentSnapshot {
        id: "a".into(),
        status: "running".into(),
        ..Default::default()
    }, None));
    let mut timeline = AgentTimeline::new("a");
    timeline.loaded = true;
    state.timelines.insert("a".into(), timeline);

    let ctx = egui::Context::default();
    let stream = |state: &mut AppState, live| {
        events.send(DaemonEvent::TimelineStreamItem { agent_id: "a".into(), live }).unwrap();
        state.drain_daemon_events(&ctx);
    };
    stream(&mut state, said(1, "zero-`node_"));
    state.dispatch_message_to_agent(
        "a".into(),
        "FIX THIS".into(),
        Vec::new(),
        crate::state::ComposerDraft::default(),
        SendBehavior::Queue,
    );
    let UiCommand::SendMessage { client_message_id, active_turn_behavior, .. } = sent.try_recv().unwrap()
    else {
        panic!("expected a queued send");
    };
    assert_eq!(active_turn_behavior, "queue");
    stream(&mut state, said(2, "modules` bundle"));
    assert_eq!(texts(&state.timelines["a"]), ["zero-`node_modules` bundle", "FIX THIS"]);

    events.send(DaemonEvent::MessageAnswered {
        client_message_id: client_message_id.clone(),
        queued: true,
        error: None,
    }).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(texts(&state.timelines["a"]), ["zero-`node_modules` bundle"]);

    stream(&mut state, LiveItem::new(
        item(json!({"type": "user_message", "text": "FIX THIS", "clientMessageId": client_message_id})),
        String::new(),
        Some(at(3)),
    ));
    assert_eq!(texts(&state.timelines["a"]), ["zero-`node_modules` bundle", "FIX THIS"]);
}
