//! Fetches new releases for a hexu-ui that nothing else updates: an AppImage, a Flatpak, the app of
//! macOS, or the program file alone. `update.rs` notices the new build and restarts into it.

use crate::known_good::Versions;
use crate::session::{state_dir, write_private};
use crate::update::Found;
use crossbeam_channel::{Receiver, Sender};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fmt::Display;
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use crate::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
use hexu_updates_replacement_api::{
    BackupCandidate, BackupSlot, DEFAULT_NUMBERED_SLOT_COUNT, ReplacementEvent, ReplacementState,
    RetryDecision, SlotProbe, StepEffect,
};
use hexu_updates_selection_api::{
    AssetLookupOutcome, NextAssetAction, PackageFeed, ReleaseCandidate, ReleaseChannel,
};

/// The tag that this build was released with. Only the release workflow sets it, so that a build of
/// one's own is never replaced.
const TAG: Option<&str> = option_env!("HEXU_UI_RELEASE");
/// Names a server that stands in for GitHub, for tests. Any build is older than its releases.
const STAND_IN: &str = "HEXU_UI_GITHUB";
const REPO: &str = "hexuai/hexu-ui";
const PACKAGES: &str = "hexuai/hexu";

#[cfg(not(target_arch = "wasm32"))]
fn download_root_for_feed(base: &str, tag: &str, feed: PackageFeed) -> String {
    match feed {
        PackageFeed::PackagesRepo if tag.starts_with("hexu-ui-v") => {
            let tag = tag.replacen("hexu-ui-v", "hexu-packages-v", 1);
            format!("{base}/{PACKAGES}/releases/download/{tag}")
        }
        PackageFeed::PackagesRepo | PackageFeed::LegacyUiRepo => {
            format!("{base}/{REPO}/releases/download/{tag}")
        }
    }
}

#[cfg(all(not(target_arch = "wasm32"), test))]
fn download_root(base: &str, tag: &str, asset: &str) -> String {
    let feed = crate::core_services::updates_selection().package_feed(asset);
    download_root_for_feed(base, tag, feed)
}

const FIRST_CHECK: Duration = Duration::from_secs(10);
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// After a check that failed, for example without a network.
const RETRY: Duration = Duration::from_secs(30 * 60);
/// Floor for server-supplied rate-limit retry delays on background checks.
const MIN_RETRY: Duration = Duration::from_secs(60);
/// A server that says nothing for this long ends a download.
const STALL: Duration = Duration::from_secs(30);
/// Overall cap for metadata/API calls so a trickling server cannot stall checks indefinitely.
const API_TIMEOUT: Duration = Duration::from_secs(60);
/// Fetch up to 100 releases so dedicated `hexu-ui-v*` builds are not crowded out by CLI/daemon tags.
const RELEASES_PER_PAGE: usize = 100;
/// How long `flatpak`, which may have to download a runtime, or a tool of macOS may take.
const TOOL_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const MAX_DOWNLOAD: u64 = 1 << 30;
const MAX_API_RESPONSE: u64 = 4 << 20;
/// Keeps two windows from updating at once.
const LOCK: &str = "update.lock";
/// The last release installed for each package.
const INSTALLED: &str = "updates.json";
#[cfg(target_os = "macos")]
const MAC_APP_NAME: &str = "hexu.app";
#[cfg(target_os = "macos")]
pub(crate) const MAC_APP_EXE_REL: &str = "Contents/MacOS/hexu-ui";

type Result<T> = std::result::Result<T, String>;

/// The embedded release tag if this binary was built from a tagged hexu release.
pub fn release_tag() -> Option<&'static str> {
    TAG.map(str::trim).filter(|tag| !tag.is_empty())
}

/// Extracts the display version string from a release tag (`hexu-ui-v1.0.0` -> `1.0.0`,
/// `v0.23.0-hexu-12` -> `0.23.0-hexu-12`).
pub fn version_from_tag(tag: &str) -> Option<&str> {
    let trimmed = tag.trim();
    let stripped = trimmed
        .strip_prefix("hexu-ui-v")
        .or_else(|| trimmed.strip_prefix('v'))
        .unwrap_or(trimmed);
    (!stripped.is_empty()).then_some(stripped)
}

/// The version to show. Independent hexu-ui releases use `hexu-ui-vX.Y.Z` tags; full
/// releases use `vX.Y.Z-hexu-N` tags.
pub fn version() -> &'static str {
    release_tag()
        .and_then(version_from_tag)
        .unwrap_or(env!("CARGO_PKG_VERSION"))
}

/// Base URL for GitHub releases (`HEXU_UI_GITHUB` override in tests).
pub fn github_base() -> String {
    std::env::var(STAND_IN).ok().unwrap_or_else(|| "https://github.com".into())
}

/// The `opt/hexu` folder of `hexu` that `path` sits in.
pub(crate) fn hexu_folder(path: &Path) -> Option<&Path> {
    let suffix = Path::new("opt").join("hexu");
    path.ancestors().find(|folder| folder.ends_with(&suffix))
}

pub(crate) fn is_in_hexu_prefix(path: &Path) -> bool {
    hexu_folder(path).is_some()
        || path.canonicalize().ok().is_some_and(|real| hexu_folder(&real).is_some())
}

/// The `opt/hexu` folder of `hexu` if it has installed this app.
#[cfg(target_os = "macos")]
pub(crate) fn hexu_folder_of_app(app: &Path) -> Option<PathBuf> {
    let opt = mac_hexu_prefix()?.join("opt").join("hexu");
    let record = std::fs::read(opt.join("hexu-ui-macos.json")).ok()?;
    let record: serde_json::Value = serde_json::from_slice(&record).ok()?;
    let path = record.get("path").and_then(serde_json::Value::as_str).map(Path::new);
    (path == Some(app)).then_some(opt)
}

/// Whether this running `hexu-ui` binary (or AppImage) was installed and is managed by `hexu`.
pub fn is_managed_by_hexu() -> bool {
    if let Some(appimage) = crate::host::appimage() {
        return is_in_hexu_prefix(&appimage);
    }
    std::env::current_exe().ok().is_some_and(|path| is_in_hexu_prefix(&path))
}

/// Short label describing how this build is packaged.
pub fn package_label() -> &'static str {
    if is_managed_by_hexu() {
        return if crate::host::appimage().is_some() {
            "AppImage, managed by the hexu CLI"
        } else {
            "managed by the hexu CLI"
        };
    }
    #[cfg(target_os = "linux")]
    if crate::host::is_flatpak() {
        return "Flatpak";
    }
    if crate::host::appimage().is_some() {
        return "AppImage";
    }
    #[cfg(target_os = "macos")]
    if std::env::current_exe()
        .ok()
        .and_then(|exe| exe.ancestors().nth(3).map(Path::to_owned))
        .is_some_and(|bundle| bundle.extension().is_some_and(|ext| ext == "app"))
    {
        return "macOS app";
    }
    if TAG.is_some_and(|tag| !tag.is_empty()) || std::env::var_os(STAND_IN).is_some() {
        "standalone"
    } else {
        "local build"
    }
}

/// Adds what was tried to an error.
fn failed<E: Display>(what: impl Display) -> impl FnOnce(E) -> String {
    move |error| format!("{what}: {error}")
}

/// What of this hexu-ui a release replaces.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Package {
    /// One executable file, and its name in a release.
    #[cfg_attr(not(any(target_os = "linux", windows)), allow(dead_code))]
    File { path: PathBuf, asset: &'static str },
    #[cfg(target_os = "linux")]
    Flatpak,
    #[cfg(target_os = "macos")]
    App(PathBuf),
}

impl Package {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn of_this_process() -> Option<Self> {
        Self::for_linux(
            crate::host::is_flatpak(),
            crate::host::appimage(),
            std::env::current_exe().ok(),
        )
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    fn for_linux(is_flatpak: bool, appimage: Option<PathBuf>, exe: Option<PathBuf>) -> Option<Self> {
        if is_flatpak {
            return Some(Self::Flatpak);
        }
        if let Some(path) = appimage {
            // A `hexu`-managed AppImage inside `opt/hexu` is updated by `hexu update`.
            if is_in_hexu_prefix(&path) {
                return None;
            }
            // If launched via a symlink, update the real target in place so the symlink stays
            // intact and staging stays on the target's filesystem (avoiding EXDEV).
            let resolved = path.canonicalize().unwrap_or(path);
            return Some(Self::File {
                path: resolved,
                asset: "hexu-ui-linux-x64.AppImage",
            });
        }
        let path = exe?;
        // `hexu update` replaces what `hexu` installed.
        (!is_in_hexu_prefix(&path)).then_some(Self::File { path, asset: "hexu-ui-linux-x64" })
    }

    #[cfg(target_os = "macos")]
    fn of_this_process() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let bundle = exe.ancestors().nth(3)?;
        bundle.extension().is_some_and(|name| name == "app").then(|| Self::App(bundle.to_owned()))
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    fn of_this_process() -> Option<Self> {
        Self::for_windows(std::env::current_exe().ok())
    }

    #[cfg(any(all(windows, target_arch = "x86_64"), test))]
    fn for_windows(exe: Option<PathBuf>) -> Option<Self> {
        let path = exe?;
        (!is_in_hexu_prefix(&path)).then_some(Self::File { path, asset: "hexu-ui-windows-x64.exe" })
    }

    #[cfg(not(any(all(any(target_os = "linux", windows), target_arch = "x86_64"), target_os = "macos")))]
    const fn of_this_process() -> Option<Self> {
        None
    }

    /// Release asset filename downloaded for this package.
    fn asset_name(&self) -> &'static str {
        match self {
            Self::File { asset, .. } => asset,
            #[cfg(target_os = "linux")]
            Self::Flatpak => "hexu-ui-linux-x64.flatpak",
            #[cfg(target_os = "macos")]
            Self::App(_) => "hexu-ui-macos.dmg",
        }
    }

    /// Tells packages apart in [`INSTALLED`].
    fn key(&self) -> String {
        match self {
            Self::File { path, .. } => path.to_string_lossy().into_owned(),
            #[cfg(target_os = "linux")]
            Self::Flatpak => "flatpak".into(),
            #[cfg(target_os = "macos")]
            Self::App(bundle) => bundle.to_string_lossy().into_owned(),
        }
    }

    /// Downloads this package of the release `tag` and puts it in place of the present one.
    /// `keep` runs after the download has proven to start, right before the present one goes.
    fn install(&self, base: &str, tag: &str, keep: impl FnOnce() -> Result<()>) -> Result<()> {
        match self {
            Self::File { path, asset } => {
                let new = beside(path)?;
                let done = download(base, tag, asset, &new).and_then(|_| replace(path, &new, keep));
                let _ = std::fs::remove_file(&new);
                done
            }
            #[cfg(target_os = "linux")]
            Self::Flatpak => {
                if !crate::host::is_flatpak_of_user() {
                    return Err("this Flatpak is installed for all users".into());
                }
                let folder = std::env::var_os("XDG_CACHE_HOME").ok_or("the Flatpak has no cache folder")?;
                std::fs::create_dir_all(&folder).map_err(failed(Path::new(&folder).display()))?;
                let file = Path::new(&folder).join("hexu-ui-linux-x64.flatpak");
                let done = download(base, tag, "hexu-ui-linux-x64.flatpak", &file).and_then(|_| {
                    let mut flatpak = crate::host::command("flatpak", &[]);
                    flatpak.args(["install", "--user", "--noninteractive", "-y", "--or-update"]);
                    run(flatpak.arg(&file))
                });
                let _ = std::fs::remove_file(&file);
                done
            }
            #[cfg(target_os = "macos")]
            Self::App(bundle) => {
                // On the same disk as the app, for the swap. Made first, as it shows whether this
                // user may replace the app at all.
                let stage = beside(bundle)?;
                let stage = stage.with_extension(crate::client::next_req_id("update"));
                std::fs::create_dir(&stage).map_err(failed(stage.display()))?;
                let done = install_app(base, tag, bundle, &stage, keep);
                cleanup_mac_stage(&stage);
                done
            }
        }
    }
}

/// Where the replacement of `path` is made ready.
pub(crate) fn beside(path: &Path) -> Result<PathBuf> {
    let name = path.file_name().ok_or("this program has no file name")?;
    Ok(path.with_file_name(format!(".{}.update", name.to_string_lossy())))
}

#[cfg(any(target_os = "macos", test))]
fn cleanup_mac_stage(stage: &Path) {
    let _ = std::fs::remove_dir_all(stage);
}

/// Puts the program `new` in place of `old`, if it starts. A process that runs from `old` keeps it.
fn replace(old: &Path, new: &Path, keep: impl FnOnce() -> Result<()>) -> Result<()> {
    #[cfg(windows)]
    recover_executable(old).map_err(failed(old.display()))?;
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut mode = std::fs::metadata(old).map_err(failed(old.display()))?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let bits = mode.mode();
        if bits & 0o100 == 0 {
            mode.set_mode(bits | 0o100);
        }
    }
    std::fs::set_permissions(new, mode).map_err(failed(new.display()))?;
    crate::update::probe(new).map_err(failed("the download does not start"))?;
    keep()?;
    swap(old, new).map_err(failed(old.display()))
}

/// Puts `new`, a program or an app of macOS, in place of `old`.
pub(crate) fn swap_in(old: &Path, new: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    if new.is_dir() {
        sync_tree(new)?;
        swap_bundles(new, old)?;
        return sync_bundle_parents(new, old);
    }
    swap(old, new)
}

