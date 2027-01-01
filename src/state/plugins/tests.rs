use super::SUBSCRIPTIONS_INTERVAL;
use crate::ask::Ask;
use crate::client::{DaemonClientHandle, DaemonEvent, LiveItem, PluginNews, UiCommand};
use crate::config::AppConfig;
use crate::plugins::{PluginListItem, ScanAgent};
use crate::protocol::{AgentSnapshot, ProviderSubagentDescriptor, ServerInfo};
use crate::state::test_support::item;
use crate::state::timeline::plugin_marker;
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState, TimelineRowKind};
use crate::theme::ThemeKind;
use serde_json::json;
use std::sync::Arc;
use crate::time::{Duration, Instant};

#[test]
fn the_plugins_see_the_app_again_only_after_a_change() {
    let config = AppConfig {
        experimental_aot_plugins: true,
        ..AppConfig::default()
    };
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        config,
    );
    let ctx = egui::Context::default();
    state.feed_aot_plugins(&ctx, false);
    let first = state.aot_feed.input.clone();
    let quarter = state.aot_feed.built.and_then(|at| at.checked_sub(Duration::from_secs(1)));
    state.aot_feed.built = quarter;
    state.feed_aot_plugins(&ctx, false);
    assert!(Arc::ptr_eq(&first, &state.aot_feed.input));
    state.feed_aot_plugins(&ctx, true);
    assert!(!Arc::ptr_eq(&first, &state.aot_feed.input));
    // A second event shortly after waits, and the choice of an agent does not.
    let second = state.aot_feed.input.clone();
    state.feed_aot_plugins(&ctx, true);
    assert!(Arc::ptr_eq(&second, &state.aot_feed.input));
    state.selected_agent_id = Some("a".into());
    state.feed_aot_plugins(&ctx, false);
    assert!(!Arc::ptr_eq(&second, &state.aot_feed.input));

    state.composer_text = "chat".into();
    state.open_new_agent_in_workspace(Some("w".into()));
    state.new_workspace.prompt = "/shot".into();
    state.feed_aot_plugins(&ctx, false);
    let input: serde_json::Value = serde_json::from_str(&state.aot_feed.input).unwrap();
    assert!(input["agentId"].is_null());
    assert_eq!(input["workspaceId"], "w");
    assert_eq!(input["composerText"], "/shot");
    let effect = crate::plugin_aot::PluginEffect::SetComposerText { text: "expanded".into() };
    state.apply_aot_effects("p", vec![effect], &ctx);
    assert_eq!(state.new_workspace.prompt, "expanded");
    assert_eq!(state.composer_text, "chat");
}

fn daybreak_chat() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
    let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let (_, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::PaseoDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.plugins.push(PluginListItem {
        id: "paseo-daybreak".into(), enabled: true, status: "running".into(), ..Default::default()
    });
    let snapshot = AgentSnapshot { id: "a".into(), provider: "codex".into(), ..Default::default() };
    state.agents.insert("a".into(), AgentEntry::from_snapshot(snapshot, None));
    state.selected_agent_id = Some("a".into());
    (state, sent)
}

#[test]
fn daybreak_commands_require_session_eligibility_only_to_turn_on() {
    use crate::plugins::{DAYBREAK_ELIGIBLE_KEY, DAYBREAK_KEY};
    let (mut state, mut sent) = daybreak_chat();
    for command in ["/daybreak", "/daybreak on", "/daybreak\tON"] {
        state.composer_text = command.into();
        state.send_composer_message();
        assert_eq!(state.composer_text, command);
        assert!(state.toast_text().unwrap().contains("hardware-key"));
        assert!(sent.try_recv().is_err());
    }
    state.agents.get_mut("a").unwrap().snapshot.metadata.insert(DAYBREAK_KEY.into(), json!(true));
    for command in ["/daybreak", "/daybreak off"] {
        state.composer_text = command.into();
        state.send_composer_message();
        assert!(matches!(sent.try_recv(), Ok(UiCommand::Ask(Ask::Daybreak { value: false, .. }))));
    }

    let metadata = &mut state.agents.get_mut("a").unwrap().snapshot.metadata;
    metadata.insert(DAYBREAK_ELIGIBLE_KEY.into(), json!(true));
    metadata.insert(DAYBREAK_KEY.into(), json!(false));
    state.composer_text = "/daybreak on".into();
    state.send_composer_message();
    let UiCommand::Ask(ask @ Ask::Daybreak { value: true, .. }) = sent.try_recv().unwrap() else {
        panic!("missing Daybreak request");
    };
    let payload: serde_json::Value = serde_json::from_str(&ask.message("r")).unwrap();
    assert_eq!(payload["message"], json!({
        "type": "plugin.rpc.invoke.request", "requestId": "r", "pluginId": "paseo-daybreak",
        "method": "daybreak.toggle", "input": { "agentId": "a", "value": true },
    }));
    assert!(state.composer_text.is_empty());
    state.composer_text = "new text".into();
    state.take_answer(ask, Err("Session changed".into()));
    assert_eq!(state.composer_text, "/daybreak on\n\nnew text");
    assert_eq!(state.toast_text().unwrap(), "Daybreak not changed: Session changed");
}

