use super::PLUGIN;
use crate::ask::Ask;
use crate::client::UiCommand;
use crate::plugins::PluginListItem;
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::path::Path;

#[cfg(not(target_arch = "wasm32"))]
const BUNDLE_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/manager.zlib"));
const MARKER: &str = ".hexu-bundled";

#[cfg(target_arch = "wasm32")]
fn bundled_files() -> Vec<(String, Vec<u8>)> {
    Vec::new()
}

#[cfg(not(target_arch = "wasm32"))]
fn bundled_files() -> Vec<(String, Vec<u8>)> {
    use std::io::Read as _;
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(BUNDLE_ZLIB)
        .read_to_end(&mut raw)
        .expect("bundled Manager archive decodes");
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let name_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let name = String::from_utf8(raw[pos..pos + name_len].to_vec()).expect("UTF-8 Manager path");
        pos += name_len;
        let body_len = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let body = raw[pos..pos + body_len].to_vec();
        pos += body_len;
        out.push((name, body));
    }
    out
}

#[derive(Debug, PartialEq)]
pub(crate) enum Action {
    Skip,
    Install { path: String, enable_plugins: bool },
    Reload(String),
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) enum InstallState {
    #[default]
    Idle,
    PreparingManually,
    Enabling { manual: bool },
    Installing { manual: bool },
    Refreshing,
}

impl AppState {
    fn listed_manager(&self) -> Option<&PluginListItem> {
        self.plugins
            .iter()
            .find(|p| crate::plugins::same_plugin_id(&p.id, PLUGIN))
    }

    fn manager_missing(&self) -> bool {
        // Stock Paseo supports directory installation too. A missing Manager
        // there is normal and requires an explicit install.
        matches!(&self.connection, ConnectionState::Connected(info)
            if info.is_hexu_daemon() && !self.config.manager_seen_on.contains(&info.server_id))
            && self.listed_manager().is_none()
    }

    fn bundle_server(&self) -> Option<&crate::protocol::ServerInfo> {
        #[cfg(target_arch = "wasm32")]
        {
            return None;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ConnectionState::Connected(info) = &self.connection else {
                return None;
            };
            let url = self.daemon_url.trim();
            let local = crate::local_diff::is_local_daemon(url)
                || url.starts_with("tp3+unix://")
                || url.starts_with("tp3+shm://");
            (local
                && !info.server_id.is_empty()
                && self.features().plugin_source_installation)
                .then_some(info)
        }
    }

    fn manual_bundle_server(&self) -> Option<&crate::protocol::ServerInfo> {
        self.bundle_server().filter(|info| {
            self.plugins_listed
                && self.listed_manager().is_none()
                && semver::Version::parse(info.version.trim_start_matches('v'))
                    .is_ok_and(|v| (v.major, v.minor) >= (0, 23))
        })
    }

    pub(crate) fn manager_install_available(&self) -> bool {
        self.manual_bundle_server().is_some()
    }

    pub(crate) fn manager_install_busy(&self) -> bool {
        self.manager.bundle.is_some() || self.manager.bundle_install != InstallState::Idle
    }

    pub(crate) fn install_bundled_manager_now(&mut self, ctx: &egui::Context) {
        if !self.manager_install_busy() && let Some(info) = self.manual_bundle_server() {
            self.start_manager_bundle(ctx, info.server_id.clone(), None, true);
        }
    }

    pub(crate) fn check_manager_bundle(&mut self, ctx: &egui::Context) {
        if self.manager.bundle_install == InstallState::Refreshing {
            self.manager.bundle_install = InstallState::Idle;
        }
        let Some(info) = self.bundle_server() else {
            return;
        };
        if semver::Version::parse(info.version.trim_start_matches('v'))
            .is_ok_and(|v| (v.major, v.minor) < (0, 23))
        {
            return;
        }
        let server = info.server_id.clone();
        // Remember a successful listing so removals through other clients also survive a restart.
        if self.listed_manager().is_some() && self.config.manager_seen_on.insert(server.clone()) {
            self.config.save();
        }
        if self.plugins_listed {
            return;
        }
        let installed = match self.listed_manager() {
            Some(p)
                if p.id == PLUGIN
                    && p.is_running(PLUGIN)
                    && p.required != Some(true)
                    && Path::new(&p.path).ends_with(Path::new(".hexu-ui").join(PLUGIN))
                    && p.source.as_deref().is_none_or(|s| s == "directory")
                    && p.installation
                        .as_ref()
                        .is_none_or(|i| i.identity.kind == "directory") =>
            {
                Some(p.path.clone())
            }
            None if self.manager_missing() => None,
            _ => return,
        };
        self.start_manager_bundle(ctx, server, installed, false);
    }