#[cfg(not(windows))]
fn swap(old: &Path, new: &Path) -> std::io::Result<()> {
    std::fs::rename(new, old)?;
    if let Some(parent) = old.parent()
        && let Ok(dir) = File::open(parent)
    {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Windows file attribute helpers using `kernel32` directly so `Cargo.lock` stays unchanged.
#[cfg(windows)]
pub(crate) mod win_attrs {
    use std::os::windows::ffi::OsStrExt as _;
    use std::path::Path;

    pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x0000_0002;
    pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;
    pub const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x0000_0100;
    #[cfg(test)]
    pub const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetFileAttributesW(file_name: *const u16, file_attributes: u32) -> i32;
        #[cfg(test)]
        fn GetFileAttributesW(file_name: *const u16) -> u32;
    }

    fn wide_null(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
    }

    /// Marks staging and set-aside files as hidden and temporary so Explorer never shows stray
    /// icons on the Desktop during self-update.
    pub fn hide_temp(path: &Path) {
        let wide = wide_null(path);
        // SAFETY: `wide` is a null-terminated UTF-16 path string.
        let _ = unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_TEMPORARY) };
    }

    /// Restores normal file attributes after moving a staged update into the executable's place.
    pub fn show_normal(path: &Path) {
        let wide = wide_null(path);
        // SAFETY: `wide` is a null-terminated UTF-16 path string.
        let _ = unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) };
    }

    #[cfg(test)]
    pub fn get(path: &Path) -> Option<u32> {
        let wide = wide_null(path);
        // SAFETY: `wide` is a null-terminated UTF-16 path string.
        let attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        (attrs != INVALID_FILE_ATTRIBUTES).then_some(attrs)
    }
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
fn slot_path(program: &Path, slot: BackupSlot) -> PathBuf {
    let name = program.file_name().unwrap_or_default().to_string_lossy();
    match slot {
        BackupSlot::Numbered(index) => program.with_file_name(format!(".{name}.{index}.old")),
        BackupSlot::Legacy => program.with_file_name(format!("{name}.old")),
    }
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
pub(crate) fn select_backup_slot_with(program: &Path, mut reclaimable: impl FnMut(&Path) -> bool) -> Option<PathBuf> {
    let mut probes = [SlotProbe { slot: BackupSlot::Numbered(0), reclaimable: false }; DEFAULT_NUMBERED_SLOT_COUNT as usize];
    let mut found = false;
    for (idx, probe) in probes.iter_mut().enumerate() {
        let slot = BackupSlot::Numbered(idx as u32);
        let ok = !found && reclaimable(&slot_path(program, slot));
        found |= ok;
        *probe = SlotProbe { slot, reclaimable: ok };
    }
    crate::core_services::updates_replacement()
        .select_backup_slot(&probes)
        .map(|slot| slot_path(program, slot))
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
pub(crate) fn select_recovery_backup_with(program: &Path, mut modified_at: impl FnMut(&Path) -> Option<u128>) -> Option<PathBuf> {
    const N: usize = DEFAULT_NUMBERED_SLOT_COUNT as usize;
    let mut candidates = [BackupCandidate { slot: BackupSlot::Legacy, readable: false, modified_at: 0 }; N + 1];
    for i in 0..N {
        let slot = BackupSlot::Numbered(i as u32);
        let mtime = modified_at(&slot_path(program, slot));
        candidates[i] = BackupCandidate { slot, readable: mtime.is_some(), modified_at: mtime.unwrap_or(0) };
    }
    let mtime = modified_at(&slot_path(program, BackupSlot::Legacy));
    candidates[N] = BackupCandidate { slot: BackupSlot::Legacy, readable: mtime.is_some(), modified_at: mtime.unwrap_or(0) };
    crate::core_services::updates_replacement()
        .select_recovery_backup(&candidates)
        .map(|slot| slot_path(program, slot))
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
pub(crate) fn rename_with_retry(
    mut rename_op: impl FnMut() -> std::io::Result<()>,
    mut sleep_op: impl FnMut(Duration),
    mut elapsed_ms: impl FnMut() -> u64,
) -> std::io::Result<()> {
    let policy = crate::core_services::updates_replacement();
    loop {
        match rename_op() {
            Ok(()) => return Ok(()),
            Err(error) => {
                let code = error.raw_os_error().and_then(|c| u32::try_from(c).ok()).unwrap_or(0);
                match policy.retry_decision(code, elapsed_ms()) {
                    RetryDecision::Retry { delay_ms } => sleep_op(Duration::from_millis(delay_ms)),
                    RetryDecision::SurfaceError => return Err(error),
                }
            }
        }
    }
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
pub(crate) trait ReplacementHost {
    fn target_exists(&mut self) -> std::io::Result<bool>;
    fn allocate_slot(&mut self) -> Option<PathBuf>;
    fn hard_link(&mut self, backup: &Path) -> std::io::Result<()>;
    fn rename_staged_to_target(&mut self) -> std::io::Result<()>;
    fn rename_target_to_backup(&mut self, backup: &Path) -> std::io::Result<()>;
    fn rename_backup_to_target(&mut self, backup: &Path) -> std::io::Result<()>;
    fn remove_backup(&mut self, backup: &Path);
    fn hide_backup(&mut self, backup: &Path);
}

#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
pub(crate) fn execute_replacement(old: &Path, host: &mut impl ReplacementHost) -> std::io::Result<()> {
    let policy = crate::core_services::updates_replacement();
    let (mut state, mut aside, mut last_err, mut restore_err) = (ReplacementState::Start, None, None, None);
    while !state.is_terminal() {
        let event = match policy.effect(state) {
            StepEffect::ProbeTargetAndAllocateSlot if !host.target_exists()? => ReplacementEvent::TargetAbsent,
            StepEffect::ProbeTargetAndAllocateSlot => {
                aside = Some(host.allocate_slot().ok_or_else(|| std::io::Error::other("too many old versions still run"))?);
                ReplacementEvent::SlotAllocated
            }
            StepEffect::TryHardLink => {
                if host.hard_link(aside.as_deref().unwrap()).is_ok() { ReplacementEvent::HardLinkOk } else { ReplacementEvent::HardLinkErr }
            }
            StepEffect::RenameStagedToTarget => match host.rename_staged_to_target() {
                Ok(()) => ReplacementEvent::InstallOk,
                Err(err) => { last_err = Some(err); ReplacementEvent::InstallErr }
            },
            StepEffect::RenameTargetToBackup => match host.rename_target_to_backup(aside.as_deref().unwrap()) {
                Ok(()) => ReplacementEvent::MoveOriginalOk,
                Err(err) => { last_err = Some(err); ReplacementEvent::MoveOriginalErr }
            },
            StepEffect::RenameBackupToTarget => match host.rename_backup_to_target(aside.as_deref().unwrap()) {
                Ok(()) => ReplacementEvent::RestoreOk,
                Err(err) => { restore_err = Some(err); ReplacementEvent::RestoreErr }
            },
            _ => unreachable!("non-terminal state yielded terminal effect"),
        };
        state = policy.transition(state, event);
    }
    match policy.effect(state) {
        StepEffect::FinishOk => { if let Some(b) = aside.as_deref() { host.hide_backup(b); } Ok(()) }
        StepEffect::RemoveBackupAndFail => {
            if let Some(b) = aside.as_deref() { host.remove_backup(b); }
            Err(last_err.unwrap_or_else(|| std::io::Error::other("executable replacement failed")))
        }
        StepEffect::FailOriginalIntact | StepEffect::FailRestored => {
            Err(last_err.unwrap_or_else(|| std::io::Error::other("executable replacement failed")))
        }
        StepEffect::FailBackupRetained => {
            if let (Some(b), Some(err)) = (aside.as_deref(), restore_err) {
                log::error!("{} is now {}: {err}", old.display(), b.display());
            }
            Err(last_err.unwrap_or_else(|| std::io::Error::other("executable replacement failed")))
        }
        _ => unreachable!("terminal state yielded non-terminal effect"),
    }
}

/// Windows neither overwrites nor deletes the only name of a running program. It does replace one of
/// several names, so the old program gets a second one first and `old` always names a whole program.
#[cfg(windows)]
fn swap(old: &Path, new: &Path) -> std::io::Result<()> {
    struct WinHost<'a> { old: &'a Path, new: &'a Path }
    impl ReplacementHost for WinHost<'_> {
        fn target_exists(&mut self) -> std::io::Result<bool> { self.old.try_exists() }
        fn allocate_slot(&mut self) -> Option<PathBuf> {
            select_backup_slot_with(self.old, |f| !f.exists() || std::fs::remove_file(f).is_ok())
        }
        fn hard_link(&mut self, backup: &Path) -> std::io::Result<()> { std::fs::hard_link(self.old, backup) }
        fn rename_staged_to_target(&mut self) -> std::io::Result<()> { rename_scanned(self.new, self.old) }
        fn rename_target_to_backup(&mut self, backup: &Path) -> std::io::Result<()> { rename_scanned(self.old, backup) }
        fn rename_backup_to_target(&mut self, backup: &Path) -> std::io::Result<()> { rename_scanned(backup, self.old) }
        fn remove_backup(&mut self, backup: &Path) { let _ = std::fs::remove_file(backup); }
        fn hide_backup(&mut self, backup: &Path) { win_attrs::hide_temp(backup); }
    }
    recover_executable(old)?;
    // Before it has its name, so that the program is never hidden.
    win_attrs::show_normal(new);
    execute_replacement(old, &mut WinHost { old, new })
}

/// Brings back the latest replaced program if an interrupted update left none at `program`.
#[cfg(windows)]
fn recover_executable(program: &Path) -> std::io::Result<()> {
    if program.try_exists()? {
        return Ok(());
    }
    let latest = select_recovery_backup_with(program, |old| {
        old.metadata()
            .ok()?
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()
            .map(|d| d.as_nanos())
    });
    if let Some(backup) = latest {
        rename_scanned(&backup, program)?;
        win_attrs::show_normal(program);
    }
    Ok(())
}

#[cfg(windows)]
fn recover_and_cleanup_windows(program: &Path, state: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(state)?;
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(state.join(LOCK))?;
    if lock.try_lock().is_ok() {
        recover_executable(program)?;
        if program.is_file() {
            cleanup_old(program);
        }
    }
    Ok(())
}

/// Undoes an interrupted `hexu update` and deletes the programs that it replaced, if `program` is a
/// hexu-ui that `hexu` installed. `hexu` itself can only do so in its next update.
#[cfg(windows)]
pub(crate) fn tidy_after_hexu(program: &Path) {
    let Some(prefix) = hexu_folder(program).and_then(|opt| opt.ancestors().nth(2)) else { return };
    let programs = [program.to_owned(), prefix.join("bin").join("hexu.exe")];
    let is_clean = |program: &PathBuf| !set_aside(program).any(|old| old.exists());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !programs.iter().all(is_clean) {
        // `hexu` gives up when it finds its lock taken, so this holds it for a moment only.
        let lock = File::options().write(true).open(prefix.join("opt").join(".hexu.lock"));
        if lock.is_ok_and(|lock| lock.try_lock().is_ok()) {
            for program in &programs {
                if let Err(err) = recover_executable(program) {
                    log::warn!("Could not recover {}: {err}", program.display());
                }
                if program.is_file() {
                    set_aside(program).for_each(|old| drop(std::fs::remove_file(old)));
                }
            }
        }
        if Instant::now() >= deadline {
            return; // another window still runs one
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The names that replaced builds of `program` get. Each window that still runs one keeps its name.
/// The last one is that of `hexu` up to 1.1.10.
#[cfg(all(not(target_arch = "wasm32"), any(windows, test)))]
fn set_aside(program: &Path) -> impl Iterator<Item = PathBuf> {
    let program = program.to_owned();
    (0..DEFAULT_NUMBERED_SLOT_COUNT)
        .map(BackupSlot::Numbered)
        .chain(std::iter::once(BackupSlot::Legacy))
        .map(move |slot| slot_path(&program, slot))
}

/// Removes old executables set aside beside `program`, retrying briefly when an antivirus scanner
/// or an exiting previous instance still holds a handle open.
#[cfg(any(windows, test))]
fn cleanup_old_with(
    program: &Path,
    max_wait: Duration,
    step: Duration,
    mut remove: impl FnMut(&Path) -> std::io::Result<()>,
) {
    let mut remaining: Vec<PathBuf> = set_aside(program).filter(|file| file.exists()).collect();
    if remaining.is_empty() {
        return;
    }
    let deadline = Instant::now() + max_wait;
    loop {
        remaining.retain(|file| match remove(file) {
            Ok(()) => false,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => file.exists(),
        });
        if remaining.is_empty() || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(step);
    }
}

#[cfg(windows)]
fn cleanup_old(program: &Path) {
    cleanup_old_with(program, Duration::from_secs(5), Duration::from_millis(200), |path: &Path| {
        std::fs::remove_file(path)
    });
}

/// Renames a file that a virus scanner may have open for a moment, since it is new or just ran.
#[cfg(windows)]
pub(crate) fn rename_scanned(from: &Path, to: &Path) -> std::io::Result<()> {
    let started = Instant::now();
    rename_with_retry(
        || std::fs::rename(from, to),
        std::thread::sleep,
        || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
    )
}

/// Updates `opt/hexu/hexu-ui-macos.json` if it tracks `app`, so that `hexu update` knows its release.
#[cfg(any(target_os = "macos", test))]
fn sync_mac_record(prefix: &Path, app: &Path, tag: &str, sha256: &str) {
    let opt = prefix.join("opt").join("hexu");
    let record_path = opt.join("hexu-ui-macos.json");
    let Ok(bytes) = std::fs::read(&record_path) else { return };
    let Ok(mut value) = serde_json::from_slice::<serde_json::Value>(&bytes) else { return };
    let Some(obj) = value.as_object_mut() else { return };
    if obj.get("path").and_then(serde_json::Value::as_str).map(Path::new) != Some(app) {
        return;
    }
    obj.insert("tag".into(), serde_json::Value::String(tag.to_owned()));
    obj.insert("sha256".into(), serde_json::Value::String(sha256.to_owned()));
    let Ok(mut out) = serde_json::to_vec(&value) else { return };
    out.push(b'\n');
    if let Err(err) = write_private(&opt, "hexu-ui-macos.json", &out) {
        log::warn!("could not update {}: {err}", record_path.display());
    }
}

#[cfg(target_os = "macos")]
fn mac_hexu_prefix() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    std::env::var_os("HEXU_PREFIX")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".local")))
}

#[cfg(target_os = "macos")]
pub(crate) fn swap_bundles(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt as _;
    let cpath = |path: &Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidInput, err))
    };
    let (from, to) = (cpath(from)?, cpath(to)?);
    // SAFETY: both are paths that end with a zero byte.
    if unsafe { libc::renamex_np(from.as_ptr(), to.as_ptr(), libc::RENAME_SWAP) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn sync_tree(dir: &Path) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            sync_tree(&entry.path())?;
        } else if kind.is_file() {
            std::fs::File::open(entry.path())?.sync_all()?;
        }
    }
    std::fs::File::open(dir)?.sync_all()
}

#[cfg(target_os = "macos")]
pub(crate) fn sync_bundle_parents(staged: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::File::open(target.parent().unwrap())?.sync_all()?;
    std::fs::File::open(staged.parent().unwrap())?.sync_all()
}

