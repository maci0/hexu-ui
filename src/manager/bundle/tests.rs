use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent};
use crate::config::AppConfig;
use crate::protocol::ServerInfo;
use crate::theme::ThemeKind;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "manager-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("server-id"), "local\n").unwrap();
        Self(dir)
    }

    fn config(&self, config: Value) {
        fs::write(self.0.join("config.json"), config.to_string()).unwrap();
    }

    fn target(&self) -> PathBuf {
        self.0.join("plugins/.hexu-ui").join(PLUGIN)
    }

    fn connect(&self, config: AppConfig) -> (AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            "ws://localhost:6789/ws".into(),
            None,
            ThemeKind::PaseoDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            config,
        );
        let mut server = ServerInfo {
            server_id: "local".into(),
            version: "0.23.0".into(),
            hexu_tag: Some("hexu-server-v0.23.0".into()),
            ..Default::default()
        };
        server.features.plugin_source_installation = true;
        state.connection = ConnectionState::Connected(server);
        state.manager.bundle_home = Some(self.0.clone());
        (state, sent)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
fn the_bundle_has_every_file_it_imports() {
    let files = bundled_files();
    let has = |path: &str| files.iter().any(|(name, _)| name == path);
    let mut missing = Vec::new();
    for (name, body) in files.iter().filter(|(name, _)| name.ends_with(".ts") || name.ends_with(".tsx")) {
        let text = std::str::from_utf8(body).expect("UTF-8 source");
        let imports = ["from \"", "import \"", "import(\""]
            .iter()
            .flat_map(|start| text.split(start).skip(1))
            .filter_map(|rest| rest.split('"').next())
            .filter(|import| import.starts_with('.'));
        for import in imports {
            let mut path: Vec<&str> = name.split('/').collect();
            path.pop();
            for part in import.split('/') {
                match part {
                    "." => {}
                    ".." => drop(path.pop()),
                    _ => path.push(part),
                }
            }
            let path = path.join("/");
            if !["", ".ts", ".tsx"].iter().any(|end| has(&format!("{path}{end}"))) {
                missing.push(format!("{name} imports {import}"));
            }
        }
    }
    assert!(missing.is_empty(), "add these to manager-files.txt: {missing:?}");
}

fn list(state: &mut AppState, plugins: Vec<PluginListItem>) {
    let (tx, rx) = crossbeam_channel::unbounded();
    state.client.as_mut().unwrap().event_rx = rx;
    tx.send(DaemonEvent::PluginsListed(plugins)).unwrap();
    state.drain_daemon_events(&egui::Context::default());
}

fn wait_for_worker(state: &AppState) {
    let mut select = crossbeam_channel::Select::new();
    select.recv(state.manager.bundle.as_ref().unwrap());
    select.ready_timeout(Duration::from_secs(10)).unwrap();
}

fn finish(state: &mut AppState) {
    wait_for_worker(state);
    state.drain_daemon_events(&egui::Context::default());
    assert!(state.manager.bundle.is_none());
}

fn plugin(path: &Path, enabled: bool) -> PluginListItem {
    PluginListItem {
        id: PLUGIN.into(),
        enabled,
        path: path.to_str().unwrap().into(),
        status: if enabled { "running" } else { "disabled" }.into(),
        ..Default::default()
    }
}

#[test]
fn manager_payload_includes_server_and_shared_runtime_only() {
    let files = bundled_files();
    let names: Vec<&str> = files.iter().map(|(name, _)| name.as_str()).collect();
    for file in [
        "paseo-plugin.json",
        "index.server.ts",
        "index.client.tsx",
        "server/store.ts",
        "shared/contracts.ts",
    ] {
        assert!(names.contains(&file));
    }
    assert!(
        names
            .iter()
            .all(|name| !name.contains(".test.") && !name.contains(".spec.") && *name != "README.md")
    );
    for (file, bytes) in &files {
        assert_eq!(
            *bytes,
            fs::read(Path::new("bundled-plugins/manager").join(file)).unwrap()
        );
    }
}