    fn start_manager_bundle(
        &mut self,
        ctx: &egui::Context,
        server: String,
        installed: Option<String>,
        manual: bool,
    ) {
        #[cfg(test)]
        let Some(home) = self.manager.bundle_home.clone() else {
            return;
        };
        if manual {
            self.manager.bundle_install = InstallState::PreparingManually;
            self.changes.pane(crate::pane::Pane::Conversation);
        }
        let ctx = ctx.clone();
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.manager.bundle = Some(rx);
        std::thread::spawn(move || {
            #[cfg(not(test))]
            let home = crate::places::paseo_home()
                .ok_or_else(|| io::Error::other("Paseo home was not found"));
            #[cfg(test)]
            let home = Ok(home);
            let result = home.and_then(|home| prepare(&home, &server, installed.as_deref(), manual));
            if tx.send(result).is_ok() {
                ctx.request_repaint();
            }
        });
    }

    pub(crate) fn poll_manager_bundle(&mut self) -> bool {
        let Some(rx) = &self.manager.bundle else {
            return false;
        };
        let result = match rx.try_recv() {
            Err(crossbeam_channel::TryRecvError::Empty) => return false,
            Err(_) => Err(io::Error::other("Manager preparation stopped unexpectedly")),
            Ok(result) => result,
        };
        self.manager.bundle = None;
        self.changes.pane(crate::pane::Pane::Conversation);
        let manual = self.manager.bundle_install == InstallState::PreparingManually;
        self.manager.bundle_install = InstallState::Idle;
        match result {
            Ok(Action::Install { path, enable_plugins }) if self.can_install_missing_manager(manual) => {
                if enable_plugins {
                    if !manual && self.plugins.iter().any(|p| p.enabled) {
                        return true;
                    }
                    self.manager.bundle_install = InstallState::Enabling { manual };
                    self.ask(Ask::EnablePluginsForManager(path));
                } else {
                    self.install_missing_manager(path, manual);
                }
            }
            Ok(Action::Skip) if manual => {
                self.show_toast(
                    Toast::failed("Could not prepare Manager")
                        .detail("Check the plugin settings of the daemon and the folder of its built-in plugins"),
                );
            }
            Ok(Action::Reload(path))
                if self
                    .listed_manager()
                    .is_some_and(|p| p.is_running(PLUGIN) && p.path == path && p.required != Some(true)) =>
            {
                self.send_cmd(UiCommand::PluginReload {
                    plugin_id: PLUGIN.into(),
                });
            }
            Err(error) => self.show_toast(Toast::failed("Could not prepare Manager").detail(error)),
            _ => {}
        }
        true
    }

    fn can_install_missing_manager(&self, manual: bool) -> bool {
        if manual {
            self.manager_install_available()
        } else {
            self.manager_missing()
        }
    }

    fn install_missing_manager(&mut self, path: String, manual: bool) {
        // Directory installation atomically registers the ID as enabled and starts it.
        if self.can_install_missing_manager(manual) {
            self.manager.bundle_install = InstallState::Installing { manual };
            self.ask(Ask::InstallManager(path));
        }
    }

    pub(crate) fn manager_plugins_enabled(&mut self, path: String, output: Result<Value, String>) {
        let InstallState::Enabling { manual } = self.manager.bundle_install else {
            return;
        };
        self.manager.bundle_install = InstallState::Idle;
        self.changes.pane(crate::pane::Pane::Conversation);
        match output {
            Ok(_) => self.install_missing_manager(path, manual),
            Err(error) => self.show_toast(Toast::failed("Could not enable plugins for the Manager").detail(error)),
        }
    }

    pub(crate) fn manager_install_finished(&mut self, output: Result<Value, String>) {
        let InstallState::Installing { manual } = self.manager.bundle_install else {
            return;
        };
        self.changes.pane(crate::pane::Pane::Conversation);
        match output {
            Ok(_) => {
                self.manager.bundle_install = InstallState::Refreshing;
                if manual {
                    self.show_toast(Toast::done("Installed Manager"));
                }
            }
            Err(error) => {
                self.manager.bundle_install = InstallState::Idle;
                self.show_toast(Toast::failed("Could not install Manager").detail(error));
            }
        }
        self.send_cmd(UiCommand::PluginList);
    }
}

fn read_json(path: &Path) -> io::Result<Value> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(serde_json::from_str(text.trim_start_matches('\u{feff}'))?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(json!({})),
        Err(e) => Err(e),
    }
}