#[test]
fn daybreak_rechecks_the_target_chat_for_native_and_compiled_controls() {
    use crate::plugins::{DAYBREAK_ELIGIBLE_KEY, DAYBREAK_UNSUPPORTED_KEY};
    let (mut state, mut sent) = daybreak_chat();
    let ctx = egui::Context::default();
    let agent = &mut state.agents.get_mut("a").unwrap().snapshot;
    agent.metadata.insert(DAYBREAK_ELIGIBLE_KEY.into(), json!(true));
    agent.model = Some("codex/other".into());
    agent.metadata.insert(DAYBREAK_UNSUPPORTED_KEY.into(), json!(["other"]));
    state.set_daybreak("a", Some(true), false);
    assert!(state.toast_text().unwrap().contains("model"));
    assert!(sent.try_recv().is_err());

    state.agents.get_mut("a").unwrap().snapshot.metadata.clear();
    state.set_daybreak("a", Some(true), false);
    let toggle = |value, call| crate::plugin_aot::PluginEffect::Rpc {
        method: "daybreak.toggle".into(), input: json!({ "agentId": "a", "value": value }), call,
    };
    state.apply_aot_effects("paseo-daybreak", vec![toggle(true, None), toggle(true, Some(4))], &ctx);
    assert!(sent.try_recv().is_err());
    let reply = &state.aot_answers["paseo-daybreak"][0];
    assert_eq!(reply["call"], 4);
    assert!(reply["error"].as_str().unwrap().contains("hardware-key"));
    state.apply_aot_effects("paseo-daybreak", vec![toggle(false, Some(5))], &ctx);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginCall { call: 5, .. })));
}

#[test]
fn eligible_daybreak_gates_on_plugin_provider_hw_key_and_model() {
    use crate::plugins::{
        DAYBREAK_ELIGIBLE_KEY, DAYBREAK_ERROR_KEY, DAYBREAK_KEY, DAYBREAK_PENDING_KEY,
        DAYBREAK_UNSUPPORTED_KEY,
    };
    let (mut state, _sent) = daybreak_chat();

    // Missing hardware-key confirmation hides eligible Daybreak, while chat_daybreak still
    // exposes the blocked reason when paseo-daybreak is active.
    {
        let meta = &mut state.agents.get_mut("a").unwrap().snapshot.metadata;
        meta.insert(DAYBREAK_KEY.into(), json!(true));
        meta.insert(DAYBREAK_PENDING_KEY.into(), json!(true));
        meta.insert(DAYBREAK_ERROR_KEY.into(), json!("Sign in again"));
    }
    assert!(state.eligible_daybreak("a").is_none());
    let blocked = state.chat_daybreak("a").expect("active plugin exposes unavailable reason");
    assert!(!blocked.eligible());
    assert!(blocked.blocked.unwrap().contains("hardware-key"));

    // Confirmed hardware-key login makes Daybreak eligible.
    state
        .agents
        .get_mut("a")
        .unwrap()
        .snapshot
        .metadata
        .insert(DAYBREAK_ELIGIBLE_KEY.into(), json!(true));
    let db = state.eligible_daybreak("a").expect("confirmed HW-key session");
    assert!(db.eligible() && db.enabled());

    // Unsupported model hides eligible Daybreak, while chat_daybreak exposes model reason.
    {
        let snap = &mut state.agents.get_mut("a").unwrap().snapshot;
        snap.model = Some("codex/gpt-unsupported".into());
        snap.metadata.insert(DAYBREAK_UNSUPPORTED_KEY.into(), json!(["gpt-unsupported"]));
    }
    assert!(state.eligible_daybreak("a").is_none());
    let model_blocked = state.chat_daybreak("a").expect("unsupported model exposes reason");
    assert!(!model_blocked.eligible());
    assert!(model_blocked.blocked.unwrap().contains("model"));
    state.agents.get_mut("a").unwrap().snapshot.model = Some("codex/gpt-supported".into());
    assert!(state.eligible_daybreak("a").is_some());

    // Non-Codex provider hides Daybreak completely.
    state.agents.get_mut("a").unwrap().snapshot.provider = "claude".into();
    assert!(state.chat_daybreak("a").is_none());
    assert!(state.eligible_daybreak("a").is_none());
    state.agents.get_mut("a").unwrap().snapshot.provider = "codex".into();
    assert!(state.eligible_daybreak("a").is_some());

    // Disabling built-in Daybreak UI hides it completely.
    state.config.builtin_plugin_uis.daybreak = false;
    assert!(state.chat_daybreak("a").is_none());
    assert!(state.eligible_daybreak("a").is_none());
    state.config.builtin_plugin_uis.daybreak = true;

    // Disabling or removing paseo-daybreak plugin hides it completely.
    state.plugins[0].enabled = false;
    assert!(state.chat_daybreak("a").is_none());
    assert!(state.eligible_daybreak("a").is_none());
    state.plugins[0].enabled = true;
    state.plugins[0].status = "failed".into();
    assert!(state.chat_daybreak("a").is_none());
    assert!(state.eligible_daybreak("a").is_none());
    state.plugins.clear();
    assert!(state.chat_daybreak("a").is_none());
    assert!(state.eligible_daybreak("a").is_none());
}

#[test]
fn the_compiled_page_of_computer_use_gets_its_own_answers() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(), None, ThemeKind::PaseoDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(Default::default());
    let ctx = egui::Context::default();
    let ask = |state: &mut AppState, plugin: &str, method: &str, call: u64| {
        let effect = crate::plugin_aot::PluginEffect::Rpc { method: method.into(), input: json!({}), call: Some(call) };
        state.apply_aot_effects(plugin, vec![effect], &ctx);
    };
    let answered = |plugin: &str, method: &str, call: u64, output: Result<serde_json::Value, String>| {
        events.send(DaemonEvent::PluginCallAnswered {
            plugin_id: plugin.into(), method: method.into(), call, output,
        }).unwrap();
    };
    let cua = crate::cua::PLUGIN;
    // The page of the app has a request out, and the compiled page has three.
    let _ = state.cua.control("refresh_diagnostics");
    ask(&mut state, cua, "get_status", 1_000);
    ask(&mut state, cua, "get_status", 1_001);
    ask(&mut state, cua, "capture_preview", 1_002);
    // Another plugin that uses the same number keeps its own.
    ask(&mut state, "p", "x.get", 1_000);
    answered(cua, "get_status", 1_000, Ok(json!({ "hints": [] })));
    answered(cua, "get_status", 1_001, Err("The plugin is not running".into()));
    answered(cua, "capture_preview", 1_002, Ok(json!({ "ok": true })));
    answered("p", "x.get", 1_000, Ok(json!(1)));
    state.drain_daemon_events(&ctx);
    let mut answers = std::mem::take(&mut state.aot_answers);
    assert_eq!(answers.remove(cua), Some(vec![
        json!({ "call": 1_000, "output": { "hints": [] } }),
        json!({ "call": 1_001, "error": "The plugin is not running" }),
        json!({ "call": 1_002, "output": { "ok": true } }),
    ]));
    assert_eq!(answers.remove("p"), Some(vec![json!({ "call": 1_000, "output": 1 })]));
    // They change nothing on the page of the app, which still waits for its own.
    assert!(state.cua.action_error.is_none());
    assert_eq!(state.cua.pending_call, Some(1));
    answered(cua, "control", 1, Err("No driver".into()));
    state.drain_daemon_events(&ctx);
    assert_eq!((state.cua.pending_call, state.cua.action_error.as_deref()), (None, Some("No driver")));
}