/// Takes the app out of the disk image of the release `tag` and installs it at `target`,
#[cfg(target_os = "macos")]
fn install_app(
    base: &str,
    tag: &str,
    bundle: &Path,
    stage: &Path,
    keep: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let work = std::env::temp_dir().join("hexu-ui-update");
    let (image, disk, app) = (work.join("hexu-ui.dmg"), work.join("disk"), stage.join(MAC_APP_NAME));
    let eject = || run(Command::new("hdiutil").args(["detach", "-quiet", "-force"]).arg(&disk));
    if disk.exists() {
        let _ = eject(); // left by a hexu-ui that was ended meanwhile
    }
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(&disk).map_err(failed(disk.display()))?;
    let done = download(base, tag, "hexu-ui-macos.dmg", &image).and_then(|sha256| {
        let mut attach = Command::new("hdiutil");
        attach.args(["attach", "-quiet", "-nobrowse", "-readonly", "-noautoopen", "-mountpoint"]);
        run(attach.arg(&disk).arg(&image))?;
        let copied = run(Command::new("ditto").arg(disk.join(MAC_APP_NAME)).arg(&app));
        copied.and(eject()).map(|()| sha256)
    });
    let _ = std::fs::remove_dir_all(&work);
    let sha256 = done?;
    crate::update::probe(&app.join(MAC_APP_EXE_REL)).map_err(failed("the download does not start"))?;
    keep()?;
    sync_tree(&app).map_err(failed(app.display()))?;
    swap_bundles(&app, bundle).map_err(failed(bundle.display()))?;
    if let Err(err) = sync_bundle_parents(&app, bundle) {
        log::warn!("could not sync installed bundle {}: {err}", bundle.display());
        return Err(format!("Could not sync {}", bundle.display()));
    }
    if let Some(prefix) = mac_hexu_prefix() {
        sync_mac_record(&prefix, bundle, tag, &sha256);
    }
    Ok(())
}

/// Runs a tool to its end. Its last line of errors tells why it failed.
pub(crate) fn run(command: &mut Command) -> Result<()> {
    let name = command.get_program().to_string_lossy().into_owned();
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = command.spawn().map_err(failed(&name))?;
    let deadline = Instant::now() + TOOL_TIMEOUT;
    let status = loop {
        match child.try_wait().map_err(failed(&name))? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{name} took too long"));
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    if status.success() {
        return Ok(());
    }
    let mut text = String::new();
    let _ = child.stderr.take().map(|err| err.take(1 << 16).read_to_string(&mut text));
    let line = text.lines().rev().find(|line| !line.trim().is_empty()).unwrap_or_default();
    Err(format!("{name}: {status} {}", line.chars().take(200).collect::<String>()))
}

#[cfg(not(target_arch = "wasm32"))]
fn agent(base: &str, redirects: u32) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(base.starts_with("https://"))
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        .user_agent("hexu-ui")
        .timeout_resolve(Some(STALL))
        .timeout_connect(Some(STALL))
        .timeout_recv_response(Some(STALL))
        .timeout_per_read(Some(STALL))
        .build();
    ureq::Agent::new_with_config(config)
}

#[cfg(not(target_arch = "wasm32"))]
fn api_agent(base: &str, redirects: u32) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .https_only(base.starts_with("https://"))
        .max_redirects(redirects)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .user_agent("hexu-ui")
        .timeout_resolve(Some(STALL))
        .timeout_connect(Some(STALL))
        .timeout_recv_response(Some(STALL))
        .timeout_per_read(Some(STALL))
        .timeout_global(Some(API_TIMEOUT))
        .build();
    ureq::Agent::new_with_config(config)
}