fn prepare(home: &Path, server: &str, installed: Option<&str>, manual: bool) -> io::Result<Action> {
    // A loopback port can forward to another daemon.
    let home = std::path::absolute(home)?;
    if !fs::read_to_string(home.join("server-id")).is_ok_and(|id| id.trim() == server) {
        return if manual {
            Err(io::Error::other("The connected daemon does not match the local Paseo home"))
        } else {
            Ok(Action::Skip)
        };
    }
    let config = read_json(&home.join("config.json"))?;
    let plugins = home.join("plugins");
    // A top-level marker would tell hexu that a Standard Paseo home has already migrated.
    let root = plugins.join(".hexu-ui");
    let target = root.join(PLUGIN);
    let path = target.to_str().ok_or(io::ErrorKind::InvalidData)?.to_owned();
    let configured = &config["plugins"][PLUGIN];
    let enable_plugins = match config.get("pluginsEnabled") {
        Some(Value::Bool(true)) => false,
        Some(Value::Bool(false)) | None if manual => true,
        None if config["plugins"]
            .as_object()
            .is_none_or(|p| p.values().all(|v| v["enabled"] == false)) =>
        {
            true
        }
        _ => return Ok(Action::Skip),
    };
    let legacy_configured = &config["plugins"]["paseo-manager"];
    if !config.is_object()
        || read_json(&plugins.join("sources.json"))?.get(PLUGIN).is_some()
        || read_json(&plugins.join("sources.json"))?.get("paseo-manager").is_some()
    {
        return Ok(Action::Skip);
    }
    if let Some(listed) = installed {
        if Path::new(listed) != target
            || configured["path"] != listed
            || configured["enabled"] == false
            || configured["source"] != "directory"
        {
            return Ok(Action::Skip);
        }
    } else if !configured.is_null()
        || !legacy_configured.is_null()
        || (!manual
            && (plugins.join(PLUGIN).try_exists()?
                || plugins.join("paseo-manager").try_exists()?
                || read_json(&plugins.join(".hexu-seeded.json"))?["seeded"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|id| id == PLUGIN || id == "paseo-manager"))))
    {
        return Ok(Action::Skip);
    }
    for dir in [&plugins, &root] {
        match fs::create_dir(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && fs::symlink_metadata(dir)?.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    let _lock = crate::session::lock_private(&root, "manager.lock")?;
    publish(
        &root,
        &target,
        installed,
        Action::Install { path, enable_plugins },
    )
}

fn bundle_version_in(dir: &Path) -> u64 {
    read_json(&dir.join("paseo-plugin.json"))
        .ok()
        .and_then(|manifest| manifest["bundleVersion"].as_u64())
        .unwrap_or(0)
}

fn should_update_installed(
    new_bundle_version: u64,
    old_bundle_version: u64,
    own_tag: &str,
    own_pkg_version: &str,
    old_tag: &str,
) -> bool {
    if new_bundle_version != old_bundle_version {
        return new_bundle_version > old_bundle_version;
    }
    crate::releases::is_build_newer(own_tag, own_pkg_version, old_tag)
}

fn is_older_than_installed(
    new_bundle_version: u64,
    old_bundle_version: u64,
    own_tag: &str,
    own_pkg_version: &str,
    old_tag: &str,
) -> bool {
    if new_bundle_version != old_bundle_version {
        return new_bundle_version < old_bundle_version;
    }
    crate::releases::is_update_available(old_tag, own_tag, own_pkg_version)
}

fn publish(root: &Path, target: &Path, installed: Option<&str>, install: Action) -> io::Result<Action> {
    let tag = crate::releases::release_tag().unwrap_or(concat!("hexu-ui-v", env!("CARGO_PKG_VERSION")));
    let pkg_version = env!("CARGO_PKG_VERSION");
    recover_publish(root, target)?;
    let files = bundled_files();
    let new_bundle_version = files
        .iter()
        .find(|(name, _)| name == "paseo-plugin.json")
        .and_then(|(_, bytes)| serde_json::from_slice::<Value>(bytes).ok())
        .and_then(|manifest| manifest["bundleVersion"].as_u64())
        .unwrap_or(0);
    let previous = match fs::symlink_metadata(target) {
        Ok(meta) if meta.is_dir() => {
            let marker = read_json(&target.join(MARKER))?;
            if marker["owner"] != "hexu-ui" || marker["id"] != PLUGIN || marker["version"] != 1 {
                return Ok(Action::Skip);
            }
            let Some(old) = marker["tag"].as_str() else {
                return Ok(Action::Skip);
            };
            if !marker["digest"].is_string() {
                return Ok(Action::Skip);
            }
            let old_bundle_version = marker["bundleVersion"]
                .as_u64()
                .unwrap_or_else(|| bundle_version_in(target));
            if installed.is_some()
                && !should_update_installed(new_bundle_version, old_bundle_version, tag, pkg_version, old)
            {
                return Ok(Action::Skip);
            }
            if is_older_than_installed(new_bundle_version, old_bundle_version, tag, pkg_version, old) {
                return Ok(Action::Skip);
            }
            Some(marker)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound && installed.is_none() => None,
        _ => return Ok(Action::Skip),
    };
    let stage = root.join(format!(".stage-{}", crate::host::instance()));
    fs::create_dir(&stage)?;
    let result = (|| {
        for (file, bytes) in files {
            let (dir, name) = file.rsplit_once('/').unwrap_or(("", file.as_str()));
            crate::session::write_private(&stage.join(dir), name, &bytes)?;
        }
        let hash = digest(&stage)?;
        let marker = json!({
            "owner": "hexu-ui",
            "id": PLUGIN,
            "version": 1,
            "bundleVersion": new_bundle_version,
            "tag": tag,
            "digest": hash,
        });
        let bytes = marker.to_string();
        crate::session::write_private(&stage, MARKER, bytes.as_bytes())?;
        if let Some(old) = previous {
            if old["digest"] != digest(target)? {
                return Ok(Action::Skip);
            }
            if old["digest"] == hash {
                if old["tag"] != tag || old["bundleVersion"] != json!(new_bundle_version) {
                    crate::session::write_private(target, MARKER, bytes.as_bytes())?;
                }
                return Ok(if installed.is_some() {
                    Action::Skip
                } else {
                    install
                });
            }
            replace(target, &stage)?;
        } else {
            publish_rename(&stage, target)?;
        }
        Ok(match installed {
            None => install,
            Some(listed) => Action::Reload(listed.into()),
        })
    })();
    let _ = fs::remove_dir_all(&stage);
    result
}

fn recover_publish(root: &Path, target: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(root)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries.into_iter().rev() {
        if !entry.file_type()?.is_dir()
            || !entry.file_name().to_string_lossy().starts_with(".stage-")
        {
            continue;
        }
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "old") && !target.try_exists()? {
            publish_rename(&path, target)?;
        } else if let Err(err) = fs::remove_dir_all(&path) {
            log::warn!(
                "Could not remove old Manager stage {}: {err}",
                path.display()
            );
        }
    }
    Ok(())
}

fn publish_rename(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(windows)]
    return crate::releases::rename_scanned(from, to);
    #[cfg(not(windows))]
    fs::rename(from, to)
}