#[test]
fn a_request_of_a_plugin_is_always_answered() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    let ask = |state: &mut AppState, call: u64| {
        let effect = crate::plugin_aot::PluginEffect::Rpc {
            method: "x.get".into(),
            input: json!({}),
            call: Some(call),
        };
        state.apply_aot_effects("p", vec![effect], &ctx);
    };
    let answers = |state: &mut AppState| std::mem::take(&mut state.aot_answers).remove("p");
    // Without a daemon at once.
    ask(&mut state, 1);
    assert!(sent.try_recv().is_err());
    assert_eq!(answers(&mut state), Some(vec![json!({ "call": 1, "error": "Paseo is not connected" })]));
    let info = serde_json::from_value(json!({ "status": "server_info", "serverId": "s", "hostname": "h" }));
    state.connection = ConnectionState::Connected(info.expect("info"));
    ask(&mut state, 2);
    ask(&mut state, 3);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginCall { call: 2, .. })));
    assert_eq!(answers(&mut state), None);
    let answered = |call: u64, output: Result<serde_json::Value, String>| DaemonEvent::PluginCallAnswered {
        plugin_id: "p".into(),
        method: "x.get".into(),
        call,
        output,
    };
    events.send(answered(2, Ok(json!({ "n": 1 })))).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(answers(&mut state), Some(vec![json!({ "call": 2, "output": { "n": 1 } })]));
    // What is out when the connection drops fails.
    events.send(DaemonEvent::Disconnected { reason: "gone".into() }).unwrap();
    events.send(answered(3, Ok(json!(null)))).unwrap();
    state.drain_daemon_events(&ctx);
    let failed = answers(&mut state).expect("an answer");
    assert_eq!(failed.len(), 1);
    assert_eq!(failed[0]["call"], 3);
    assert!(failed[0]["error"].is_string());
}

#[test]
fn a_plugin_hears_what_it_listens_to_on_each_connection() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let config = AppConfig { experimental_aot_plugins: true, ..AppConfig::default() };
    let client = Some(DaemonClientHandle { cmd_tx, event_rx });
    let url = "ws://127.0.0.1:6767/ws".to_owned();
    let mut state = AppState::new(url, None, ThemeKind::PaseoDark, fastframe_text::detect(), client, config);
    let ctx = egui::Context::default();
    let mut subs = |state: &mut AppState| {
        state.sync_aot_subscriptions();
        let mut asked = Vec::new();
        while let Ok(command) = sent.try_recv() {
            match command {
                UiCommand::PluginRpcSubscribe { plugin_id, method, sub, .. } => {
                    asked.push(format!("{plugin_id} {method} {sub}"));
                }
                UiCommand::PluginRpcRelease { plugin_id, sub } => asked.push(format!("end {plugin_id} {sub}")),
                _ => {}
            }
        }
        asked
    };
    let connected = || {
        let info = json!({ "status": "server_info", "serverId": "s", "hostname": "h",
            "features": { "pluginSubscriptions": true } });
        DaemonEvent::Connected(serde_json::from_value(info).expect("info"))
    };
    let news = |sub: u64, news: PluginNews| DaemonEvent::PluginSubscription { plugin_id: "p".into(), sub, news };
    let listening = |ids: &[u64]| {
        json!({ "subscriptions": ids.iter().map(|id| json!({ "id": id, "name": "x.watch", "input": {} })).collect::<Vec<_>>() })
    };
    state.aot_plugins.show_output("p", listening(&[1, 2]));
    assert!(subs(&mut state).is_empty(), "nothing is connected");
    events.send(connected()).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(subs(&mut state), ["p x.watch 1", "p x.watch 2"]);
    assert!(subs(&mut state).is_empty());

    events.send(news(1, PluginNews::Event(json!(7)))).unwrap();
    events.send(news(9, PluginNews::Event(json!(8)))).unwrap();
    state.drain_daemon_events(&ctx);
    let heard = std::mem::take(&mut state.aot_answers).remove("p");
    assert_eq!(heard, Some(vec![json!({ "sub": 1, "kind": "event", "event": 7 })]));

    // One that broke off starts again with the plugin.
    events.send(news(1, PluginNews::Lost)).unwrap();
    state.drain_daemon_events(&ctx);
    assert!(subs(&mut state).is_empty());
    events.send(DaemonEvent::PluginsListed(Vec::new())).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(subs(&mut state), ["p x.watch 1"]);

    state.aot_plugins.show_output("p", listening(&[2]));
    assert_eq!(subs(&mut state), ["end p 1"]);

    // Plugins number their subscriptions themselves.
    state.aot_plugins.show_output("q", listening(&[2]));
    assert_eq!(subs(&mut state), ["q x.watch 2"]);
    state.aot_plugins.show_output("q", listening(&[]));
    assert_eq!(subs(&mut state), ["end q 2"]);
    events.send(DaemonEvent::Disconnected { reason: "gone".into() }).unwrap();
    events.send(connected()).unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(subs(&mut state), ["p x.watch 2"]);
}