#[test]
fn missing_manager_stages_once_and_installs_enabled_then_refreshes_the_pinned_row() {
    let home = Home::new();
    let (mut state, mut sent) = home.connect(AppConfig::default());
    list(&mut state, vec![]);
    assert!(sent.try_recv().is_err());
    finish(&mut state);
    let UiCommand::Ask(enable @ Ask::EnablePluginsForManager(_)) = sent.try_recv().unwrap() else {
        panic!()
    };
    let wire: Value = serde_json::from_str(&enable.message("1")).unwrap();
    assert_eq!(wire["message"]["config"], json!({"pluginsEnabled":true}));
    state.take_answer(enable, Ok(json!({"config":{"pluginsEnabled":true}})));
    let UiCommand::Ask(install @ Ask::InstallManager(_)) = sent.try_recv().unwrap() else {
        panic!()
    };
    let wire: Value = serde_json::from_str(&install.message("2")).unwrap();
    assert_eq!(
        wire["message"],
        json!({"type":"plugin.directory.install.request","requestId":"2","path":home.target()})
    );
    for (file, bytes) in bundled_files() {
        assert_eq!(fs::read(home.target().join(file)).unwrap(), bytes);
    }
    assert!(!home.target().join("server/manager.test.ts").exists());
    state.take_answer(install, Ok(json!({"plugin":{"id":PLUGIN,"enabled":true}})));
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginList)));
    list(&mut state, vec![plugin(&home.target(), true)]);
    assert!(state.manager_row_visible());
    assert!(state.manager.bundle.is_none());
    assert!(sent.try_recv().is_err());
}

#[test]
fn manager_removal_persists_across_launches_and_never_reenables_disabled_plugins() {
    let home = Home::new();
    for enabled in [true, false] {
        let (mut state, mut sent) = home.connect(serde_json::from_value(json!({})).unwrap());
        list(&mut state, vec![plugin(&home.0.join("custom"), enabled)]);
        assert!(state.manager.bundle.is_none());
        assert!(sent.try_recv().is_err());
        list(&mut state, vec![]);
        assert!(state.manager.bundle.is_none());
        let saved = serde_json::to_vec(&state.config).unwrap();
        let (mut next, mut commands) = home.connect(serde_json::from_slice(&saved).unwrap());
        list(&mut next, vec![]);
        assert!(next.manager.bundle.is_none());
        assert!(commands.try_recv().is_err());
    }
    assert!(!home.target().exists());
}

#[test]
fn stock_paseo_does_not_install_a_missing_manager_automatically() {
    let home = Home::new();
    home.config(json!({"pluginsEnabled":true}));
    let (mut state, mut sent) = home.connect(Default::default());
    let ConnectionState::Connected(server) = &mut state.connection else {
        panic!("expected a connected daemon");
    };
    server.hexu_tag = None;
    list(&mut state, vec![]);
    assert!(state.manager.bundle.is_none());
    assert!(sent.try_recv().is_err());
    assert!(!home.target().exists());
    assert!(state.manager_install_available());
}

#[test]
fn manager_skips_remote_unsupported_mismatched_disabled_and_previously_seeded_daemons() {
    let home = Home::new();
    let (mut state, _) = home.connect(Default::default());
    state.daemon_url = "wss://remote.test/ws".into();
    list(&mut state, vec![]);
    assert!(state.manager.bundle.is_none());
    let (mut state, _) = home.connect(Default::default());
    let ConnectionState::Connected(server) = &mut state.connection else {
        panic!()
    };
    server.features.plugin_source_installation = false;
    list(&mut state, vec![]);
    assert!(state.manager.bundle.is_none());
    assert_eq!(prepare(&home.0, "other", None, false).unwrap(), Action::Skip);
    for config in [
        json!({"pluginsEnabled":false}),
        json!({"plugins":{"another":{"enabled":true}}}),
        json!({"pluginsEnabled":true,"plugins":{(PLUGIN):{"enabled":false}}}),
    ] {
        home.config(config);
        assert_eq!(prepare(&home.0, "local", None, false).unwrap(), Action::Skip);
    }
    home.config(json!({"pluginsEnabled":true}));
    fs::create_dir(home.0.join("plugins")).unwrap();
    fs::write(
        home.0.join("plugins/.hexu-seeded.json"),
        json!({"seeded":[PLUGIN]}).to_string(),
    )
    .unwrap();
    assert_eq!(prepare(&home.0, "local", None, false).unwrap(), Action::Skip);
    assert!(!home.target().exists());
}