fn api_base(base: &str) -> String {
    let trimmed = base.trim_end_matches('/');
    if trimmed == "https://github.com" {
        "https://api.github.com".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn is_valid_tag(tag: &str) -> bool {
    !tag.is_empty() && tag.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Whether `tag` belongs to a release track that can ship hexu-ui (`hexu-ui-v*` or a full release `v*`),
/// excluding CLI-only `hexu-v*` tags.
fn is_ui_tag(tag: &str) -> bool {
    is_valid_tag(tag) && (tag.starts_with("hexu-ui-v") || tag.starts_with('v'))
}

#[derive(Clone, Debug, serde::Deserialize)]
struct ApiRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(Clone, Debug, serde::Deserialize)]
struct ApiAsset {
    #[serde(default)]
    name: String,
}

#[derive(Default)]
struct ApiCache {
    etag: Option<String>,
    releases: Vec<ApiRelease>,
    packages: Option<Box<ApiCache>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ApiError {
    message: String,
    retry_after: Option<Duration>,
    rate_limited: bool,
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Parses `Retry-After` (delta seconds or RFC 2822 HTTP-date) or GitHub's `X-RateLimit-Reset`
/// when `X-RateLimit-Remaining: 0` is reported.
fn retry_delay_from_headers(
    retry_after: Option<&str>,
    ratelimit_remaining: Option<&str>,
    ratelimit_reset: Option<&str>,
    now_unix: u64,
) -> Option<Duration> {
    if let Some(raw) = retry_after.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(secs) = raw.parse::<u64>() {
            return Some(Duration::from_secs(secs));
        }
        if let Ok(ts) = jiff::fmt::rfc2822::parse(raw) {
            let target = u64::try_from(ts.timestamp().as_second()).unwrap_or(0);
            return Some(Duration::from_secs(target.saturating_sub(now_unix)));
        }
    }
    if ratelimit_remaining.map(str::trim) == Some("0")
        && let Some(reset) = ratelimit_reset.and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(Duration::from_secs(reset.saturating_sub(now_unix)));
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn header_str<'a>(headers: &'a ureq::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Picks the newest non-draft, non-prerelease UI release containing `asset`, supporting both
/// `hexu-ui-v*` and full `v*-hexu-*` tags and excluding `hexu-v*` CLI releases.
fn select_latest_ui_tag(releases: &[ApiRelease], asset: &str) -> Option<String> {
    let candidates: Vec<ReleaseCandidate<'_>> = releases
        .iter()
        .map(|release| ReleaseCandidate {
            tag: &release.tag_name,
            draft: release.draft,
            prerelease: release.prerelease,
            has_required_asset: is_ui_tag(&release.tag_name)
                && release.assets.iter().any(|entry| entry.name == asset),
        })
        .collect();
    crate::core_services::updates_selection()
        .select_release(&candidates, ReleaseChannel::Stable)
        .map(str::to_owned)
}

#[cfg(target_arch = "wasm32")]
fn fetch_releases_list_cached<'a>(
    _repo: &str,
    _base: &str,
    _count: usize,
    _cache: &'a mut ApiCache,
) -> std::result::Result<&'a [ApiRelease], ApiError> {
    Err(ApiError {
        message: "Release checks are unavailable in the browser.".to_owned(),
        retry_after: None,
        rate_limited: false,
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_releases_list_cached<'a>(
    repo: &str,
    base: &str,
    count: usize,
    cache: &'a mut ApiCache,
) -> std::result::Result<&'a [ApiRelease], ApiError> {
    let url = format!("{}/repos/{repo}/releases?per_page={count}", api_base(base));
    let mut request = api_agent(base, 5)
        .get(&url)
        .header("accept", "application/vnd.github+json");
    if let Some(etag) = cache.etag.as_deref()
        && !cache.releases.is_empty()
    {
        request = request.header("if-none-match", etag);
    }
    let response = request.call().map_err(|err| ApiError {
        message: format!("{url}: {err}"),
        retry_after: None,
        rate_limited: false,
    })?;
    let status = response.status().as_u16();
    if status == 304 && !cache.releases.is_empty() {
        return Ok(&cache.releases);
    }
    if status >= 400 {
        let retry_after = retry_delay_from_headers(
            header_str(response.headers(), "retry-after"),
            header_str(response.headers(), "x-ratelimit-remaining"),
            header_str(response.headers(), "x-ratelimit-reset"),
            now_unix_secs(),
        );
        let rate_limited = status == 429
            || (status == 403
                && (retry_after.is_some()
                    || header_str(response.headers(), "x-ratelimit-remaining")
                        .map(str::trim)
                        == Some("0")));
        let message = if rate_limited {
            match retry_after {
                Some(delay) if delay.as_secs() >= 60 => {
                    format!("GitHub API rate limit reached; retry in {} min", delay.as_secs().div_ceil(60))
                }
                Some(delay) if !delay.is_zero() => {
                    format!("GitHub API rate limit reached; retry in {} s", delay.as_secs())
                }
                _ => "GitHub API rate limit reached; try again later".to_owned(),
            }
        } else {
            format!("{url}: HTTP {status}")
        };
        return Err(ApiError {
            message,
            retry_after,
            rate_limited,
        });
    }
    let new_etag = header_str(response.headers(), "etag").map(str::to_owned);
    let mut text = String::new();
    response
        .into_body()
        .into_with_config()
        .limit(MAX_API_RESPONSE)
        .reader()
        .read_to_string(&mut text)
        .map_err(|err| ApiError {
            message: format!("{url}: {err}"),
            retry_after: None,
            rate_limited: false,
        })?;
    let releases: Vec<ApiRelease> = serde_json::from_str(&text).map_err(|err| ApiError {
        message: format!("{url}: {err}"),
        retry_after: None,
        rate_limited: false,
    })?;
    cache.etag = new_etag;
    cache.releases = releases;
    Ok(&cache.releases)
}

fn fetch_releases_list(base: &str, count: usize) -> Result<Vec<ApiRelease>> {
    let mut cache = ApiCache::default();
    fetch_releases_list_cached(REPO, base, count, &mut cache)
        .map(|list| list.to_vec())
        .map_err(|err| err.message)
}

/// The tag of the newest release. Its page redirects there, without the request limit of the API.
#[cfg(target_arch = "wasm32")]
pub fn latest_tag(_base: &str) -> Result<String> {
    Err("Release checks are unavailable in the browser.".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn latest_tag(base: &str) -> Result<String> {
    let url = format!("{base}/{REPO}/releases/latest");
    let response = api_agent(base, 0).get(&url).call().map_err(failed(&url))?;
    let status = response.status().as_u16();
    if status >= 400 {
        return Err(format!("{url}: HTTP {status}"));
    }
    let target = header_str(response.headers(), "location");
    let tag = target
        .and_then(|location| location.rsplit_once("/releases/tag/"))
        .map(|(_, rest)| rest.split(['?', '#']).next().unwrap_or("").trim_end_matches('/'))
        .unwrap_or("");
    is_valid_tag(tag).then(|| tag.to_owned()).ok_or_else(|| format!("{url}: no release"))
}

struct AssetLookup {
    tag: String,
    /// Set when the releases API failed and `/releases/latest` was used as a fallback.
    degraded: Option<ApiError>,
}

fn latest_ui_fallback(base: &str) -> Result<String> {
    let tag = latest_tag(base)?;
    is_ui_tag(&tag)
        .then_some(tag)
        .ok_or_else(|| format!("{base}/{REPO}/releases/latest: no compatible hexu release"))
}

fn select_latest_package_tag(releases: &[ApiRelease], asset: &str) -> Option<String> {
    let normalized: Vec<(String, bool, bool, bool)> = releases
        .iter()
        .filter_map(|release| {
            let version = release.tag_name.strip_prefix("hexu-packages-v")?;
            let valid = is_valid_tag(&release.tag_name)
                && release.assets.iter().any(|entry| entry.name == asset);
            Some((
                format!("hexu-ui-v{version}"),
                release.draft,
                release.prerelease,
                valid,
            ))
        })
        .collect();
    let candidates: Vec<ReleaseCandidate<'_>> = normalized
        .iter()
        .map(|(tag, draft, prerelease, has_required_asset)| ReleaseCandidate {
            tag: tag.as_str(),
            draft: *draft,
            prerelease: *prerelease,
            has_required_asset: *has_required_asset,
        })
        .collect();
    crate::core_services::updates_selection()
        .select_release(&candidates, ReleaseChannel::Stable)
        .map(str::to_owned)
}

fn merge_feed_tags(pkg_tag: Option<String>, ui_tag: Option<String>) -> Option<String> {
    let mut candidates: Vec<ReleaseCandidate<'_>> = Vec::with_capacity(2);
    if let Some(tag) = pkg_tag.as_deref() {
        candidates.push(release_candidate(tag));
    }
    if let Some(tag) = ui_tag.as_deref() {
        candidates.push(release_candidate(tag));
    }
    crate::core_services::updates_selection()
        .select_release(&candidates, ReleaseChannel::Stable)
        .map(str::to_owned)
}

fn lookup_tag_for_asset(
    base: &str,
    asset: &str,
    cache: &mut ApiCache,
) -> std::result::Result<AssetLookup, ApiError> {
    let selection = crate::core_services::updates_selection();
    let feed = selection.package_feed(asset);
    let pkg_tag = if feed == PackageFeed::PackagesRepo {
        let packages_cache = cache.packages.get_or_insert_default();
        match fetch_releases_list_cached(PACKAGES, base, RELEASES_PER_PAGE, packages_cache) {
            Ok(releases) => {
                // Keep the embedded UI tag for version comparisons and rollback records.
                let found = select_latest_package_tag(releases, asset);
                if found.is_some() {
                    if selection.next_asset_source(feed, AssetLookupOutcome::Found)
                        == NextAssetAction::UseResult
                    {
                        found
                    } else {
                        None
                    }
                } else if selection.next_asset_source(feed, AssetLookupOutcome::NotFound)
                    != NextAssetAction::FallbackLegacyUi
                {
                    return Err(ApiError {
                        message: format!("No published package for {asset}"),
                        retry_after: None,
                        rate_limited: false,
                    });
                } else {
                    None
                }
            }
            Err(err) => {
                let _ = selection.next_asset_source(feed, AssetLookupOutcome::TransientError);
                return Err(err);
            }
        }
    } else {
        None
    };
    match fetch_releases_list_cached(REPO, base, RELEASES_PER_PAGE, cache) {
        Ok(releases) => {
            let ui_tag = select_latest_ui_tag(releases, asset);
            if let Some(tag) = merge_feed_tags(pkg_tag, ui_tag) {
                Ok(AssetLookup { tag, degraded: None })
            } else {
                latest_ui_fallback(base)
                    .map(|tag| AssetLookup { tag, degraded: None })
                    .map_err(|message| ApiError {
                        message,
                        retry_after: None,
                        rate_limited: false,
                    })
            }
        }
        Err(api_err) => {
            if let Some(tag) = pkg_tag {
                Ok(AssetLookup { tag, degraded: Some(api_err) })
            } else {
                log::debug!("releases API lookup failed ({}); falling back to /releases/latest", api_err.message);
                match latest_ui_fallback(base) {
                    Ok(tag) => Ok(AssetLookup { tag, degraded: Some(api_err) }),
                    Err(_) => Err(api_err),
                }
            }
        }
    }
}

/// Resolves the newest non-draft, non-prerelease release containing `asset` (supporting both
/// `hexu-ui-v*` and `v*-hexu-*` tags), falling back to `/releases/latest` if the API is unavailable.
#[allow(dead_code)]
pub fn latest_tag_for_asset(base: &str, asset: &str) -> Result<String> {
    let mut cache = ApiCache::default();
    lookup_tag_for_asset(base, asset, &mut cache)
        .map(|found| found.tag)
        .map_err(|err| err.message)
}

/// Prefer the independent CLI track. macOS builds can still be on a combined release.
pub(crate) fn latest_cli(base: &str, assets: &[&'static str]) -> Result<(String, &'static str)> {
    let releases = fetch_releases_list(base, 100)?;
    let matched: Vec<(&ApiRelease, &'static str)> = releases
        .iter()
        .filter_map(|release| {
            let &asset = assets
                .iter()
                .find(|&&name| release.assets.iter().any(|a| a.name == name))?;
            let dedicated = release.tag_name.starts_with("hexu-v");
            if !dedicated
                && !(asset.starts_with("hexu-darwin-")
                    && is_combined_hexu_tag(&release.tag_name))
            {
                return None;
            }
            Some((release, asset))
        })
        .collect();
    let candidates: Vec<ReleaseCandidate<'_>> = matched
        .iter()
        .map(|(release, _)| ReleaseCandidate {
            tag: &release.tag_name,
            draft: release.draft,
            prerelease: release.prerelease,
            has_required_asset: true,
        })
        .collect();
    let best_tag = crate::core_services::updates_selection()
        .select_release(&candidates, ReleaseChannel::Stable)
        .ok_or_else(|| "No compatible hexu release found.".to_owned())?;
    let &(_, asset) = matched
        .iter()
        .find(|(release, _)| release.tag_name == best_tag)
        .ok_or_else(|| "No compatible hexu release found.".to_owned())?;
    Ok((best_tag.to_owned(), asset))
}

fn release_candidate(tag: &str) -> ReleaseCandidate<'_> {
    ReleaseCandidate {
        tag,
        draft: false,
        prerelease: false,
        has_required_asset: true,
    }
}

fn is_combined_hexu_tag(tag: &str) -> bool {
    tag.starts_with('v') && tag.contains("-hexu-")
}

fn same_release_rank(a: &str, b: &str) -> bool {
    let canonical = |s: &str| {
        s.starts_with("hexu-v") || s.starts_with("hexu-ui-v") || s.starts_with("hexu-server-v")
    };
    if canonical(a) != canonical(b) {
        return false;
    }
    let mut ra = a.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(str::parse::<u64>);
    let mut rb = b.split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).map(str::parse::<u64>);
    loop {
        match (ra.next(), rb.next()) {
            (Some(Ok(x)), Some(Ok(y))) if x == y => {}
            (None, None) => return true,
            _ => return false,
        }
    }
}

/// Compares two release tags for hexu-ui updates. Dedicated `hexu-ui-v*` tags (independent hexu-ui semver)
/// sort ahead of full `v*-hexu-*` tags so `v0.23.0-hexu-12 -> hexu-ui-v1.0.0 -> hexu-ui-v1.0.1` is
/// strictly monotonic and never collides with daemon release tags.
pub fn is_newer(tag: &str, than: &str) -> bool {
    if tag == than {
        return false;
    }
    let candidates = [release_candidate(tag), release_candidate(than)];
    if crate::core_services::updates_selection()
        .select_release(&candidates, ReleaseChannel::Stable)
        != Some(tag)
    {
        return false;
    }
    tag.as_bytes() > than.as_bytes() || !same_release_rank(tag, than)
}

fn is_version_newer(candidate: &str, baseline: &str) -> bool {
    crate::core_services::updates_selection()
        .select_release(&[release_candidate(baseline)], ReleaseChannel::Stable)
        .is_some()
        && is_newer(candidate, baseline)
}

/// Whether published release `tag` is strictly newer than a running build identified by
/// `own_tag` and `own_pkg_version` (`CARGO_PKG_VERSION`). When a combined `v*-hexu-*` build checks
/// a dedicated `hexu-ui-v*` tag, compare version numbers against `own_pkg_version` so a combined
/// build never replaces itself with the same or an older `hexu-ui-v*` release.
pub fn is_update_available(tag: &str, own_tag: &str, own_pkg_version: &str) -> bool {
    if is_combined_hexu_tag(own_tag)
        && let Some(tag_ver) = tag.strip_prefix("hexu-ui-v")
    {
        return is_version_newer(tag_ver, own_pkg_version);
    }
    is_newer(tag, own_tag)
}

/// Whether a running build identified by `own_tag` and `own_pkg_version` (`CARGO_PKG_VERSION`)
/// is strictly newer than `other_tag`.
pub fn is_build_newer(own_tag: &str, own_pkg_version: &str, other_tag: &str) -> bool {
    if is_combined_hexu_tag(own_tag)
        && let Some(other_ver) = other_tag.strip_prefix("hexu-ui-v")
    {
        return is_version_newer(own_pkg_version, other_ver)
            && crate::core_services::updates_selection()
                .select_release(&[release_candidate(own_pkg_version)], ReleaseChannel::Stable)
                .is_some();
    }
    is_newer(own_tag, other_tag)
}

/// Parses a 64-character SHA-256 hex digest from a single-asset `.sha256` file or a multi-entry
/// `SHA256SUMS` manifest (normalizing hex to lowercase and handling BOM, `*`, and `./` prefixes).
fn parse_checksum(text: &str, asset: &str, manifest: bool) -> Option<String> {
    let cleaned = text.trim_start_matches('\u{feff}');
    let is_sha256 = |s: &str| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit());
    for line in cleaned.lines() {
        let mut parts = line.split_whitespace();
        let Some(hex) = parts.next() else { continue };
        if !is_sha256(hex) {
            continue;
        }
        if manifest {
            let matches_asset = parts.next().is_some_and(|name| {
                name.trim_start_matches('*').trim_start_matches("./") == asset
            });
            if !matches_asset {
                continue;
            }
        }
        return Some(hex.to_ascii_lowercase());
    }
    None
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_expected_sha256_from(
    base: &str,
    tag: &str,
    asset: &str,
    feed: PackageFeed,
) -> std::result::Result<String, (AssetLookupOutcome, String)> {
    let meta = api_agent(base, 10);
    let root = download_root_for_feed(base, tag, feed);
    let url = format!("{root}/{asset}.sha256");
    let response = meta
        .get(&url)
        .call()
        .map_err(|err| (AssetLookupOutcome::TransientError, failed(&url)(err)))?;
    let status = response.status().as_u16();
    if status == 404 {
        let sums_url = format!("{root}/SHA256SUMS");
        let sums_resp = meta
            .get(&sums_url)
            .call()
            .map_err(|err| (AssetLookupOutcome::TransientError, failed(&sums_url)(err)))?;
        let sums_status = sums_resp.status().as_u16();
        if sums_status == 404 {
            return Err((AssetLookupOutcome::NotFound, format!("{url}: HTTP {status}")));
        }
        if sums_status >= 400 {
            return Err((
                AssetLookupOutcome::TransientError,
                format!("{url}: HTTP {status}"),
            ));
        }
        let mut text = String::new();
        sums_resp
            .into_body()
            .into_with_config()
            .limit(1 << 16)
            .reader()
            .read_to_string(&mut text)
            .map_err(|err| (AssetLookupOutcome::TransientError, failed(&sums_url)(err)))?;
        return parse_checksum(&text, asset, true).ok_or_else(|| {
            (
                AssetLookupOutcome::IntegrityError,
                format!("{sums_url}: missing valid SHA-256 sum for {asset}"),
            )
        });
    }
    if status >= 400 {
        return Err((
            AssetLookupOutcome::TransientError,
            format!("{url}: HTTP {status}"),
        ));
    }
    let mut sum = String::new();
    response
        .into_body()
        .into_with_config()
        .limit(1024)
        .reader()
        .read_to_string(&mut sum)
        .map_err(|err| (AssetLookupOutcome::TransientError, failed(&url)(err)))?;
    parse_checksum(&sum, asset, false).ok_or_else(|| {
        (
            AssetLookupOutcome::IntegrityError,
            format!("{url}: invalid SHA-256 checksum for {asset}"),
        )
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch_expected_sha256_with_feed(base: &str, tag: &str, asset: &str) -> Result<(String, PackageFeed)> {
    let selection = crate::core_services::updates_selection();
    let feed = if tag.starts_with("hexu-ui-v") {
        selection.package_feed(asset)
    } else {
        PackageFeed::LegacyUiRepo
    };
    match fetch_expected_sha256_from(base, tag, asset, feed) {
        Ok(sum) => Ok((sum, feed)),
        Err((outcome, err)) => {
            if selection.next_asset_source(feed, outcome) == NextAssetAction::FallbackLegacyUi {
                fetch_expected_sha256_from(base, tag, asset, PackageFeed::LegacyUiRepo)
                    .map(|sum| (sum, PackageFeed::LegacyUiRepo))
                    .map_err(|(_, legacy_err)| legacy_err)
            } else {
                Err(err)
            }
        }
    }
}

/// Writes a file of the release `tag` to the new file `to`, compares it with its published sum,
/// and returns the verified SHA-256 hex digest.
#[cfg(target_arch = "wasm32")]
pub(crate) fn download(_base: &str, _tag: &str, _asset: &str, _to: &Path) -> Result<String> {
    Err("Release downloads are unavailable in the browser.".to_owned())
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn download(base: &str, tag: &str, asset: &str, to: &Path) -> Result<String> {
    // Fetch and validate the expected checksum before creating `to` or downloading the payload.
    let (expected, feed) = fetch_expected_sha256_with_feed(base, tag, asset)?;
    let _ = std::fs::remove_file(to);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::attributes(
        &mut options,
        win_attrs::FILE_ATTRIBUTE_HIDDEN | win_attrs::FILE_ATTRIBUTE_TEMPORARY,
    );
    let mut out = options.open(to).map_err(failed(to.display()))?;
    let url = format!("{}/{asset}", download_root_for_feed(base, tag, feed));
    let done = (|| {
        let response = agent(base, 10).get(&url).call().map_err(failed(&url))?;
        let mut body = response.into_body().into_with_config().limit(MAX_DOWNLOAD).reader();
        let (mut hash, mut buffer) = (Sha256::new(), vec![0; 1 << 16]);
        loop {
            let read = body.read(&mut buffer).map_err(failed(&url))?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            out.write_all(&buffer[..read]).map_err(failed(to.display()))?;
        }
        let found: String = hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        if expected != found {
            return Err(format!("{asset} does not match its SHA-256 sum"));
        }
        out.sync_all().map_err(failed(to.display()))?;
        Ok(found)
    })();
    if done.is_err() {
        drop(out);
        let _ = std::fs::remove_file(to);
    }
    done
}

/// The first 12 digits of the SHA-256 sum of `bytes`.
pub(crate) fn short_sum(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().take(6).map(|byte| format!("{byte:02x}")).collect()
}

/// Notes that `version` took the place of the release that was installed last for `program`.
pub(crate) fn note_return(program: &Path, version: &str) {
    #[cfg(target_os = "macos")]
    if let Some(prefix) = mac_hexu_prefix() {
        // The sum is that of a disk image, which this app no longer has.
        sync_mac_record(&prefix, program, version, "");
    }
    #[cfg(not(target_os = "macos"))]
    let _ = version;
    let Some(state) = state_dir().filter(|_| !cfg!(test)) else { return };
    let Ok(text) = std::fs::read(state.join(INSTALLED)) else { return };
    let mut installed: BTreeMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
    if installed.remove(program.to_string_lossy().as_ref()).is_some()
        && let Ok(text) = serde_json::to_vec(&installed)
        && let Err(error) = write_private(&state, INSTALLED, &text)
    {
        log::warn!("{INSTALLED}: {error}");
    }
}

/// Outcome of checking for a newer release of this hexu-ui package.
#[derive(Clone, Debug, PartialEq, Eq)]
enum CheckOutcome {
    UpToDate { tag: String },
    Available { tag: String },
    Installed { tag: String },
    Busy,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CheckError {
    message: String,
    retry_after: Option<Duration>,
    /// True when `tell(ReleaseStatus::Failed(_))` was already emitted during install.
    already_reported: bool,
}

/// Current state of standalone hexu-ui release checks, shown in Settings → Updates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum ReleaseStatus {
    #[default]
    Idle,
    Checking,
    Downloading(String),
    UpToDate { latest: String },
    Available { latest: String },
    Installed { latest: String },
    Failed(String),
}

impl ReleaseStatus {
    pub fn is_busy(&self) -> bool {
        matches!(self, Self::Checking | Self::Downloading(_))
    }
}

/// Checks for a new release and, when `install` is true, downloads and installs it. One that did not
/// start here stays available.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn check_with(
    package: &Package,
    base: &str,
    own: &str,
    own_pkg_version: &str,
    state: &Path,
    versions: Option<&Versions>,
    install: bool,
    tell: impl Fn(ReleaseStatus),
) -> Result<CheckOutcome> {
    let mut cache = ApiCache::default();
    check_with_cache(
        package,
        base,
        own,
        own_pkg_version,
        state,
        versions,
        install,
        &mut cache,
        false,
        tell,
    )
    .map_err(|err| err.message)
}

#[allow(clippy::too_many_arguments)]
fn check_with_cache(
    package: &Package,
    base: &str,
    own: &str,
    own_pkg_version: &str,
    state: &Path,
    versions: Option<&Versions>,
    install: bool,
    cache: &mut ApiCache,
    strict_track_fallback: bool,
    tell: impl Fn(ReleaseStatus),
) -> std::result::Result<CheckOutcome, CheckError> {
    let lookup = lookup_tag_for_asset(base, package.asset_name(), cache).map_err(|err| CheckError {
        message: err.message,
        retry_after: err.retry_after,
        already_reported: false,
    })?;
    let tag = lookup.tag;
    if !is_update_available(&tag, own, own_pkg_version) {
        // When running a dedicated `hexu-ui-v*` build, a degraded fallback to `/releases/latest`
        // pointing at a full `v*` tag cannot prove no newer `hexu-ui-v*` exists.
        if strict_track_fallback
            && let Some(api_err) = lookup.degraded
            && own.starts_with("hexu-ui-v")
            && !tag.starts_with("hexu-ui-v")
        {
            return Err(CheckError {
                message: api_err.message,
                retry_after: api_err.retry_after,
                already_reported: false,
            });
        }
        return Ok(CheckOutcome::UpToDate { tag });
    }
    let text = std::fs::read(state.join(INSTALLED)).unwrap_or_default();
    let mut installed: BTreeMap<String, String> = serde_json::from_slice(&text).unwrap_or_default();
    // A build that calls itself older than its release would otherwise be installed at each start.
    if installed.get(&package.key()) == Some(&tag) {
        return Ok(CheckOutcome::UpToDate { tag });
    }
    let is_skipped = versions.and_then(Versions::skipped).is_some_and(|skipped| skipped.tag == tag);
    if !install || is_skipped {
        return Ok(CheckOutcome::Available { tag });
    }
    let fail = |message: String| CheckError { message, retry_after: None, already_reported: false };
    std::fs::create_dir_all(state).map_err(failed(state.display())).map_err(&fail)?;
    let mut lock_opts = File::options();
    lock_opts.create(true).truncate(false).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut lock_opts, 0o600);
    let lock = lock_opts.open(state.join(LOCK));
    let lock = lock.map_err(failed(LOCK)).map_err(&fail)?;
    if lock.try_lock().is_err() {
        return Ok(CheckOutcome::Busy); // another window is at it, and this one will see the new build
    }
    // Re-read after acquiring the lock in case another window just finished installing `tag`.
    let text = std::fs::read(state.join(INSTALLED)).unwrap_or_default();
    installed = serde_json::from_slice(&text).unwrap_or_default();
    if installed.get(&package.key()) == Some(&tag) {
        return Ok(CheckOutcome::UpToDate { tag });
    }
    tell(ReleaseStatus::Downloading(tag.clone()));
    let is_expected = std::cell::Cell::new(false);
    let keep = || {
        let Some(versions) = versions else { return Ok(()) };
        is_expected.set(true);
        let present = if own.is_empty() { release_tag().unwrap_or("") } else { own };
        versions.expect(&tag, present).map_err(failed("the present version could not be kept"))
    };
    let done = package.install(base, &tag, keep);
    if let Err(error) = done {
        if let Some(versions) = versions.filter(|_| is_expected.get()) {
            versions.forget();
        }
        let message = format!("{tag} is available, but was not installed: {error}");
        tell(ReleaseStatus::Failed(message.clone()));
        return Err(CheckError { message, retry_after: None, already_reported: true });
    }
    log::info!("installed {tag}");
    installed.insert(package.key(), tag.clone());
    let text = serde_json::to_vec(&installed).map_err(failed(INSTALLED)).map_err(&fail)?;
    write_private(state, INSTALLED, &text).map_err(failed(INSTALLED)).map_err(&fail)?;
    Ok(CheckOutcome::Installed { tag })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Wake {
    Auto = 0,
    ManualCheck = 1,
    ManualInstall = 2,
}

#[derive(Default)]
struct WakeState {
    pending: Option<(Wake, u64)>,
    stopped: bool,
}

struct WakeHub {
    state: Mutex<WakeState>,
    cvar: Condvar,
}

impl WakeHub {
    fn new() -> Self {
        Self {
            state: Mutex::new(WakeState::default()),
            cvar: Condvar::new(),
        }
    }

    fn request(&self, wake: Wake, seq: u64) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.pending = Some(match guard.pending {
            Some((prev, prev_seq)) => (prev.max(wake), prev_seq.max(seq)),
            None => (wake, seq),
        });
        self.cvar.notify_one();
    }

    fn wait_next(&self, timeout: Duration) -> Option<(Wake, u64)> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let deadline = Instant::now() + timeout;
        loop {
            if guard.stopped {
                return None;
            }
            if let Some(item) = guard.pending.take() {
                return Some(item);
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Some((Wake::Auto, 0));
            }
            let (next, _) = self
                .cvar
                .wait_timeout(guard, remaining)
                .unwrap_or_else(|e| e.into_inner());
            guard = next;
        }
    }

    fn stop(&self) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.stopped = true;
        self.cvar.notify_one();
    }
}

/// Computes the next wait duration after a failed background check, honoring any server-supplied
/// `Retry-After` / `X-RateLimit-Reset` delay and backing off exponentially up to [`INTERVAL`].
fn backoff_delay(consecutive_failures: u32, retry_after: Option<Duration>) -> Duration {
    if let Some(delay) = retry_after {
        return delay.clamp(MIN_RETRY, INTERVAL);
    }
    let shift = consecutive_failures.saturating_sub(1).min(4);
    let secs = RETRY.as_secs().saturating_mul(1u64 << shift);
    Duration::from_secs(secs).min(INTERVAL)
}

/// Looks for new releases in the background, also when they are not to be installed.
pub struct Releases {
    is_on: Arc<AtomicBool>,
    alive: Arc<AtomicBool>,
    wake: Arc<WakeHub>,
    updates: Receiver<(u64, ReleaseStatus)>,
    next_seq: u64,
    min_seq: u64,
    /// Detailed status of release checks and downloads.
    pub status: ReleaseStatus,
}

impl Drop for Releases {
    fn drop(&mut self) {
        self.wake.stop();
    }
}

fn watch_own_tag(tag: Option<&'static str>, stand_in: Option<&str>, scripted: bool) -> Option<&'static str> {
    if scripted {
        return None;
    }
    tag.filter(|tag| !tag.is_empty() && stand_in.is_none())
        .or_else(|| stand_in.is_some().then_some("v0"))
}

impl Releases {
    /// Returns `None` for a build that does not update itself. `found` is told of each installed
    /// release.
    pub fn watch(is_on: bool, found: Sender<Found>, ctx: &egui::Context) -> Option<Self> {
        let stand_in = std::env::var(STAND_IN).ok();
        let scripted = cfg!(feature = "bench") && std::env::var_os("HEXU_UI_SCRIPT").is_some();
        let own = watch_own_tag(TAG, stand_in.as_deref(), scripted)?;
        let base = stand_in.unwrap_or_else(|| "https://github.com".into());
        let (package, state) = (Package::of_this_process()?, state_dir()?);
        Self::watch_with_config(package, base, own, state, is_on, FIRST_CHECK, found, ctx)
    }

    #[allow(clippy::too_many_arguments)]
    fn watch_with_config(
        package: Package,
        base: String,
        own: &'static str,
        state: PathBuf,
        is_on: bool,
        first_check: Duration,
        found: Sender<Found>,
        ctx: &egui::Context,
    ) -> Option<Self> {
        let is_on = Arc::new(AtomicBool::new(is_on));
        let alive = Arc::new(AtomicBool::new(true));
        let wake = Arc::new(WakeHub::new());
        let (tx, updates) = crossbeam_channel::unbounded();
        let (on, worker_alive, hub, ctx) = (is_on.clone(), alive.clone(), wake.clone(), ctx.clone());
        let work = move || {
            struct AliveGuard(Arc<AtomicBool>);
            impl Drop for AliveGuard {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::Release);
                }
            }
            let _alive = AliveGuard(worker_alive);
            crate::perf::make_thread_idle();
            #[cfg(windows)]
            if let Package::File { path, .. } = &package {
                // Clean up previous `.old` files right after startup (retrying briefly for AV locks).
                if let Err(err) = recover_and_cleanup_windows(path, &state) {
                    log::warn!("Could not recover or clean up {}: {err}", path.display());
                }
            }
            let mut wait = first_check;
            let mut failures = 0u32;
            let mut cache = ApiCache::default();
            let mut last_status = ReleaseStatus::Idle;
            while let Some((trigger, seq)) = hub.wait_next(wait) {
                #[cfg(windows)]
                if let Package::File { path, .. } = &package {
                    // Those that still run stay.
                    if let Err(err) = recover_and_cleanup_windows(path, &state) {
                        log::warn!("Could not recover or clean up {}: {err}", path.display());
                    }
                }
                let manual = trigger != Wake::Auto;
                let install = trigger == Wake::ManualInstall || on.load(Ordering::Relaxed);
                let versions = Versions::of_this_process();
                if trigger == Wake::ManualInstall
                    && let Some(versions) = &versions
                    && versions.skipped().is_some()
                {
                    versions.unskip();
                    let _ = found.send(Found::Skipped(None));
                }
                let emitted = std::cell::RefCell::new(last_status.clone());
                let tell = |status: ReleaseStatus| {
                    *emitted.borrow_mut() = status.clone();
                    let _ = tx.send((seq, status));
                    ctx.request_repaint();
                };
                if manual {
                    tell(ReleaseStatus::Checking);
                }
                match check_with_cache(
                    &package,
                    &base,
                    own,
                    env!("CARGO_PKG_VERSION"),
                    &state,
                    versions.as_ref(),
                    install,
                    &mut cache,
                    true,
                    &tell,
                ) {
                    Ok(CheckOutcome::Installed { tag }) => {
                        failures = 0;
                        wait = INTERVAL;
                        let _ = found.send(Found::Ready(Some(tag.clone())));
                        tell(ReleaseStatus::Installed { latest: tag });
                        ctx.request_repaint();
                    }
                    Ok(CheckOutcome::Available { tag }) => {
                        failures = 0;
                        wait = INTERVAL;
                        tell(ReleaseStatus::Available { latest: tag });
                    }
                    Ok(CheckOutcome::UpToDate { tag }) => {
                        failures = 0;
                        wait = INTERVAL;
                        let had_stale = matches!(
                            last_status,
                            ReleaseStatus::Failed(_)
                                | ReleaseStatus::Available { .. }
                                | ReleaseStatus::Downloading(_)
                                | ReleaseStatus::Checking
                        );
                        if manual || had_stale {
                            tell(ReleaseStatus::UpToDate { latest: tag });
                        }
                    }
                    Ok(CheckOutcome::Busy) => {
                        wait = INTERVAL;
                        if manual {
                            tell(ReleaseStatus::Idle);
                        }
                    }
                    Err(error) => {
                        log::warn!("no update: {}", error.message);
                        failures = failures.saturating_add(1);
                        wait = backoff_delay(failures, error.retry_after);
                        if manual && !error.already_reported {
                            tell(ReleaseStatus::Failed(error.message));
                        }
                    }
                }
                last_status = emitted.into_inner();
            }
        };
        std::thread::Builder::new().name("hexu-ui-releases".into()).spawn(work).ok()?;
        Some(Self {
            is_on,
            alive,
            wake,
            updates,
            next_seq: 0,
            min_seq: 0,
            status: ReleaseStatus::Idle,
        })
    }

    /// Triggers an immediate check on the background worker without waiting 6 hours.
    pub fn check_now(&mut self) {
        if self.status.is_busy() {
            return;
        }
        if !self.alive.load(Ordering::Acquire) {
            self.status = ReleaseStatus::Failed("Background update checker is not running".into());
            return;
        }
        self.next_seq += 1;
        self.min_seq = self.next_seq;
        self.status = ReleaseStatus::Checking;
        self.wake.request(Wake::ManualCheck, self.next_seq);
    }

    /// Downloads and installs the latest release immediately, even if automatic downloads are off.
    pub fn install_now(&mut self) {
        if self.status.is_busy() {
            return;
        }
        if !self.alive.load(Ordering::Acquire) {
            self.status = ReleaseStatus::Failed("Background update checker is not running".into());
            return;
        }
        self.next_seq += 1;
        self.min_seq = self.next_seq;
        self.status = ReleaseStatus::Checking;
        self.wake.request(Wake::ManualInstall, self.next_seq);
    }

    /// Takes the setting, which looks for a release at once when it was turned on, and the latest status.
    pub fn poll(&mut self, is_on: bool) {
        if !self.is_on.swap(is_on, Ordering::Relaxed) && is_on && self.alive.load(Ordering::Acquire) {
            self.wake.request(Wake::Auto, 0);
        }
        while let Ok((seq, status)) = self.updates.try_recv() {
            // Drop stale statuses from an earlier auto check that finished after a manual request.
            if seq < self.min_seq {
                continue;
            }
            if !status.is_busy() {
                self.min_seq = 0;
            }
            self.status = status;
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests;

#[cfg(all(test, unix))]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::fs::Permissions;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::Mutex;

    /// Serves one release with `files` (via both the releases API and `/releases/latest`),
    /// and lists the requests.
    pub(crate) fn serve(tag: &str, files: Vec<(String, Vec<u8>)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let assets: Vec<serde_json::Value> = if files.is_empty() {
            vec![serde_json::json!({ "name": "hexu-ui" })]
        } else {
            files.iter().map(|(name, _)| serde_json::json!({ "name": name })).collect()
        };
        let api_body = serde_json::json!([{
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": assets,
        }])
        .to_string()
        .into_bytes();
        serve_custom(tag, Some(api_body), files.into_iter().map(|(n, b)| (tag.to_owned(), n, b)).collect())
    }

    /// Serves custom `/releases/latest`, optional `/repos/{REPO}/releases` JSON (or 403 when None),
    /// and downloadable `(tag, asset, bytes)` entries.
    pub(crate) fn serve_custom(
        latest_tag: &str,
        api_json: Option<Vec<u8>>,
        files: Vec<(String, String, Vec<u8>)>,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (latest_tag, asked) = (latest_tag.to_owned(), seen.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.expect("a connection");
                let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                let line = lines.next().expect("a request").expect("text");
                let path = line.split(' ').nth(1).expect("a path").to_owned();
                while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
                let found = files
                    .iter()
                    .find(|(tag, name, _)| path == format!("/{REPO}/releases/download/{tag}/{name}"));
                let (head, body) = match found {
                    _ if path.starts_with(&format!("/repos/{REPO}/releases"))
                        || path.starts_with(&format!("/repos/{PACKAGES}/releases")) => match &api_json {
                        Some(json) => ("200 OK\r\nContent-Type: application/json".to_owned(), &json[..]),
                        None => ("403 Forbidden".to_owned(), &[][..]),
                    },
                    _ if path == format!("/{REPO}/releases/latest") => {
                        (format!("302 Found\r\nLocation: http://x/{REPO}/releases/tag/{latest_tag}"), &[][..])
                    }
                    Some((_, _, body)) => ("200 OK".to_owned(), &body[..]),
                    None => ("404 Not Found".to_owned(), &[][..]),
                };
                asked.lock().expect("the list").push(path);
                let length = body.len();
                let _ = write!(stream, "HTTP/1.1 {head}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n");
                let _ = stream.write_all(body);
            }
        });
        (base, seen)
    }

    fn sum(bytes: &[u8]) -> Vec<u8> {
        let hex: String = Sha256::digest(bytes).iter().map(|byte| format!("{byte:02x}")).collect();
        format!("{hex}  hexu-ui\n").into_bytes()
    }

    struct Folder(PathBuf);

    impl Folder {
        /// A folder with the old program in it.
        fn new(name: &str) -> (Self, Package) {
            let folder = std::env::temp_dir().join(format!("hexu-ui-releases-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            std::fs::create_dir(&folder).expect("a folder");
            let path = folder.join("app");
            std::fs::write(&path, "old").expect("the program");
            std::fs::set_permissions(&path, Permissions::from_mode(0o750)).expect("its mode");
            (Self(folder), Package::File { path, asset: "hexu-ui" })
        }

        fn program(&self) -> String {
            std::fs::read_to_string(self.0.join("app")).expect("the program")
        }

        /// Everything in the folder but the state.
        fn names(&self) -> Vec<String> {
            let names = std::fs::read_dir(&self.0).expect("the folder");
            let names = names.map(|entry| entry.expect("an entry").file_name().into_string().expect("text"));
            names.filter(|name| name != "state").collect()
        }
    }

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const NEW: &[u8] = b"#!/bin/sh\n[ \"$1\" = --version ]\n";

    #[test]
    fn a_new_release_replaces_the_program_once() {
        let (folder, package) = Folder::new("once");
        let (base, seen) = serve("v0.23.0-hexu-7", vec![("hexu-ui".into(), NEW.into()), ("hexu-ui.sha256".into(), sum(NEW))]);
        let state = folder.0.join("state");
        let notes = Mutex::new(Vec::new());
        let run_check = |own, install| {
            check_with(&package, &base, own, env!("CARGO_PKG_VERSION"), &state, None, install, |status| {
                notes.lock().expect("notes").push(status);
            })
        };
        assert_eq!(run_check("v0.23.0-hexu-7", true), Ok(CheckOutcome::UpToDate { tag: "v0.23.0-hexu-7".into() }));
        assert_eq!(folder.program(), "old", "the same release");
        // Check-only reports availability without downloading or overwriting.
        assert_eq!(run_check("v0.23.0-hexu-6", false), Ok(CheckOutcome::Available { tag: "v0.23.0-hexu-7".into() }));
        assert_eq!(folder.program(), "old", "check-only leaves the file untouched");
        // Install downloads and swaps the executable.
        assert_eq!(run_check("v0.23.0-hexu-6", true), Ok(CheckOutcome::Installed { tag: "v0.23.0-hexu-7".into() }));
        assert_eq!(folder.program().as_bytes(), NEW);
        let mode = std::fs::metadata(folder.0.join("app")).expect("the program").permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
        assert_eq!(folder.names(), ["app"]);
        assert_eq!(*notes.lock().expect("notes"), [ReleaseStatus::Downloading("v0.23.0-hexu-7".to_owned())]);
        assert_eq!(run_check("v0.23.0-hexu-6", true), Ok(CheckOutcome::UpToDate { tag: "v0.23.0-hexu-7".into() }));
        let downloads = seen.lock().expect("the list").iter().filter(|path| path.ends_with("/hexu-ui")).count();
        assert_eq!(downloads, 1);
    }

    #[test]
    fn a_bad_download_changes_nothing() {
        let broken = b"#!/bin/sh\nexit 1\n";
        for (name, files, why) in [
            ("sum", vec![("hexu-ui".into(), NEW.into()), ("hexu-ui.sha256".into(), sum(b"other"))], "SHA-256"),
            ("start", vec![("hexu-ui".into(), broken.into()), ("hexu-ui.sha256".into(), sum(broken))], "does not start"),
            ("missing", vec![("hexu-ui".into(), NEW.into())], "404"),
        ] {
            let (folder, package) = Folder::new(name);
            let (base, _) = serve("v9", files);
            let notes = Mutex::new(Vec::new());
            let state = folder.0.join("state");
            let done = check_with(&package, &base, "v1", env!("CARGO_PKG_VERSION"), &state, None, true, |status| {
                notes.lock().expect("notes").push(status);
            });
            assert!(done.as_ref().is_err_and(|error| error.contains(why)), "{name}: {done:?}");
            assert_eq!(folder.program(), "old", "{name}");
            assert_eq!(folder.names(), ["app"], "{name}");
            let notes = notes.into_inner().expect("notes");
            let Some(ReleaseStatus::Failed(last)) = notes.last() else { panic!("{notes:?}") };
            assert!(last.starts_with("v9 is available") && last.contains(why), "{last}");
        }
    }

    #[test]
    fn a_release_that_did_not_start_here_stays_available() {
        let (folder, package) = Folder::new("skipped");
        let files = vec![("hexu-ui".into(), NEW.into()), ("hexu-ui.sha256".into(), sum(NEW))];
        let (base, seen) = serve("hexu-ui-v1.1.0", files);
        let state = folder.0.join("state");
        let versions = Versions::for_test(state.join("versions"), folder.0.join("app"));
        let check = || check_with(&package, &base, "hexu-ui-v1.0.0", env!("CARGO_PKG_VERSION"), &state, Some(&versions), true, |_| {});
        let tag = || "hexu-ui-v1.1.0".to_owned();
        versions.skip_for_test("hexu-ui-v1.1.0");
        assert_eq!(check(), Ok(CheckOutcome::Available { tag: tag() }));
        assert_eq!(folder.program(), "old");
        assert!(!seen.lock().expect("the list").iter().any(|path| path.ends_with("/hexu-ui")), "no download");

        // Asked for by hand it is installed, and the version before it is there to go back to.
        versions.unskip();
        assert_eq!(check(), Ok(CheckOutcome::Installed { tag: tag() }));
        assert_eq!(folder.program().as_bytes(), NEW);
        assert_eq!(versions.pending_tag(), Some(tag()));
        assert!(state.join("versions/hexu-ui-v1.0.0/app").is_file());
    }

    #[test]
    fn an_update_that_was_not_installed_is_not_pending() {
        let (folder, package) = Folder::new("not-pending");
        let broken = b"#!/bin/sh\nexit 1\n";
        let (base, _) = serve("hexu-ui-v1.1.0", vec![("hexu-ui".into(), broken.into()), ("hexu-ui.sha256".into(), sum(broken))]);
        let state = folder.0.join("state");
        let versions = Versions::for_test(state.join("versions"), folder.0.join("app"));
        check_with(&package, &base, "hexu-ui-v1.0.0", env!("CARGO_PKG_VERSION"), &state, Some(&versions), true, |_| {}).expect_err("a bad download");
        assert_eq!((folder.program().as_str(), versions.pending_tag()), ("old", None));
    }

    #[test]
    fn another_window_that_updates_is_left_alone() {
        let (folder, package) = Folder::new("lock");
        let (base, seen) = serve("v9", Vec::new());
        let state = folder.0.join("state");
        std::fs::create_dir(&state).expect("the state");
        let lock = File::create(state.join(LOCK)).expect("the lock");
        lock.lock().expect("locked");
        assert_eq!(check_with(&package, &base, "v1", env!("CARGO_PKG_VERSION"), &state, None, true, |_| panic!("no note")), Ok(CheckOutcome::Busy));
        assert_eq!(seen.lock().expect("the list").len(), 1);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn linux_package_classification_distinguishes_standalone_and_hexu_managed_appimages() {
        assert_eq!(
            Package::for_linux(false, Some(PathBuf::from("/home/me/Applications/hexu-ui.AppImage")), None),
            Some(Package::File {
                path: PathBuf::from("/home/me/Applications/hexu-ui.AppImage"),
                asset: "hexu-ui-linux-x64.AppImage",
            })
        );
        assert_eq!(
            Package::for_linux(
                false,
                Some(PathBuf::from("/home/me/.local/opt/hexu/paseo-1/hexu-ui.AppImage")),
                None,
            ),
            None
        );
        assert_eq!(
            Package::for_linux(false, None, Some(PathBuf::from("/home/me/.local/opt/hexu/paseo-1/hexu-ui"))),
            None
        );
        assert_eq!(
            Package::for_linux(false, None, Some(PathBuf::from("/home/me/bin/hexu-ui"))),
            Some(Package::File {
                path: PathBuf::from("/home/me/bin/hexu-ui"),
                asset: "hexu-ui-linux-x64",
            })
        );
        assert_eq!(Package::for_linux(true, None, None), Some(Package::Flatpak));
    }

    #[test]
    fn windows_package_classification_preserves_renamed_desktop_exe_and_skips_hexu_prefix() {
        for name in ["hexu-ui-windows-x64.exe", "hexu-ui.exe", "hexu.exe"] {
            let desktop_exe = PathBuf::from(format!("/Users/Alice/Desktop/{name}"));
            assert_eq!(
                Package::for_windows(Some(desktop_exe.clone())),
                Some(Package::File {
                    path: desktop_exe,
                    asset: "hexu-ui-windows-x64.exe",
                })
            );
        }
        assert_eq!(
            Package::for_windows(Some(PathBuf::from(
                "/Users/Alice/.local/opt/hexu/paseo-1/hexu-ui.exe"
            ))),
            None
        );
        assert_eq!(Package::for_windows(None), None);
    }

    #[test]
    fn renamed_standalone_exe_updates_in_place_and_keeps_desktop_clean() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-renamed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let desktop = root.join("Desktop");
        let state = root.join("LocalAppData/hexu-ui");
        std::fs::create_dir_all(&desktop).expect("desktop dir");
        let renamed = desktop.join("hexu-ui.exe");
        std::fs::write(&renamed, "old").expect("old exe");
        std::fs::set_permissions(&renamed, Permissions::from_mode(0o750)).expect("mode");

        let package = Package::for_windows(Some(renamed.clone())).expect("standalone package");
        assert_eq!(
            package,
            Package::File {
                path: renamed.clone(),
                asset: "hexu-ui-windows-x64.exe",
            }
        );
        let (base, _) = serve(
            "v0.23.0-hexu-10",
            vec![
                ("hexu-ui-windows-x64.exe".into(), NEW.into()),
                ("hexu-ui-windows-x64.exe.sha256".into(), sum(NEW)),
            ],
        );
        assert_eq!(
            check_with(&package, &base, "v0.23.0-hexu-9", env!("CARGO_PKG_VERSION"), &state, None, true, |_| {}),
            Ok(CheckOutcome::Installed { tag: "v0.23.0-hexu-10".into() })
        );
        assert_eq!(std::fs::read(&renamed).expect("updated exe"), NEW);
        let entries: Vec<String> = std::fs::read_dir(&desktop)
            .expect("desktop")
            .map(|e| e.expect("entry").file_name().into_string().expect("name"))
            .collect();
        assert_eq!(entries, ["hexu-ui.exe"], "Desktop must contain only the user's renamed executable");
        assert!(state.join(INSTALLED).exists(), "update state belongs in state_dir, not Desktop");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cleanup_old_retries_transient_av_locks_and_bounds_persistent_locks() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-cleanup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("folder");
        let exe = root.join("hexu-ui.exe");
        let old0 = root.join(".hexu-ui.exe.0.old");
        let old1 = root.join(".hexu-ui.exe.1.old");
        std::fs::write(&exe, "new").unwrap();
        std::fs::write(&old0, "old0").unwrap();
        std::fs::write(&old1, "old1").unwrap();

        let mut attempts = 0usize;
        cleanup_old_with(&exe, Duration::from_millis(200), Duration::from_millis(5), |path| {
            attempts += 1;
            if attempts <= 2 {
                return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "av scan"));
            }
            std::fs::remove_file(path)
        });
        assert!(!old0.exists() && !old1.exists(), "both .old files should be removed after transient lock");
        assert!(attempts >= 4);

        // Persistent lock must stop cleanly once max_wait elapses.
        std::fs::write(&old0, "still running").unwrap();
        let mut locked_tries = 0usize;
        cleanup_old_with(&exe, Duration::from_millis(20), Duration::from_millis(5), |_| {
            locked_tries += 1;
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "in use"))
        });
        assert!(old0.exists() && locked_tries >= 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_mac_update_notes_its_release_only_for_the_app_of_hexu() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-mac-record-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let record = root.join("opt/hexu/hexu-ui-macos.json");
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::write(&record, r#"{"tag":"v1","sha256":"s1","path":"/Applications/hexu.app"}"#).unwrap();
        let read = || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&record).unwrap()).unwrap();
        sync_mac_record(&root, Path::new("/Elsewhere/hexu.app"), "v2", "s2");
        assert_eq!(read()["tag"], "v1");
        sync_mac_record(&root, Path::new("/Applications/hexu.app"), "v2", "s2");
        assert_eq!(read(), serde_json::json!({"tag": "v2", "sha256": "s2", "path": "/Applications/hexu.app"}));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn tags_are_compared_by_their_numbers() {
        for (new, old) in [
            ("v0.23.0-hexu-10", "v0.23.0-hexu-6"),
            ("v0.23.0-hexu-2", "v0.23.0"),
            ("v0.23.1", "v0.23.0-hexu-6"),
            ("v0.23.0", "v0.22.4-14"),
            ("v0.0.1", "v0"),
            // Decoupled hexu-ui releases: full v0.23.0-hexu-12 -> hexu-ui-v1.0.0 -> hexu-ui-v1.0.1
            ("hexu-ui-v1.0.0", "v0.23.0-hexu-12"),
            ("hexu-ui-v1.0.1", "hexu-ui-v1.0.0"),
            ("hexu-ui-v1.0.0-1", "hexu-ui-v1.0.0"),
            ("hexu-ui-v0.23.2-1", "v0.23.0-hexu-12"),
            // Daemon tags never override dedicated hexu-ui-v* releases, even at the same semver.
            ("hexu-ui-v1.0.0", "v1.0.0-hexu-1"),
        ] {
            assert!(is_newer(new, old) && !is_newer(old, new), "{new} {old}");
        }
        assert!(!is_newer("v0.23.0-hexu-6", "v0.23.0-hexu-6"));
        assert!(!is_newer("hexu-ui-v1.0.0", "hexu-ui-v1.0.0"));
    }

    #[test]
    fn version_from_tag_strips_the_prefix_of_both_tracks() {
        assert_eq!(version_from_tag("hexu-ui-v1.0.0"), Some("1.0.0"));
        assert_eq!(version_from_tag("hexu-ui-v1.0.1"), Some("1.0.1"));
        assert_eq!(version_from_tag("v0.23.0-hexu-12"), Some("0.23.0-hexu-12"));
        assert_eq!(version_from_tag("v1.0.0"), Some("1.0.0"));
        assert_eq!(version_from_tag(""), None);
        assert_eq!(version_from_tag("hexu-ui-v"), None);
    }

    #[test]
    fn select_latest_ui_tag_handles_mixed_tracks_drafts_prereleases_and_missing_assets() {
        let releases = vec![
            ApiRelease {
                tag_name: "hexu-ui-v1.0.2".into(),
                draft: true,
                prerelease: false,
                assets: vec![ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() }],
            },
            ApiRelease {
                tag_name: "hexu-ui-v1.0.2-rc1".into(),
                draft: false,
                prerelease: true,
                assets: vec![ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() }],
            },
            ApiRelease {
                tag_name: "hexu-ui-v1.0.1".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() },
                    ApiAsset { name: "hexu-ui-windows-x64.exe".into() },
                ],
            },
            ApiRelease {
                tag_name: "v0.23.1-hexu-1".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    ApiAsset { name: "hexud-linux-x64".into() },
                    ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() },
                    ApiAsset { name: "hexu-ui-macos.dmg".into() },
                ],
            },
            ApiRelease {
                tag_name: "hexu-ui-v1.0.0".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() },
                    ApiAsset { name: "hexu-ui-macos.dmg".into() },
                ],
            },
            ApiRelease {
                tag_name: "v0.23.0-hexu-12".into(),
                draft: false,
                prerelease: false,
                assets: vec![
                    ApiAsset { name: "hexu-ui-linux-x64.AppImage".into() },
                    ApiAsset { name: "hexu-ui-macos.dmg".into() },
                    ApiAsset { name: "hexu-ui-windows-x64.exe".into() },
                ],
            },
        ];

        // Linux AppImage picks newest non-draft/non-prerelease hexu-ui-v1.0.1.
        assert_eq!(
            select_latest_ui_tag(&releases, "hexu-ui-linux-x64.AppImage").as_deref(),
            Some("hexu-ui-v1.0.1")
        );
        // macOS DMG is missing from hexu-ui-v1.0.1, so it picks hexu-ui-v1.0.0 over full v0.23.1-hexu-1.
        assert_eq!(
            select_latest_ui_tag(&releases, "hexu-ui-macos.dmg").as_deref(),
            Some("hexu-ui-v1.0.0")
        );
        // Before any hexu-ui-v* release exists, full v*-hexu-* releases still resolve cleanly.
        let full_only = vec![releases[3].clone(), releases[5].clone()];
        assert_eq!(
            select_latest_ui_tag(&full_only, "hexu-ui-linux-x64.AppImage").as_deref(),
            Some("v0.23.1-hexu-1")
        );
    }

    #[test]
    fn upgrades_across_make_latest_false_hexu_ui_releases_and_falls_back_on_api_error() {
        let (folder, package) = Folder::new("decoupled");
        let state = folder.0.join("state");
        let v100 = b"#!/bin/sh\n# 1.0.0\n[ \"$1\" = --version ]\n";
        let v101 = b"#!/bin/sh\n# 1.0.1\n[ \"$1\" = --version ]\n";

        // /releases/latest stays at v0.23.0-hexu-12 while hexu-ui-v1.0.0 is published with make_latest: false.
        let api_v100 = serde_json::json!([
            {
                "tag_name": "hexu-ui-v1.0.0",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
            },
            {
                "tag_name": "v0.23.0-hexu-12",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexud-linux-x64" }]
            }
        ])
        .to_string()
        .into_bytes();
        let (base_v100, _) = serve_custom(
            "v0.23.0-hexu-12",
            Some(api_v100),
            vec![
                ("hexu-ui-v1.0.0".into(), "hexu-ui".into(), v100.into()),
                ("hexu-ui-v1.0.0".into(), "hexu-ui.sha256".into(), sum(v100)),
            ],
        );
        assert_eq!(
            check_with(&package, &base_v100, "v0.23.0-hexu-12", "0.23.0", &state, None, true, |_| {}),
            Ok(CheckOutcome::Installed { tag: "hexu-ui-v1.0.0".into() })
        );
        assert_eq!(folder.program().as_bytes(), v100);

        // Next release hexu-ui-v1.0.1 upgrades cleanly from hexu-ui-v1.0.0.
        let api_v101 = serde_json::json!([
            {
                "tag_name": "hexu-ui-v1.0.1",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
            },
            {
                "tag_name": "hexu-ui-v1.0.0",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }]
            }
        ])
        .to_string()
        .into_bytes();
        let (base_v101, _) = serve_custom(
            "v0.23.0-hexu-12",
            Some(api_v101),
            vec![
                ("hexu-ui-v1.0.1".into(), "hexu-ui".into(), v101.into()),
                ("hexu-ui-v1.0.1".into(), "hexu-ui.sha256".into(), sum(v101)),
            ],
        );
        assert_eq!(
            check_with(&package, &base_v101, "hexu-ui-v1.0.0", env!("CARGO_PKG_VERSION"), &state, None, true, |_| {}),
            Ok(CheckOutcome::Installed { tag: "hexu-ui-v1.0.1".into() })
        );
        assert_eq!(folder.program().as_bytes(), v101);

        // When the releases API is rate-limited (403), latest_tag_for_asset falls back to /releases/latest
        // without downgrading an already-installed hexu-ui-v1.0.1 build.
        let (base_fallback, seen) = serve_custom("v0.23.0-hexu-12", None, Vec::new());
        assert_eq!(latest_tag_for_asset(&base_fallback, "hexu-ui"), Ok("v0.23.0-hexu-12".into()));
        assert_eq!(
            check_with(&package, &base_fallback, "hexu-ui-v1.0.1", env!("CARGO_PKG_VERSION"), &state, None, true, |_| {}),
            Ok(CheckOutcome::UpToDate { tag: "v0.23.0-hexu-12".into() })
        );
        assert!(
            seen.lock().expect("requests").iter().any(|p| p == &format!("/{REPO}/releases/latest")),
            "expected fallback to /releases/latest"
        );
    }

    #[test]
    fn scripted_session_disables_release_watch() {
        assert_eq!(watch_own_tag(Some("v0.23.2-hexu-8"), None, false), Some("v0.23.2-hexu-8"));
        assert_eq!(watch_own_tag(Some("v0.23.2-hexu-8"), None, true), None);
        assert_eq!(watch_own_tag(None, Some("http://127.0.0.1:9"), false), Some("v0"));
        assert_eq!(watch_own_tag(None, Some("http://127.0.0.1:9"), true), None);
        assert_eq!(watch_own_tag(Some(""), None, false), None);
        assert_eq!(watch_own_tag(None, None, false), None);
    }

    #[test]
    fn latest_tag_for_asset_finds_hexu_ui_release_beyond_first_20_and_rejects_cli_tags() {
        // Server honors ?per_page=N so we prove the client requests more than 20 releases.
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let mut all_releases = Vec::new();
        for n in 1..=25 {
            all_releases.push(serde_json::json!({
                "tag_name": format!("hexu-v1.0.{n}"),
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-linux-x64" }]
            }));
        }
        all_releases.push(serde_json::json!({
            "tag_name": "hexu-ui-v1.2.0",
            "draft": false,
            "prerelease": false,
            "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
        }));
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4) {
                let mut stream = stream.expect("a connection");
                let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                let line = lines.next().expect("a request").expect("text");
                let path = line.split(' ').nth(1).expect("a path").to_owned();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let (head, body) = if path.starts_with(&format!("/repos/{REPO}/releases")) {
                    let per_page = path
                        .split("per_page=")
                        .nth(1)
                        .and_then(|s| s.split('&').next())
                        .and_then(|s| s.parse::<usize>().ok())
                        .unwrap_or(30);
                    let slice = &all_releases[..all_releases.len().min(per_page)];
                    (
                        "200 OK\r\nContent-Type: application/json".to_owned(),
                        serde_json::to_vec(slice).unwrap(),
                    )
                } else {
                    (
                        format!("302 Found\r\nLocation: http://x/{REPO}/releases/tag/hexu-v1.0.25"),
                        Vec::new(),
                    )
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        assert_eq!(latest_tag_for_asset(&base, "hexu-ui"), Ok("hexu-ui-v1.2.0".into()));

        // When API is unavailable and /releases/latest points to a CLI-only hexu-v* release,
        // latest_tag_for_asset must reject it instead of treating it as a hexu-ui update.
        let (cli_latest_base, _) = serve_custom("hexu-v1.5.0", None, Vec::new());
        assert!(
            latest_tag_for_asset(&cli_latest_base, "hexu-ui").is_err(),
            "CLI hexu-v* tag must never be returned as a hexu release"
        );
    }

    #[test]
    fn download_accepts_uppercase_sha256_and_sha256sums_for_hexu_ui_and_cleans_up_on_bad_sum() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-dl-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let upper_hex: String = Sha256::digest(NEW).iter().map(|b| format!("{b:02X}")).collect();
        let (base_upper, _) = serve(
            "hexu-ui-v1.2.0",
            vec![
                ("hexu-ui".into(), NEW.into()),
                ("hexu-ui.sha256".into(), format!("\u{feff}{upper_hex}  hexu-ui\n").into_bytes()),
            ],
        );
        let dest_upper = root.join("upper");
        assert!(download(&base_upper, "hexu-ui-v1.2.0", "hexu-ui", &dest_upper).is_ok());
        assert_eq!(std::fs::read(&dest_upper).unwrap(), NEW);

        // SHA256SUMS fallback must work for hexu-ui-v* releases too (including ./ and * prefixes).
        let sums = format!("0000  other\n{upper_hex}  ./hexu-ui\n").into_bytes();
        let (base_sums, _) = serve(
            "hexu-ui-v1.2.1",
            vec![("hexu-ui".into(), NEW.into()), ("SHA256SUMS".into(), sums)],
        );
        let dest_sums = root.join("sums");
        assert!(download(&base_sums, "hexu-ui-v1.2.1", "hexu-ui", &dest_sums).is_ok());
        assert_eq!(std::fs::read(&dest_sums).unwrap(), NEW);

        // Malformed checksum must fail before downloading the binary and leave no partial file.
        let (base_bad, seen) = serve(
            "hexu-ui-v1.2.2",
            vec![
                ("hexu-ui".into(), NEW.into()),
                ("hexu-ui.sha256".into(), b"<html>error</html>".to_vec()),
            ],
        );
        let dest_bad = root.join("bad");
        assert!(download(&base_bad, "hexu-ui-v1.2.2", "hexu-ui", &dest_bad).is_err());
        assert!(!dest_bad.exists(), "failed download must not leave a stray file");
        assert!(
            !seen.lock().unwrap().iter().any(|p| p.ends_with("/hexu-ui")),
            "must not download binary when checksum is invalid"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    #[test]
    fn symlink_into_hexu_prefix_is_hexu_managed_and_standalone_symlink_preserves_link() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-sym-audit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let opt = root.join("opt/hexu");
        let rel = opt.join("paseo-1");
        let bin = root.join("bin");
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::create_dir_all(&bin).unwrap();
        let hexu_appimage = rel.join("hexu-ui.AppImage");
        std::fs::write(&hexu_appimage, "hexu-img").unwrap();
        let current = opt.join("current");
        std::os::unix::fs::symlink(&rel, &current).unwrap();
        let bin_link = bin.join("hexu-ui");
        std::os::unix::fs::symlink(current.join("hexu-ui.AppImage"), &bin_link).unwrap();

        assert!(is_in_hexu_prefix(&bin_link), "symlink pointing into opt/hexu must be hexu-managed");
        assert_eq!(Package::for_linux(false, Some(bin_link), None), None);

        // Standalone symlink outside opt/hexu must resolve to real target so update preserves link.
        let store = root.join("store");
        std::fs::create_dir_all(&store).unwrap();
        let real_app = store.join("hexu-ui.AppImage");
        std::fs::write(&real_app, "old").unwrap();
        std::fs::set_permissions(&real_app, Permissions::from_mode(0o750)).unwrap();
        let standalone_link = bin.join("my-hexu-ui.AppImage");
        std::os::unix::fs::symlink(&real_app, &standalone_link).unwrap();

        let pkg = Package::for_linux(false, Some(standalone_link.clone()), None).expect("standalone");
        assert_eq!(
            pkg,
            Package::File {
                path: real_app.canonicalize().unwrap(),
                asset: "hexu-ui-linux-x64.AppImage",
            }
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn retry_delay_from_headers_and_exponential_backoff() {
        assert_eq!(
            retry_delay_from_headers(Some("120"), None, None, 1000),
            Some(Duration::from_secs(120))
        );
        assert_eq!(
            retry_delay_from_headers(None, Some("0"), Some("1600"), 1000),
            Some(Duration::from_secs(600))
        );
        // Non-zero remaining does not use X-RateLimit-Reset.
        assert_eq!(
            retry_delay_from_headers(None, Some("5"), Some("1600"), 1000),
            None
        );
        // RFC 2822 HTTP-date Retry-After.
        let now_ts = jiff::fmt::rfc2822::parse("Thu, 31 Dec 2026 10:00:00 GMT")
            .unwrap()
            .timestamp()
            .as_second() as u64;
        assert_eq!(
            retry_delay_from_headers(Some("Thu, 31 Dec 2026 10:05:00 GMT"), None, None, now_ts),
            Some(Duration::from_secs(300))
        );

        // Exponential backoff doubles from RETRY and caps at INTERVAL, while Retry-After clamps to [MIN_RETRY, INTERVAL].
        assert_eq!(backoff_delay(1, None), RETRY);
        assert_eq!(backoff_delay(2, None), RETRY * 2);
        assert_eq!(backoff_delay(3, None), RETRY * 4);
        assert_eq!(backoff_delay(10, None), INTERVAL);
        assert_eq!(backoff_delay(1, Some(Duration::from_secs(5))), MIN_RETRY);
        assert_eq!(backoff_delay(1, Some(Duration::from_secs(300))), Duration::from_secs(300));
        assert_eq!(backoff_delay(1, Some(Duration::from_secs(999_999))), INTERVAL);
    }

    #[test]
    fn appimage_lookup_ignores_installer_and_preview_releases() {
        let asset = "hexu-ui-linux-x64.AppImage";
        let body = serde_json::json!([
            {"tag_name": "hexu-installer-v9.0.0", "draft": false, "prerelease": false, "assets": [{"name": asset}]},
            {"tag_name": "hexu-packages-v3.0.0", "draft": false, "prerelease": true, "assets": [{"name": asset}]},
            {"tag_name": "hexu-packages-v1.2.3-2", "draft": false, "prerelease": false, "assets": [{"name": asset}]}
        ]);
        let (base, seen) = serve_custom("hexu-installer-v9.0.0", Some(body.to_string().into_bytes()), vec![]);
        assert_eq!(latest_tag_for_asset(&base, asset).unwrap(), "hexu-ui-v1.2.3-2");
        assert!(seen.lock().unwrap()[0].starts_with("/repos/hexuai/hexu/releases?"));
    }

    #[test]
    fn lookup_tag_for_asset_merges_packages_and_ui_feeds_so_newer_ui_beats_stale_packages() {
        let asset = "hexu-ui-linux-x64.AppImage";
        let serve_feeds = |pkg_json: serde_json::Value, ui_json: serde_json::Value| {
            let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
            let base = format!("http://{}", listener.local_addr().expect("an address"));
            let pkg_body = pkg_json.to_string().into_bytes();
            let ui_body = ui_json.to_string().into_bytes();
            std::thread::spawn(move || {
                for stream in listener.incoming().take(4) {
                    let mut stream = stream.expect("a connection");
                    let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                    let line = lines.next().expect("req").expect("text");
                    let path = line.split(' ').nth(1).expect("path").to_owned();
                    while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                    let body = if path.starts_with(&format!("/repos/{PACKAGES}/releases")) {
                        &pkg_body[..]
                    } else if path.starts_with(&format!("/repos/{REPO}/releases")) {
                        &ui_body[..]
                    } else {
                        &[][..]
                    };
                    let _ = write!(
                        stream,
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(body);
                }
            });
            base
        };

        // Strictly newer hexu-ui-v* in UI_REPO must beat a stale hexu-packages-v* in PACKAGES_REPO.
        let base_ui_newer = serve_feeds(
            serde_json::json!([
                {"tag_name": "hexu-packages-v1.1.18", "draft": false, "prerelease": false, "assets": [{"name": asset}]}
            ]),
            serde_json::json!([
                {"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": asset}]}
            ]),
        );
        assert_eq!(latest_tag_for_asset(&base_ui_newer, asset).unwrap(), "hexu-ui-v1.2.0");

        // Strictly newer hexu-packages-v* in PACKAGES_REPO still beats an older hexu-ui-v* in UI_REPO.
        let base_pkg_newer = serve_feeds(
            serde_json::json!([
                {"tag_name": "hexu-packages-v1.3.0", "draft": false, "prerelease": false, "assets": [{"name": asset}]}
            ]),
            serde_json::json!([
                {"tag_name": "hexu-ui-v1.2.0", "draft": false, "prerelease": false, "assets": [{"name": asset}]}
            ]),
        );
        assert_eq!(latest_tag_for_asset(&base_pkg_newer, asset).unwrap(), "hexu-ui-v1.3.0");
    }

    #[test]
    fn packaged_downloads_follow_the_matching_distribution_tag() {
        for asset in ["hexu-ui-linux-x64.AppImage", "hexu-ui-linux-x64.flatpak", "hexu-ui-macos.dmg"] {
            assert_eq!(download_root("https://github.com", "hexu-ui-v1.2.3-2", asset),
                "https://github.com/hexuai/hexu/releases/download/hexu-packages-v1.2.3-2");
        }
        assert_eq!(download_root("https://github.com", "hexu-ui-v1.2.3", "hexu-ui-linux-x64"),
            "https://github.com/hexuai/hexu-ui/releases/download/hexu-ui-v1.2.3");
    }

    #[test]
    fn fetch_releases_list_cached_uses_etag_and_surfaces_rate_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let saw_if_none_match = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
        let seen_hdr = saw_if_none_match.clone();
        let body_json = serde_json::json!([{
            "tag_name": "hexu-ui-v1.3.0",
            "draft": false,
            "prerelease": false,
            "assets": [{ "name": "hexu-ui" }]
        }])
        .to_string();
        std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().take(4).enumerate() {
                let mut stream = stream.expect("a connection");
                let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                let _req = lines.next().expect("req").expect("text");
                let mut inm = None;
                while let Some(Ok(line)) = lines.next() {
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':')
                        && k.eq_ignore_ascii_case("if-none-match")
                    {
                        inm = Some(v.trim().to_owned());
                    }
                }
                seen_hdr.lock().unwrap().push(inm);
                let (head, body) = match idx {
                    0 => ("200 OK\r\nContent-Type: application/json\r\nETag: \"v130\"".to_owned(), body_json.as_bytes()),
                    1 => ("304 Not Modified\r\nETag: \"v130\"".to_owned(), &[][..]),
                    2 => ("429 Too Many Requests\r\nRetry-After: 180".to_owned(), &[][..]),
                    _ => ("403 Forbidden\r\nX-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: 4102444800".to_owned(), &[][..]),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            }
        });

        let mut cache = ApiCache::default();
        let first = fetch_releases_list_cached(REPO, &base, 100, &mut cache).expect("first 200");
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].tag_name, "hexu-ui-v1.3.0");
        assert_eq!(cache.etag.as_deref(), Some("\"v130\""));

        // Second request sends If-None-Match and reuses cached releases on 304 Not Modified.
        let second = fetch_releases_list_cached(REPO, &base, 100, &mut cache).expect("304 cached");
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].tag_name, "hexu-ui-v1.3.0");

        // Third request returns 429 with Retry-After.
        let err_429 = fetch_releases_list_cached(REPO, &base, 100, &mut cache).unwrap_err();
        assert!(err_429.rate_limited);
        assert_eq!(err_429.retry_after, Some(Duration::from_secs(180)));
        assert!(err_429.message.contains("rate limit"), "{}", err_429.message);

        // Fourth request returns 403 with X-RateLimit-Remaining: 0 and X-RateLimit-Reset.
        let err_403 = fetch_releases_list_cached(REPO, &base, 100, &mut cache).unwrap_err();
        assert!(err_403.rate_limited);
        assert!(err_403.retry_after.is_some());

        let headers = saw_if_none_match.lock().unwrap();
        assert_eq!(headers[0], None);
        assert_eq!(headers[1].as_deref(), Some("\"v130\""));
    }

    #[test]
    fn strict_track_fallback_surfaces_rate_limit_instead_of_false_up_to_date() {
        let (folder, package) = Folder::new("strict-rate-limit");
        let state = folder.0.join("state");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.expect("a connection");
                let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                let line = lines.next().expect("req").expect("text");
                let path = line.split(' ').nth(1).expect("path").to_owned();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let head = if path.starts_with(&format!("/repos/{REPO}/releases")) {
                    "429 Too Many Requests\r\nRetry-After: 240".to_owned()
                } else {
                    format!("302 Found\r\nLocation: http://x/{REPO}/releases/tag/v0.23.2-hexu-9")
                };
                let _ = write!(stream, "HTTP/1.1 {head}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });
        let mut cache = ApiCache::default();
        let err = check_with_cache(
            &package,
            &base,
            "hexu-ui-v1.1.11",
            env!("CARGO_PKG_VERSION"),
            &state,
            None,
            false,
            &mut cache,
            true,
            |_| {},
        )
        .unwrap_err();
        assert_eq!(err.retry_after, Some(Duration::from_secs(240)));
        assert!(err.message.contains("rate limit"), "{}", err.message);
    }

    #[test]
    fn releases_worker_clears_stale_failure_bypasses_backoff_and_guards_dead_worker() {
        let (folder, package) = Folder::new("worker-lifecycle");
        let state = folder.0.join("state");
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("an address"));
        let mode = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let srv_mode = mode.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(10) {
                let mut stream = stream.expect("a connection");
                let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
                let line = lines.next().expect("req").expect("text");
                let path = line.split(' ').nth(1).expect("path").to_owned();
                while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
                let step = srv_mode.load(Ordering::SeqCst);
                let (head, body) = match step {
                    0 => ("500 Internal Server Error".to_owned(), Vec::new()),
                    _ if path.starts_with(&format!("/repos/{REPO}/releases")) => (
                        "200 OK\r\nContent-Type: application/json".to_owned(),
                        serde_json::json!([{
                            "tag_name": "hexu-ui-v1.0.0",
                            "draft": false,
                            "prerelease": false,
                            "assets": [{ "name": "hexu-ui" }]
                        }])
                        .to_string()
                        .into_bytes(),
                    ),
                    _ => (
                        format!("302 Found\r\nLocation: http://x/{REPO}/releases/tag/hexu-ui-v1.0.0"),
                        Vec::new(),
                    ),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {head}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });

        let ctx = egui::Context::default();
        let (tx, _rx) = crossbeam_channel::unbounded();
        // Long initial wait (1h) proves manual check_now bypasses wait immediately.
        let mut releases = Releases::watch_with_config(
            package,
            base,
            "hexu-ui-v1.0.0",
            state,
            false,
            Duration::from_secs(3600),
            tx,
            &ctx,
        )
        .expect("worker spawned");

        let wait_until = |releases: &mut Releases, pred: fn(&ReleaseStatus) -> bool| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                releases.poll(false);
                if pred(&releases.status) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("timed out waiting for status, got {:?}", releases.status);
        };

        // 1. Manual check bypasses 1h wait and surfaces 500 error.
        releases.check_now();
        assert_eq!(releases.status, ReleaseStatus::Checking);
        wait_until(&mut releases, |s| matches!(s, ReleaseStatus::Failed(_)));

        // 2. When server recovers, even an automatic wake clears stale Failed -> UpToDate.
        mode.store(1, Ordering::SeqCst);
        releases.wake.request(Wake::Auto, 0);
        wait_until(&mut releases, |s| matches!(s, ReleaseStatus::UpToDate { latest } if latest == "hexu-ui-v1.0.0"));

        // 3. Stale auto update with seq=0 is ignored after a newer manual check_now (seq > 0).
        releases.min_seq = 5;
        releases.status = ReleaseStatus::Checking;
        releases.poll(false);
        assert_eq!(releases.status, ReleaseStatus::Checking);

        // 4. Stopped worker immediately reports Failed instead of getting stuck in Checking.
        releases.alive.store(false, Ordering::Release);
        releases.status = ReleaseStatus::Idle;
        releases.check_now();
        assert!(matches!(releases.status, ReleaseStatus::Failed(_)));
    }

    #[test]
    fn replace_ensures_owner_executable_bit_and_mac_stage_cleans_up_on_failure() {
        let root = std::env::temp_dir().join(format!("hexu-ui-releases-perm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let old = root.join("hexu-ui");
        let new = root.join(".hexu-ui.update");
        std::fs::write(&old, "old").unwrap();
        // Simulate an executable missing owner-exec bit on disk.
        std::fs::set_permissions(&old, Permissions::from_mode(0o644)).unwrap();
        std::fs::write(&new, NEW).unwrap();
        replace(&old, &new, || Ok(())).expect("replace sets owner exec bit before probe");
        let mode = std::fs::metadata(&old).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o744);

        let stage = root.join(".hexu.app.update-1");
        std::fs::create_dir_all(stage.join("hexu.app")).unwrap();
        cleanup_mac_stage(&stage);
        assert!(!stage.exists(), "macOS staging dir must be removed on failure too");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn combined_release_compares_hexu_ui_tag_against_pkg_version() {
        // A combined v0.23.2-hexu-9 build at package version 1.1.11 must not downgrade or reinstall 1.1.11.
        assert!(!is_update_available("hexu-ui-v1.1.11", "v0.23.2-hexu-9", "1.1.11"));
        assert!(!is_update_available("hexu-ui-v1.1.10", "v0.23.2-hexu-9", "1.1.11"));
        assert!(is_update_available("hexu-ui-v1.1.12", "v0.23.2-hexu-9", "1.1.11"));
        assert!(is_update_available("hexu-ui-v1.1.11-1", "v0.23.2-hexu-9", "1.1.11"));
        assert!(!is_update_available("hexu-ui-v1.1.11", "v0.23.2-hexu-9", ""));

        // Dedicated hexu-ui-v* and full v*-hexu-* comparisons remain unchanged.
        assert!(is_update_available("hexu-ui-v1.1.12", "hexu-ui-v1.1.11", "1.1.11"));
        assert!(!is_update_available("hexu-ui-v1.1.11", "hexu-ui-v1.1.11", "1.1.11"));
        assert!(!is_update_available("v0.23.2-hexu-10", "hexu-ui-v1.1.11", "1.1.11"));
        assert!(is_update_available("v0.23.2-hexu-9", "v0.23.2-hexu-8", "1.1.11"));
        assert!(!is_update_available("v0.23.2-hexu-8", "v0.23.2-hexu-9", "1.1.11"));

        // Reverse direction helper used for skip-clearing in known_good.
        assert!(is_build_newer("v0.23.2-hexu-9", "1.1.12", "hexu-ui-v1.1.11"));
        assert!(!is_build_newer("v0.23.2-hexu-9", "1.1.11", "hexu-ui-v1.1.11"));
        assert!(!is_build_newer("v0.23.2-hexu-9", "1.1.11", "hexu-ui-v1.1.12"));
        assert!(!is_build_newer("v0.23.2-hexu-9", "", "hexu-ui-v1.1.11"));
        assert!(is_build_newer("hexu-ui-v1.1.12", "1.1.12", "hexu-ui-v1.1.11"));
        assert!(is_build_newer("v0.23.2-hexu-9", "1.1.12", "v0.23.2-hexu-8"));
    }

    #[test]
    fn combined_release_check_with_rejects_same_and_older_hexu_ui_releases() {
        let (folder, package) = Folder::new("no-downgrade");
        let state = folder.0.join("state");
        let v112 = b"#!/bin/sh\n# 1.1.12\n[ \"$1\" = --version ]\n";

        let api_111 = serde_json::json!([
            {
                "tag_name": "hexu-ui-v1.1.11",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
            }
        ])
        .to_string()
        .into_bytes();
        let (base_111, _) = serve_custom(
            "hexu-ui-v1.1.11",
            Some(api_111),
            vec![
                ("hexu-ui-v1.1.11".into(), "hexu-ui".into(), NEW.into()),
                ("hexu-ui-v1.1.11".into(), "hexu-ui.sha256".into(), sum(NEW)),
            ],
        );
        assert_eq!(
            check_with(&package, &base_111, "v0.23.2-hexu-9", "1.1.11", &state, None, true, |_| {}),
            Ok(CheckOutcome::UpToDate { tag: "hexu-ui-v1.1.11".into() })
        );
        assert_eq!(folder.program(), "old");

        let api_110 = serde_json::json!([
            {
                "tag_name": "hexu-ui-v1.1.10",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
            }
        ])
        .to_string()
        .into_bytes();
        let (base_110, _) = serve_custom("hexu-ui-v1.1.10", Some(api_110), Vec::new());
        assert_eq!(
            check_with(&package, &base_110, "v0.23.2-hexu-9", "1.1.11", &state, None, true, |_| {}),
            Ok(CheckOutcome::UpToDate { tag: "hexu-ui-v1.1.10".into() })
        );
        assert_eq!(folder.program(), "old");

        let api_112 = serde_json::json!([
            {
                "tag_name": "hexu-ui-v1.1.12",
                "draft": false,
                "prerelease": false,
                "assets": [{ "name": "hexu-ui" }, { "name": "hexu-ui.sha256" }]
            }
        ])
        .to_string()
        .into_bytes();
        let (base_112, _) = serve_custom(
            "hexu-ui-v1.1.12",
            Some(api_112),
            vec![
                ("hexu-ui-v1.1.12".into(), "hexu-ui".into(), v112.into()),
                ("hexu-ui-v1.1.12".into(), "hexu-ui.sha256".into(), sum(v112)),
            ],
        );
        assert_eq!(
            check_with(&package, &base_112, "v0.23.2-hexu-9", "1.1.11", &state, None, true, |_| {}),
            Ok(CheckOutcome::Installed { tag: "hexu-ui-v1.1.12".into() })
        );
        assert_eq!(folder.program().as_bytes(), v112);
    }
}