#[test]
fn a_plugin_sends_a_message_to_an_agent() {
    use crate::plugin_aot::PluginEffect;
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let client = Some(DaemonClientHandle { cmd_tx, event_rx });
    let url = "ws://127.0.0.1:6767/ws".to_owned();
    let text = fastframe_text::detect();
    let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, client, AppConfig::default());
    let info = serde_json::from_value(json!({ "status": "server_info", "serverId": "s", "hostname": "h" }));
    state.connection = ConnectionState::Connected(info.expect("info"));
    let agent = AgentSnapshot { id: "a".into(), provider: "claude".into(), ..Default::default() };
    state.agents.insert("a".into(), AgentEntry::from_snapshot(agent, None));
    let send = |agent_id: &str, call| PluginEffect::SendMessage { agent_id: agent_id.into(), text: "Hi".into(), call };
    state.apply_aot_effects("p", vec![send("a", 1), send("gone", 2)], &egui::Context::default());
    let messages: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
        .filter(|command| matches!(command, UiCommand::SendMessage { agent_id, text, .. } if agent_id == "a" && text == "Hi"))
        .collect();
    assert_eq!(messages.len(), 1);
    assert_eq!(state.aot_answers["p"], [
        json!({ "call": 1, "output": null }),
        json!({ "call": 2, "error": "The agent is not open" }),
    ]);
}

#[test]
fn a_plugin_opens_only_web_pages_in_the_built_in_browser() {
    let ctx = egui::Context::default();
    let url = "ws://127.0.0.1:6767/ws".to_owned();
    let text = fastframe_text::detect();
    let mut state = AppState::new(url, None, ThemeKind::PaseoDark, text, None, AppConfig::default());
    let open = |url: &str| {
        let effect = json!({ "kind": "openBrowser", "url": url });
        vec![serde_json::from_value(effect).expect("effect")]
    };
    let link = "http://127.0.0.1:7777/login#secret";
    state.apply_aot_effects("sortie", open(link), &ctx);
    assert_eq!(crate::browser::take_pending_open_in_paseo_browser(&ctx).as_deref(), Some(link));
    assert!(state.toast.is_none());
    for invalid in ["http://127.0.0.1:7777@evil.test/login#secret", "http://127.0.0.1:65536/login#secret",
                    "https://example.org/login#secret", "http://127.0.0.1:7777/login#"] {
        state.apply_aot_effects("sortie", open(invalid), &ctx);
        assert_eq!(crate::browser::take_pending_open_in_paseo_browser(&ctx), None);
    }
    state.apply_aot_effects("sortie", open("file:///etc/passwd#secret"), &ctx);
    assert_eq!(crate::browser::take_pending_open_in_paseo_browser(&ctx), None);
    assert!(state.toast_text().is_some_and(|toast| !toast.contains("secret")));
}

#[test]
fn a_plugin_describes_itself_in_one_sentence() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.plugins = serde_json::from_value(json!([
        { "id": "a", "name": "Alpha", "description": "Does it. " },
        { "id": "b", "name": "Beta" },
    ]))
    .expect("plugins");
    assert_eq!(state.plugin_description("a"), "Does it.");
    assert_eq!(state.plugin_description("b"), "From the plugin Beta.");
}

#[test]
fn a_compiled_page_waits_for_the_daemon_and_leaves_without_its_plugin() {
    let config = AppConfig {
        experimental_aot_plugins: true,
        ..AppConfig::default()
    };
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        config,
    );
    state.open_aot_screen("paseo-alias".into(), "aliases".into());
    state.enforce_active_view_enabled();
    assert_eq!(state.active_view, ActiveView::AotPlugin);

    state.plugins.push(crate::plugins::PluginListItem {
        id: "paseo-alias".into(),
        ..Default::default()
    });
    state.enforce_active_view_enabled();
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn a_compiled_plugin_is_listed_once_its_built_in_screen_is_off() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig {
            experimental_aot_plugins: true,
            ..AppConfig::default()
        },
    );
    assert!(!state.lists_compiled("paseo-alias"));
    assert!(state.lists_compiled("something-else"));
    state.config.builtin_plugin_uis.aliases = false;
    assert!(state.lists_compiled("paseo-alias"));
    state.plugins.push(crate::plugins::PluginListItem {
        id: "paseo-alias".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    assert!(state.use_draft_aliases());
    state.config.experimental_aot_plugins = false;
    assert!(!state.lists_compiled("paseo-alias"));
    assert!(!state.use_draft_aliases());
}

#[test]
fn yolo_plugin_ui_mode_switches_away_from_standalone_auto_approval() {
    use crate::config::PluginUiMode;

    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig {
            experimental_aot_plugins: true,
            ..AppConfig::default()
        },
    );
    state.open_view(ActiveView::Yolo);
    assert_eq!(state.active_view, ActiveView::Yolo);
    assert!(!state.lists_compiled("paseo-yolo"));
    state.enable_yolo_mode();
    assert!(state.yolo_mode);

    state.config.set_plugin_ui_mode("paseo-yolo", PluginUiMode::Plugin);
    state.enforce_active_view_enabled();
    assert_eq!(state.active_view, ActiveView::Conversation);
    assert!(state.lists_compiled("paseo-yolo"));
    assert!(!state.yolo_mode);
    state.request_toggle_yolo_mode();
    assert!(!state.yolo_confirm_open);
    state.enter_vibe_mode(&egui::Context::default());
    assert!(!state.yolo_mode);

    state.config.set_plugin_ui_mode("paseo-yolo", PluginUiMode::Off);
    assert!(!state.lists_compiled("paseo-yolo"));
    state.config.set_plugin_ui_mode("paseo-yolo", PluginUiMode::BuiltIn);
    assert!(!state.lists_compiled("paseo-yolo"));
    state.open_view(ActiveView::Yolo);
    assert_eq!(state.active_view, ActiveView::Yolo);
    assert!(!state.yolo_mode);
}