#[test]
fn manager_updates_only_intact_older_bundles_and_reloads_once() {
    let home = Home::new();
    home.config(json!({"pluginsEnabled":true}));
    let Action::Install {
        path,
        enable_plugins: false,
    } = prepare(&home.0, "local", None, false).unwrap()
    else {
        panic!()
    };
    home.config(
        json!({"pluginsEnabled":true,"plugins":{(PLUGIN):{"enabled":true,"source":"directory","path":path}}}),
    );
    let check = || prepare(&home.0, "local", Some(&path), false).unwrap();
    assert_eq!(check(), Action::Skip);
    let target = home.target();
    let marker = target.join(MARKER);
    let file = target.join("index.server.ts");
    let mut old = read_json(&marker).unwrap();
    fs::write(&file, "old").unwrap();
    let older_tag = if old["tag"].as_str().is_some_and(|t| t.starts_with("hexu-ui-v")) {
        "hexu-ui-v0.0.1"
    } else {
        "v0.0.1-hexu-1"
    };
    old["tag"] = json!(older_tag);
    old["digest"] = json!(digest(&target).unwrap());
    fs::write(&marker, old.to_string()).unwrap();
    fs::write(&file, "user changes").unwrap();
    assert_eq!(check(), Action::Skip);
    assert_eq!(fs::read_to_string(&file).unwrap(), "user changes");
    fs::write(&file, "old").unwrap();
    fs::write(target.join("extra"), "keep").unwrap();
    assert_eq!(check(), Action::Skip);
    fs::remove_file(target.join("extra")).unwrap();
    let (mut state, mut sent) = home.connect(Default::default());
    list(&mut state, vec![plugin(&target, true)]);
    finish(&mut state);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginReload {plugin_id}) if plugin_id == PLUGIN));
    assert_ne!(fs::read_to_string(file).unwrap(), "old");
    assert_eq!(check(), Action::Skip);
    fs::remove_file(marker).unwrap();
    assert_eq!(check(), Action::Skip);
}

#[test]
fn manager_worker_cannot_install_after_disconnect_or_a_new_disabled_listing() {
    let home = Home::new();
    home.config(json!({"pluginsEnabled":true}));
    for disconnect in [false, true] {
        let (mut state, mut sent) = home.connect(Default::default());
        list(&mut state, vec![]);
        wait_for_worker(&state);
        if disconnect {
            state.manager.disconnect();
            state.drain_daemon_events(&egui::Context::default());
        } else {
            list(&mut state, vec![plugin(&home.target(), false)]);
        }
        assert!(state.manager.bundle.is_none());
        assert!(sent.try_recv().is_err());
    }
}

#[test]
fn manager_does_not_install_after_global_enable_fails_and_retries_next_connection() {
    let home = Home::new();
    let (mut state, mut sent) = home.connect(Default::default());
    list(&mut state, vec![]);
    finish(&mut state);
    let UiCommand::Ask(enable) = sent.try_recv().unwrap() else {
        panic!()
    };
    state.take_answer(enable, Err("denied".into()));
    assert!(state.toast_text().unwrap().contains("Denied"));
    list(&mut state, vec![]);
    assert!(state.manager.bundle.is_none());
    assert!(sent.try_recv().is_err());
    home.config(json!({"pluginsEnabled":true}));
    let (mut next, mut sent) = home.connect(state.config.clone());
    list(&mut next, vec![]);
    finish(&mut next);
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::Ask(Ask::InstallManager(_)))
    ));
}

#[test]
fn manual_install_bypasses_seen_manager_and_enables_plugins() {
    let home = Home::new();
    home.config(json!({"pluginsEnabled":false}));
    let mut config = AppConfig::default();
    config.manager_seen_on.insert("local".into());
    let (mut state, mut sent) = home.connect(config);
    list(&mut state, vec![]);
    assert!(state.manager.bundle.is_none());
    assert!(state.manager_install_available());

    state.install_bundled_manager_now(&egui::Context::default());
    finish(&mut state);
    assert!(state.manager_install_busy());
    let UiCommand::Ask(enable @ Ask::EnablePluginsForManager(_)) = sent.try_recv().unwrap() else {
        panic!()
    };
    state.take_answer(enable, Ok(json!({"config":{"pluginsEnabled":true}})));
    assert!(state.manager_install_busy());
    let UiCommand::Ask(install @ Ask::InstallManager(_)) = sent.try_recv().unwrap() else {
        panic!()
    };
    let wire: Value = serde_json::from_str(&install.message("manual")).unwrap();
    assert_eq!(wire["message"]["path"], json!(home.target()));
    state.install_bundled_manager_now(&egui::Context::default());
    assert!(state.manager.bundle.is_none());
    assert!(sent.try_recv().is_err());

    state.take_answer(install, Ok(json!({"plugin":{"id":PLUGIN,"enabled":true}})));
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginList)));
    list(&mut state, vec![plugin(&home.target(), true)]);
    assert!(!state.manager_install_available());
    assert!(!state.manager_install_busy());
}