fn replace(target: &Path, stage: &Path) -> io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return crate::skills::exchange(target, stage);
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let backup = stage.with_extension("old");
        let ready = stage.with_extension("ready");
        publish_rename(stage, &ready)?;
        publish_rename(target, &backup)?;
        if let Err(e) = publish_rename(&ready, target) {
            publish_rename(&backup, target).map_err(|restore| {
                io::Error::other(format!(
                    "{e}; could not restore {}: {restore}",
                    backup.display()
                ))
            })?;
            return Err(e);
        }
        if let Err(err) = fs::remove_dir_all(&backup) {
            log::warn!(
                "Could not remove old Manager bundle {}: {err}",
                backup.display()
            );
        }
        Ok(())
    }
}

pub(crate) fn digest(root: &Path) -> io::Result<String> {
    fn visit(dir: &Path, prefix: &str, hash: &mut Sha256) -> io::Result<()> {
        let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::ErrorKind::InvalidData)?;
            let kind = entry.file_type()?;
            if kind.is_dir() {
                hash.update(format!("D:{prefix}{name}\0"));
                visit(&entry.path(), &format!("{prefix}{name}/"), hash)?;
            } else if !kind.is_file() {
                return Err(io::ErrorKind::InvalidData.into());
            } else if !prefix.is_empty() || name != MARKER {
                hash.update(format!("F:{prefix}{name}\0"));
                let mut file = fs::File::open(entry.path())?;
                let mut contents = Sha256::new();
                let mut buffer = [0u8; 8192];
                loop {
                    let count = io::Read::read(&mut file, &mut buffer)?;
                    if count == 0 {
                        break;
                    }
                    contents.update(&buffer[..count]);
                }
                hash.update(contents.finalize());
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    visit(root, "", &mut hash)?;
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod recovery_tests {
    use super::*;

    #[test]
    fn restores_windows_backup_and_removes_abandoned_staging() {
        let root = std::env::temp_dir().join(crate::client::next_req_id("manager-recovery"));
        let target = root.join(PLUGIN);
        let backup = root.join(".stage-17.old");
        let abandoned = root.join(".stage-18");
        fs::create_dir_all(&backup).unwrap();
        fs::create_dir(&abandoned).unwrap();
        fs::write(backup.join("original.txt"), "last install").unwrap();
        recover_publish(&root, &target).unwrap();
        assert_eq!(
            fs::read_to_string(target.join("original.txt")).unwrap(),
            "last install"
        );
        assert!(!backup.exists());
        assert!(!abandoned.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