#[test]
fn cleanup_routes_sessions_to_their_scanner() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    for (id, provider, archived_at, runtime_session, persisted_session) in [
        ("live", "claude", None, Some("current"), Some("old")),
        ("stored", "claude", None, None, Some("persisted")),
        ("archived", "claude", Some("2026-12-28"), None, Some("archived")),
        ("codex", "codex", None, None, Some("other")),
        ("opencode", "opencode", None, None, None),
        ("closed", "codex", Some("2026-12-28"), None, Some("closed")),
        ("new", "claude", None, None, None),
    ] {
        let snapshot = serde_json::from_value(json!({
            "id": id,
            "provider": provider,
            "archivedAt": archived_at,
            "runtimeInfo": { "sessionId": runtime_session },
            "persistence": { "sessionId": persisted_session },
        }))
        .unwrap();
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
    }

    state.trigger_cleanup_scan();

    let commands: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
    let mut requested: Vec<_> = commands
        .iter()
        .filter_map(|cmd| match cmd {
            UiCommand::ListProviderSubagents { parent_agent_id } => Some(parent_agent_id.as_str()),
            _ => None,
        })
        .collect();
    requested.sort_unstable();
    assert_eq!(requested, ["codex", "opencode"]);

    let input = commands
        .into_iter()
        .find_map(|cmd| match cmd {
            UiCommand::PluginRpc { plugin_id, method, input }
                if plugin_id == "cleanup" && method == "stuck.list" =>
            {
                Some(input)
            }
            _ => None,
        })
        .expect("cleanup scan request");
    let mut agents: Vec<ScanAgent> = serde_json::from_value(input["agents"].clone()).unwrap();
    agents.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
    let sessions: Vec<_> = agents
        .iter()
        .map(|agent| (agent.agent_id.as_str(), agent.session_id.as_str()))
        .collect();
    assert_eq!(sessions, [("live", "current"), ("stored", "persisted")]);

    let stale = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() - 3601)
        .unwrap()
        .to_string();
    let recent = jiff::Timestamp::now().to_string();
    let subagents = [
        ("stale", "running", &stale),
        ("finished", "completed", &stale),
        ("recent", "running", &recent),
    ]
    .into_iter()
    .map(|(id, status, updated_at)| ProviderSubagentDescriptor {
        id: id.into(),
        status: status.into(),
        updated_at: updated_at.clone(),
        ..ProviderSubagentDescriptor::default()
    })
    .collect();
    events
        .send(DaemonEvent::ProviderSubagentsListed {
            parent_agent_id: "codex".into(),
            subagents,
            error: None,
        })
        .unwrap();
    events
        .send(DaemonEvent::ProviderSubagentsListed {
            parent_agent_id: "opencode".into(),
            subagents: vec![],
            error: Some("status unavailable".into()),
        })
        .unwrap();
    state.drain_daemon_events(&egui::Context::default());

    assert!(state.cleanup.provider_pending.is_empty());
    assert_eq!(state.cleanup.provider_failed, 1);
    let candidates = state.cleanup_provider_candidates();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].agent_id, "codex");
    assert_eq!(candidates[0].subagents.len(), 1);
    assert_eq!(candidates[0].subagents[0].task_id, "stale");
}

#[test]
fn disabling_plugin_ui_components_uses_builtin_when_available_and_keeps_daemon_plugin() {
    use crate::config::PluginUiMode;

    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig {
            experimental_aot_plugins: true,
            ..AppConfig::default()
        },
    );

    for id in [
        "paseo-subscriptions",
        "paseo-alias",
        "paseo-cleanup",
        "paseo-yolo",
        "better-paseo",
        "paseo-daybreak",
        "nested-workspaces",
    ] {
        assert_eq!(state.config.plugin_ui_mode(id), PluginUiMode::BuiltIn);
        assert!(!state.lists_compiled(id), "{id} should use built-in UI");
    }

    // Switching a built-in-capable plugin to Plugin UI enables compiled UI and disables built-in.
    state.config.set_plugin_ui_mode("paseo-daybreak", PluginUiMode::Plugin);
    assert_eq!(state.config.plugin_ui_mode("paseo-daybreak"), PluginUiMode::Plugin);
    assert!(!state.use_builtin_daybreak());
    assert!(state.lists_compiled("paseo-daybreak"));

    state.config.set_plugin_ui_mode("paseo-daybreak", PluginUiMode::BuiltIn);
    assert_eq!(state.config.plugin_ui_mode("paseo-daybreak"), PluginUiMode::BuiltIn);
    assert!(state.use_builtin_daybreak());
    assert!(!state.lists_compiled("paseo-daybreak"));

    // Setting a built-in-capable plugin to Off disables both built-in and compiled UI.
    state.config.set_plugin_ui_mode("paseo-alias", PluginUiMode::Off);
    assert_eq!(state.config.plugin_ui_mode("paseo-alias"), PluginUiMode::Off);
    assert!(!state.use_builtin_aliases());
    assert!(!state.lists_compiled("paseo-alias"));

    // A plugin without a built-in UI has none once its own is off.
    assert!(state.lists_compiled("windows-2000-theme"));
    state.open_aot_screen("windows-2000-theme".into(), "settings".into());
    state.config.set_plugin_ui_mode("windows-2000-theme", PluginUiMode::Off);
    assert_eq!(state.config.plugin_ui_mode("windows-2000-theme"), PluginUiMode::Off);
    assert!(!state.lists_compiled("windows-2000-theme"));
    state.enforce_active_view_enabled();
    assert_eq!(state.active_view, ActiveView::Conversation);

    // Persists cleanly through config JSON round-trip.
    let json = serde_json::to_string(&state.config).expect("serialize config");
    let parsed: AppConfig = serde_json::from_str(&json).expect("deserialize config");
    assert!(parsed.disabled_plugin_uis.contains("windows-2000-theme"));
    assert!(parsed.disabled_plugin_uis.contains("alias"));
    assert!(parsed.is_plugin_ui_disabled("paseo-alias"));
    assert!(!parsed.is_plugin_ui_disabled("daybreak"));
    assert!(!parsed.is_plugin_ui_disabled("paseo-daybreak"));
}