#[test]
fn manual_install_preserves_an_unregistered_manager_directory() {
    let home = Home::new();
    home.config(json!({"pluginsEnabled":true}));
    let orphan = home.0.join("plugins").join(PLUGIN);
    fs::create_dir_all(&orphan).unwrap();
    fs::write(orphan.join("keep.txt"), "user files").unwrap();

    let (mut state, mut sent) = home.connect(Default::default());
    list(&mut state, vec![]);
    finish(&mut state);
    assert!(sent.try_recv().is_err());
    assert!(!home.target().exists());

    state.install_bundled_manager_now(&egui::Context::default());
    finish(&mut state);
    let UiCommand::Ask(install @ Ask::InstallManager(_)) = sent.try_recv().unwrap() else {
        panic!()
    };
    let wire: Value = serde_json::from_str(&install.message("manual")).unwrap();
    assert_eq!(wire["message"]["path"], json!(home.target()));
    assert!(home.target().join(MARKER).is_file());
    assert_eq!(fs::read_to_string(orphan.join("keep.txt")).unwrap(), "user files");
    assert_eq!(fs::read_dir(&orphan).unwrap().count(), 1);
}

#[test]
fn bundle_version_upgrades_across_release_trains_and_never_downgrades() {
    // Combined daemon build v0.23.2-hexu-9 (CARGO_PKG_VERSION 1.1.13, bundleVersion 1) upgrades
    // an older hexu-ui-v1.1.11 bundle (bundleVersion 0) even though hexu-ui-v* tags sort ahead of v*-hexu-*.
    assert!(should_update_installed(1, 0, "v0.23.2-hexu-9", "1.1.13", "hexu-ui-v1.1.11"));
    assert!(!is_older_than_installed(1, 0, "v0.23.2-hexu-9", "1.1.13", "hexu-ui-v1.1.11"));

    // A lower bundleVersion never downgrades a newer installed bundle even with a higher tag.
    assert!(!should_update_installed(1, 2, "hexu-ui-v9.9.9", "9.9.9", "v0.23.2-hexu-9"));
    assert!(is_older_than_installed(1, 2, "hexu-ui-v9.9.9", "9.9.9", "v0.23.2-hexu-9"));

    // Equal bundleVersion falls back to combined-aware build comparison.
    assert!(should_update_installed(1, 1, "v0.23.2-hexu-9", "1.1.13", "hexu-ui-v1.1.11"));
    assert!(!should_update_installed(1, 1, "v0.23.2-hexu-9", "1.1.11", "hexu-ui-v1.1.11"));
    assert!(!should_update_installed(1, 1, "hexu-ui-v1.1.11", "1.1.11", "hexu-ui-v1.1.13"));

    // End-to-end prepare(): an intact pre-bundleVersion install with a newer-looking tag is still
    // upgraded when our embedded bundle carries a higher bundleVersion, and never downgraded when
    // the installed copy carries a higher bundleVersion.
    let home = Home::new();
    home.config(json!({"pluginsEnabled":true}));
    let Action::Install { path, .. } = prepare(&home.0, "local", None, false).unwrap() else {
        panic!()
    };
    home.config(
        json!({"pluginsEnabled":true,"plugins":{(PLUGIN):{"enabled":true,"source":"directory","path":path}}}),
    );
    let target = home.target();
    let marker = target.join(MARKER);
    let file = target.join("index.server.ts");

    // Simulate an older pre-bundleVersion copy (bundleVersion omitted -> 0) with a higher tag string.
    fs::write(&file, "pre-vibe-options").unwrap();
    fs::write(target.join("paseo-plugin.json"), r#"{"id":"manager"}"#).unwrap();
    let pre_digest = digest(&target).unwrap();
    fs::write(
        &marker,
        json!({"owner":"hexu-ui","id":PLUGIN,"version":1,"tag":"hexu-ui-v9.9.9","digest":pre_digest}).to_string(),
    )
    .unwrap();
    assert_eq!(
        prepare(&home.0, "local", Some(&path), false).unwrap(),
        Action::Reload(path.clone())
    );
    assert_ne!(fs::read_to_string(&file).unwrap(), "pre-vibe-options");

    // Simulate a future bundleVersion (999) installed on disk: must never downgrade.
    fs::write(&file, "future-bundle").unwrap();
    let future_digest = digest(&target).unwrap();
    fs::write(
        &marker,
        json!({"owner":"hexu-ui","id":PLUGIN,"version":1,"bundleVersion":999,"tag":"hexu-ui-v0.0.1","digest":future_digest}).to_string(),
    )
    .unwrap();
    assert_eq!(prepare(&home.0, "local", Some(&path), false).unwrap(), Action::Skip);
    assert_eq!(fs::read_to_string(&file).unwrap(), "future-bundle");
}