#[test]
fn legacy_paseo_prefixed_daemon_plugins_and_config_remain_compatible() {
    use crate::config::PluginUiMode;
    use crate::plugins::PluginListItem;

    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::Light,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for legacy in [
        "paseo-alias",
        "paseo-cleanup",
        "paseo-daybreak",
        "paseo-manager",
        "paseo-subscriptions",
        "paseo-visual-ask",
        "paseo-yolo",
    ] {
        state.plugins.push(PluginListItem {
            id: legacy.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
    }
    for (canonical, legacy) in [
        ("alias", "paseo-alias"),
        ("cleanup", "paseo-cleanup"),
        ("daybreak", "paseo-daybreak"),
        ("manager", "paseo-manager"),
        ("subscriptions", "paseo-subscriptions"),
        ("visual-ask", "paseo-visual-ask"),
        ("yolo", "paseo-yolo"),
    ] {
        assert!(state.has_plugin(canonical), "expected legacy {legacy} to satisfy {canonical}");
        assert!(state.has_plugin(legacy));
        assert_eq!(state.resolve_plugin_id(canonical), legacy);
    }

    // Once a daemon serves canonical IDs, canonical takes precedence.
    state.plugins.push(PluginListItem {
        id: "subscriptions".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    assert_eq!(state.resolve_plugin_id("subscriptions"), "subscriptions");

    // Legacy config.json containing `paseo-alias` in disabled_plugin_uis still disables `alias`.
    let mut cfg = AppConfig::default();
    cfg.builtin_plugin_uis.aliases = false;
    cfg.disabled_plugin_uis.insert("paseo-alias".into());
    assert_eq!(cfg.plugin_ui_mode("alias"), PluginUiMode::Off);
    assert_eq!(cfg.plugin_ui_mode("paseo-alias"), PluginUiMode::Off);
    cfg.set_plugin_ui_mode("alias", PluginUiMode::Plugin);
    assert!(!cfg.is_plugin_ui_disabled("alias"));
    assert!(!cfg.disabled_plugin_uis.contains("paseo-alias"));
}

#[test]
fn picking_one_built_in_ui_leaves_the_others_off() {
    use crate::config::PluginUiMode;

    let mut config = AppConfig::default();
    config.builtin_plugin_uis.enabled = false;
    config.set_plugin_ui_mode("paseo-alias", PluginUiMode::BuiltIn);
    assert_eq!(config.plugin_ui_mode("paseo-alias"), PluginUiMode::BuiltIn);
    assert_eq!(config.plugin_ui_mode("better-paseo"), PluginUiMode::Plugin);
    config.set_plugin_ui_mode("better-paseo", PluginUiMode::BuiltIn);
    assert_eq!(config.plugin_ui_mode("paseo-alias"), PluginUiMode::BuiltIn);
}

#[test]
fn a_plugin_theme_gives_way_while_its_plugin_is_not_loaded() {
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::Light,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.config.active_plugin_theme = Some("windows-2000".into());
    state.sync_theme(&ctx);
    assert!(!state.palette.dark);
    assert!(!state.shows_theme(ThemeKind::Light));
}

#[test]
fn account_switch_rows_name_the_accounts_and_the_cause() {
    let text = |data| match plugin_marker("paseo-subscriptions", "zerosub-switch", &data) {
        TimelineRowKind::Marker { text, .. } => text,
        _ => panic!("not a marker"),
    };
    for (data, expected) in [
        (
            json!({ "from": "work", "to": "home", "reason": "limit", "outcome": "switched" }),
            "Switched account from work to home, usage limit reached",
        ),
        (json!({ "from": null, "to": "home", "reason": "manual" }), "Switched account to home"),
        (
            json!({ "from": "work", "to": "home", "reason": "manual", "outcome": "pending" }),
            "Switching account from work to home",
        ),
        (
            json!({ "from": "work", "to": "work", "reason": "exhausted", "outcome": "stayed" }),
            "Every account is at its limit",
        ),
    ] {
        assert_eq!(text(data), expected);
    }
}

#[test]
fn standard_paseo_waits_for_plugins_and_skips_remote_snapshots() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://remote.test:6770/ws".into(), None, ThemeKind::PaseoDark, fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }), AppConfig::default(),
    );
    let ctx = egui::Context::default();
    let send = |state: &mut AppState, event| {
        events.send(event).unwrap();
        state.drain_daemon_events(&ctx);
    };
    let server = |version| DaemonEvent::Connected(serde_json::from_value(json!({
        "hostname": "remote.test", "features": {
            "turbopaseo": version, "networkTunnel": true, "pluginSubscriptions": true
        }
    })).unwrap());
    send(&mut state, server(0));
    assert!(!state.is_remote_resources());
    assert!(state.features().network_tunnel);
    state.open_view(ActiveView::Subscriptions);
    send(&mut state, DaemonEvent::PluginsListed(vec![]));
    assert_eq!(state.active_view, ActiveView::Subscriptions);
    assert!(state.toast_text().is_none());
    assert!(!state.features().workspace_board);
    assert!(!std::iter::from_fn(|| sent.try_recv().ok()).any(|cmd| matches!(cmd, UiCommand::PluginRpc { .. })));
    let running = |id: &str| PluginListItem {
        id: id.into(), enabled: true, status: "running".into(), ..Default::default()
    };
    send(&mut state, DaemonEvent::PluginsListed(vec![running("paseo-subscriptions"), running("workspace-board")]));
    assert!(state.features().workspace_board);
    assert!(!state.features().workspace_board_pins);
    state.open_view(ActiveView::Subscriptions);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginRpc { method, .. }) if method == "subscriptions.state"));
    state.subscriptions.show_composer_pill = true;
    send(&mut state, server(3));
    assert!(state.is_remote_resources());
    send(&mut state, DaemonEvent::PluginsListed(vec![]));
    assert_eq!(state.active_view, ActiveView::Subscriptions);
    assert!(state.toast_text().is_none());
    assert!(!state.subscriptions.show_composer_pill);
    assert!(!std::iter::from_fn(|| sent.try_recv().ok()).any(|cmd| matches!(cmd, UiCommand::PluginRpc { .. })));
}

#[test]
fn account_changes_made_by_the_plugin_are_fetched() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    let mut requests = |state: &mut AppState, event| {
        while sent.try_recv().is_ok() {}
        events.send(event).unwrap();
        state.drain_daemon_events(&ctx);
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter(|cmd| matches!(cmd, UiCommand::PluginRpc { method, .. } if method == "subscriptions.state"))
            .count()
    };
    let switched = || DaemonEvent::TimelineStreamItem {
        agent_id: "a".into(),
        live: LiveItem::new(
            item(json!({ "type": "plugin", "pluginId": "paseo-subscriptions", "kind": "zerosub-switch" })),
            String::new(),
            None,
        ),
    };
    assert_eq!(requests(&mut state, DaemonEvent::Rtt(Duration::from_millis(1))), 0, "the plugin is not running");
    state.plugins = vec![
        serde_json::from_value(json!({ "id": "paseo-subscriptions", "enabled": true, "status": "running" }))
            .expect("plugin"),
    ];
    assert_eq!(requests(&mut state, DaemonEvent::Rtt(Duration::from_millis(1))), 1);
    assert_eq!(requests(&mut state, DaemonEvent::Rtt(Duration::from_millis(1))), 0, "asked a moment ago");
    state.subscriptions_asked = Instant::now().checked_sub(SUBSCRIPTIONS_INTERVAL);
    assert_eq!(requests(&mut state, DaemonEvent::Rtt(Duration::from_millis(1))), 1);
    state.changes = Default::default();
    requests(&mut state, DaemonEvent::Rtt(Duration::from_micros(80)));
    let mut sidebar = crate::pane::Changes::default();
    sidebar.pane(crate::pane::Pane::Sidebar);
    assert_eq!(state.changes, sidebar, "a new latency is painted");
    assert_eq!(requests(&mut state, switched()), 1);
}

#[test]
fn subscriptions_usage_refresh_tracks_in_flight_state_across_pings_errors_and_disconnects() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();

    // Ignored while disconnected.
    state.refresh_subscriptions_usage();
    assert!(!state.subscriptions_refreshing);
    assert!(sent.try_recv().is_err());

    state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
    let rev0 = state.subscriptions_revision;
    state.refresh_subscriptions_usage();
    assert!(state.subscriptions_refreshing);
    assert_ne!(state.subscriptions_revision, rev0);

    // Duplicate clicks while in flight do not queue another RPC.
    state.refresh_subscriptions_usage();
    let cmds: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
    assert_eq!(cmds.len(), 1);
    assert!(matches!(
        &cmds[0],
        UiCommand::PluginRpc { plugin_id, method, input }
            if plugin_id == "subscriptions"
                && method == "subscriptions.state"
                && input.get("refreshUsage").and_then(|v| v.as_bool()) == Some(true)
    ));

    // Background poll responses do not clear the active usage refresh indicator.
    events
        .send(DaemonEvent::PluginRpcResponse {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: false,
            output: json!({ "accounts": [], "autoSwitch": true }),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.subscriptions_refreshing);
    assert!(state.subscriptions.auto_switch);

    // Matching usage refresh response clears the indicator and shows a toast.
    events
        .send(DaemonEvent::PluginRpcResponse {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: true,
            output: json!({ "accounts": [], "autoSwitch": false }),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.subscriptions_refreshing);
    assert!(!state.subscriptions.auto_switch);
    assert_eq!(
        state.toast_text().as_deref(),
        Some("Usage refreshed")
    );

    // Failures clear the indicator and report the reason.
    state.refresh_subscriptions_usage();
    assert!(state.subscriptions_refreshing);
    events
        .send(DaemonEvent::PluginRpcFailed {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: true,
            reason: "rate limited".into(),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.subscriptions_refreshing);
    assert_eq!(
        state.toast_text().as_deref(),
        Some("Could not refresh usage: Rate limited")
    );

    // Disconnect clears the indicator.
    state.refresh_subscriptions_usage();
    assert!(state.subscriptions_refreshing);
    events
        .send(DaemonEvent::Disconnected {
            reason: "closed".into(),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.subscriptions_refreshing);
}

#[test]
fn aliases_that_a_daemon_does_not_have_are_no_error() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let mut toast_after = |view: ActiveView, method: &str| {
        state.active_view = view;
        let failed = DaemonEvent::PluginRpcFailed {
            plugin_id: "paseo-alias".into(),
            method: method.into(),
            refresh_usage: false,
            reason: "Plugin is not available: paseo-alias".into(),
        };
        events.send(failed).unwrap();
        state.drain_daemon_events(&egui::Context::default());
        state.toast.take().map(|toast| toast.text())
    };
    assert_eq!(toast_after(ActiveView::Conversation, "settings.aliases.read"), None);
    assert!(toast_after(ActiveView::Aliases, "settings.aliases.read").is_some());
    assert!(toast_after(ActiveView::Conversation, "settings.aliases.write").is_some());
}

#[test]
fn a_failed_background_read_of_the_accounts_keeps_them_and_stays_quiet() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    state.plugins = vec![
        serde_json::from_value(json!({ "id": "paseo-subscriptions", "enabled": true, "status": "running" }))
            .expect("plugin"),
    ];
    let toast_after_failure = |state: &mut AppState, method: &str| {
        state.toast = None;
        events
            .send(DaemonEvent::PluginRpcFailed {
                plugin_id: "paseo-subscriptions".into(),
                method: method.into(),
                refresh_usage: false,
                reason: "timed out".into(),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        state.toast.take().map(|toast| toast.text())
    };

    // Nothing is loaded: only the page that would show the accounts reports it.
    state.active_view = ActiveView::Conversation;
    assert_eq!(toast_after_failure(&mut state, "subscriptions.state"), None);
    state.active_view = ActiveView::Subscriptions;
    assert_eq!(
        toast_after_failure(&mut state, "subscriptions.state").as_deref(),
        Some("Could not load the accounts: The daemon took too long")
    );

    state.handle_plugin_rpc_response(
        "paseo-subscriptions",
        "subscriptions.state",
        false,
        json!({ "accounts": [{ "id": "a", "family": "claude", "label": "Work" }] }),
    );
    assert_eq!(state.subscriptions.accounts.len(), 1);
    // A usage refresh the user asked for goes on when a background read fails.
    state.subscriptions_refreshing = true;
    assert_eq!(toast_after_failure(&mut state, "subscriptions.state"), None);
    assert!(state.subscriptions_refreshing);
    assert_eq!(state.subscriptions.accounts.len(), 1);

    // The next ping asks again.
    while sent.try_recv().is_ok() {}
    state.refresh_subscriptions();
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::PluginRpc { method, .. }) if method == "subscriptions.state"
    ));

    // A change the user made still reports its failure.
    assert_eq!(
        toast_after_failure(&mut state, "subscriptions.accounts.priority").as_deref(),
        Some("Account not changed: Timed out")
    );
}

#[test]
fn sortie_requires_confirmation_and_cancels_when_the_page_closes() {
    let mut state = AppState::new(
        String::new(), None, ThemeKind::PaseoDark, fastframe_text::detect(), None, AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(Default::default());
    let ctx = egui::Context::default();
    for action in ["stop", "release", "sync"] {
        let input = json!({"action": action, "sessionId": "worker"});
        let request = crate::plugin_aot::PluginEffect::Rpc {
            method: "terminals.start".into(),
            input: input.clone(),
            call: Some(1),
        };
        state.apply_aot_effects("sortie", vec![request], &ctx);
        assert_eq!(state.sortie_confirmation, Some((1, input)));
        assert!(state.aot_calls.is_empty());
        state.confirm_sortie(&ctx);
        assert!(state.sortie_confirmation.is_none());
        assert!(state.aot_calls.is_empty());
        assert_eq!(state.aot_answers.remove("sortie").unwrap(), vec![
            json!({"call": 1, "output": {"title": "", "error": null}})
        ]);
    }
}

#[test]
fn compiled_subscriptions_plugin_routes_isolated_login_and_open_profile_to_in_app_browser() {
    let root = std::env::temp_dir().join(format!(
        "hexu-ui-aot-iso-{}",
        crate::browser::new_uuid_v4()
    ));
    let profile = root.join("browser-profiles").join("claude-work");
    std::fs::create_dir_all(&profile).expect("create profile dir");

    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(Default::default());
    let (default_handle, mut default_cmds) = crate::browser::BrowserHandle::for_tests();
    state.browser.handle = Some(default_handle);

    // 1. Compiled plugin login.start response with useInAppBrowser + browserProfileDir.
    let login_url = "https://claude.ai/oauth/login?code=abc";
    state.handle_plugin_rpc_response(
        "paseo-subscriptions",
        "subscriptions.login.start",
        false,
        json!({
            "id": "login-1",
            "family": "claude",
            "provider": "claude",
            "method": "browser",
            "accountId": "work",
            "step": "waiting",
            "url": login_url,
            "browserProfileDir": profile.to_string_lossy(),
            "useInAppBrowser": true
        }),
    );
    state.poll_browser_events(&ctx);
    let canon = std::fs::canonicalize(&profile).unwrap();
    assert_eq!(state.active_view, ActiveView::Browser);
    assert_eq!(state.browser.active_isolated_profile.as_ref(), Some(&canon));

    // 2. Compiled plugin clicking "Open in-app browser" emits OpenUrl -> routed to isolated browser, never external.
    state.return_to_default_browser_profile();
    let _ = crate::browser::take_test_opened_external();
    state.apply_aot_effects(
        "paseo-subscriptions",
        vec![crate::plugin_aot::PluginEffect::OpenUrl {
            url: login_url.to_owned(),
        }],
        &ctx,
    );
    assert_eq!(state.browser.active_isolated_profile.as_ref(), Some(&canon));
    assert!(
        crate::browser::take_test_opened_external().is_empty(),
        "isolated login OpenUrl must not fall back to external browser"
    );
    assert!(default_cmds.try_recv().is_err());

    // 3. Compiled plugin OpenBrowser effect with profileDir routes to isolated profile and rejects bad schemes.
    state.return_to_default_browser_profile();
    let effect: crate::plugin_aot::PluginEffect = serde_json::from_value(json!({
        "kind": "openBrowser",
        "url": "https://chatgpt.com/",
        "profileDir": profile.to_string_lossy(),
        "profileLabel": "Work"
    }))
    .expect("openBrowser effect");
    state.apply_aot_effects("paseo-subscriptions", vec![effect], &ctx);
    assert_eq!(state.browser.active_isolated_profile.as_ref(), Some(&canon));

    state.return_to_default_browser_profile();
    let bad_effect: crate::plugin_aot::PluginEffect = serde_json::from_value(json!({
        "kind": "openBrowser",
        "url": "javascript:alert(1)",
        "profileDir": profile.to_string_lossy(),
        "profileLabel": "Work"
    }))
    .expect("bad openBrowser effect");
    state.apply_aot_effects("paseo-subscriptions", vec![bad_effect], &ctx);
    assert_eq!(state.browser.active_isolated_profile, None);

    // 4. Compiled plugin calling subscriptions.accounts.browser_profile.open opens isolated profile.
    state.handle_plugin_rpc_response(
        "paseo-subscriptions",
        "subscriptions.accounts.browser_profile.open",
        false,
        json!({
            "accountId": "work",
            "provider": "codex",
            "profileDir": profile.to_string_lossy(),
            "exists": true,
            "enabled": true,
            "createdAt": "2026-12-31T00:00:00Z",
            "lastUsedAt": "2026-12-31T00:10:00Z"
        }),
    );
    state.poll_browser_events(&ctx);
    assert_eq!(state.browser.active_isolated_profile.as_ref(), Some(&canon));

    let _ = std::fs::remove_dir_all(&root);
}
