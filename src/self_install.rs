//! Install a downloaded desktop build and its CLI. Only workers touch the host.

#[cfg(any(windows, target_os = "linux"))]
#[path = "../install/url_handlers.rs"]
mod url_handlers;

use crate::{host, releases};
use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub(crate) struct Plan {
    source: PathBuf,
    pub destination: PathBuf,
    pub bin: PathBuf,
    pub missing_path: bool,
    #[cfg(target_os = "linux")]
    share: PathBuf,
}

pub(crate) fn bin_dir() -> Option<PathBuf> {
    crate::hexu_cli::custom_install_prefix()
        .or_else(|| Some(env::home_dir()?.join(".local")))
        .filter(|prefix| prefix.is_absolute())
        .map(|prefix| prefix.join("bin"))
}

fn downloaded(os: &str, source: &Path, home: &Path, temp: &Path, flatpak: bool) -> bool {
    if flatpak || releases::is_in_hexu_prefix(source) {
        return false;
    }
    let under = |dir: &Path| {
        if os == "windows" {
            let normalize = |p: &Path| {
                p.to_string_lossy()
                    .trim_start_matches(r"\\?\")
                    .replace('\\', "/")
                    .to_lowercase()
            };
            Path::new(&normalize(source)).starts_with(normalize(dir))
        } else {
            source.starts_with(dir)
        }
    };
    if under(&home.join(".local/bin")) || under(Path::new("/usr/bin")) {
        return false;
    }
    if os == "macos" {
        if under(Path::new("/Applications")) || under(&home.join("Applications")) {
            return false;
        }
        if under(Path::new("/Volumes")) || source.components().any(|part| part.as_os_str() == "AppTranslocation") {
            return true;
        }
    }
    ["Downloads", "Desktop", "Temp"]
        .iter()
        .any(|name| under(&home.join(name)))
        || os == "windows" && under(&home.join("AppData/Local/Temp"))
        || !temp.as_os_str().is_empty() && under(temp)
        || os != "windows" && (under(Path::new("/tmp")) || under(Path::new("/private/tmp")))
}

pub(crate) fn detect() -> Option<Plan> {
    if cfg!(test) || !matches!(env::consts::OS, "linux" | "windows" | "macos") {
        return None;
    }
    let home = env::home_dir()?;
    let bin = bin_dir()?;
    let source = host::appimage().or_else(|| env::current_exe().ok())?;
    if source.starts_with(&bin)
        || !downloaded(
            env::consts::OS,
            &source,
            &home,
            &env::temp_dir(),
            host::is_flatpak() || env::var_os("FLATPAK_ID").is_some(),
        )
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    let (source, destination) = {
        let bundle = source.ancestors().nth(3)?;
        if bundle.extension()? != "app" || !source.ends_with(releases::MAC_APP_EXE_REL) {
            return None;
        }
        let user = home.join("Applications/hexu.app");
        // SAFETY: the path is a static, NUL-terminated string.
        let writable = unsafe { libc::access(c"/Applications".as_ptr(), libc::W_OK) == 0 };
        let target = if writable && !user.exists() {
            PathBuf::from("/Applications/hexu.app")
        } else {
            user
        };
        (bundle.to_owned(), target)
    };
    #[cfg(not(target_os = "macos"))]
    let destination = bin.join(if cfg!(windows) { "hexu-ui.exe" } else { "hexu-ui" });
    let missing_path =
        !cfg!(windows) && !env::var_os("PATH").is_some_and(|path| env::split_paths(&path).any(|dir| dir == bin));
    Some(Plan {
        source,
        destination,
        bin,
        missing_path,
        #[cfg(target_os = "linux")]
        share: env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/share")),
    })
}

/// Each staging directory is private and on the same filesystem as its destination.
struct Stage(PathBuf);

impl Stage {
    fn new(dir: &Path) -> io::Result<Self> {
        fs::create_dir_all(dir)?;
        let path = dir.join(format!(".hexu-install-{}", crate::client::next_req_id("stage")));
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.recursive(false).create(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(unix)]
fn executable(file: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(file, fs::Permissions::from_mode(0o755))
}

#[cfg(any(windows, target_os = "linux"))]
fn publish(
    target: &Path,
    prepare: impl FnOnce(&Path) -> io::Result<()>,
    finish: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let stage = Stage::new(target.parent().unwrap())?;
    let new = stage.0.join(target.file_name().unwrap());
    prepare(&new)?;
    let old = stage.0.join("previous");
    let replacing = match target.symlink_metadata() {
        Ok(meta) if meta.is_file() => {
            fs::hard_link(target, &old)?;
            true
        }
        Ok(_) => {
            return Err(io::Error::other(format!(
                "Refusing to replace a link or folder at {}",
                target.display()
            )));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    fs::rename(new, target)?;
    if let Err(error) = finish() {
        let restore = if replacing {
            fs::rename(&old, target)
        } else {
            fs::remove_file(target)
        };
        if let Err(undo) = restore {
            std::mem::forget(stage);
            return Err(io::Error::other(format!(
                "{error}. Could not restore {} from {}: {undo}",
                target.display(),
                old.display()
            )));
        }
        return Err(error);
    }
    Ok(())
}

impl Plan {
    pub fn install(&self) -> io::Result<()> {
        #[cfg(any(windows, target_os = "linux"))]
        return publish(
            &self.destination,
            |new| {
                fs::copy(&self.source, new)?;
                #[cfg(unix)]
                executable(new)?;
                fs::OpenOptions::new().write(true).open(new)?.sync_all()
            },
            || self.register(),
        );
        #[cfg(target_os = "macos")]
        {
            let stage = Stage::new(self.destination.parent().unwrap())?;
            let app = stage.0.join("hexu.app");
            releases::run(std::process::Command::new("/usr/bin/ditto").arg(&self.source).arg(&app))
                .map_err(io::Error::other)?;
            releases::sync_tree(&app)?;
            if self.destination.try_exists()? {
                if !self.destination.join(releases::MAC_APP_EXE_REL).is_file() || self.destination.is_symlink() {
                    return Err(io::Error::other("Another app already uses this name."));
                }
                releases::swap_bundles(&app, &self.destination)?;
            } else {
                fs::rename(&app, &self.destination)?;
            }
            if let Err(err) = releases::sync_bundle_parents(&app, &self.destination) {
                std::mem::forget(stage);
                return Err(err);
            }
            Ok(())
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        Err(io::Error::other("Unsupported platform"))
    }

    #[cfg(target_os = "linux")]
    fn register(&self) -> io::Result<()> {
        register_linux_desktop(&self.destination, &self.share, false)
    }
}

#[cfg(target_os = "linux")]
pub(crate) fn register_linux_desktop(executable: &Path, share: &Path, managed: bool) -> io::Result<()> {
    const MARKER: &str = "X-hexu-Managed=true";
    let icon = share.join("icons/hicolor/512x512/apps/hexu.png");
    let entry = share.join("applications/hexu.desktop");
    if managed {
        match fs::read_to_string(&entry) {
            Ok(old) if !old.lines().any(|line| line == MARKER) => return Ok(()),
            Ok(_) => {}
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(err) => return Err(err),
        }
    }
    let path = executable
        .to_str()
        .filter(|path| !path.contains(['\n', '\r']))
        .ok_or_else(|| io::Error::other("This path cannot be used in a desktop entry."))?;
    let mut escaped = String::new();
    for ch in path.chars() {
        if matches!(ch, '"' | '\\' | '`' | '$') {
            escaped.push('\\');
        } else if ch == '%' {
            escaped.push('%');
        }
        escaped.push(ch);
    }
    let escaped = escaped.replace('\\', "\\\\");
    let mut desktop =
        include_str!("../assets/hexu.desktop").replace("Exec=hexu-ui %u", &format!("Exec=\"{escaped}\" %u"));
    if managed {
        desktop.push_str(MARKER);
        desktop.push('\n');
    }
    publish(
        &icon,
        |new| fs::write(new, include_bytes!("../assets/icons/512x512/hexu.png")),
        || publish(&entry, |new| fs::write(new, desktop), || Ok(())),
    )?;
    if !cfg!(test) {
        url_handlers::register(entry.parent().unwrap());
    }
    Ok(())
}

fn cli_assets() -> &'static [&'static str] {
    match (env::consts::OS, env::consts::ARCH) {
        ("linux", "x86_64") => &["hexu-linux-x64"],
        ("windows", "x86_64") => &["hexu-windows-x64.exe"],
        ("macos", "aarch64") => &["hexu-macos-arm64", "hexu-darwin-arm64"],
        ("macos", "x86_64") => &["hexu-macos-x64", "hexu-darwin-x64"],
        _ => &[],
    }
}

pub(crate) const CLI_DOWNLOAD_PROGRESS: &str = "Downloading the hexu CLI";

pub(crate) fn install_local_cli() -> Result<(), String> {
    if cfg!(test) {
        return Err("Installing hexu on the host is disabled in tests.".into());
    }
    let bin = bin_dir().ok_or("Could not determine the local bin directory for hexu.")?;
    install_cli(&bin, "https://github.com")
}

fn install_cli(bin: &Path, base: &str) -> Result<(), String> {
    static INSTALLING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = INSTALLING.lock().unwrap_or_else(|poison| poison.into_inner());
    let target = bin.join(if cfg!(windows) { "hexu.exe" } else { "hexu" });
    if target.is_file() {
        return Ok(());
    }
    let (tag, asset) = releases::latest_cli(base, cli_assets())?;
    let failed = |error: io::Error| format!("{}: {error}", target.display());
    let stage = Stage::new(bin).map_err(failed)?;
    let file = stage.0.join(asset);
    releases::download(base, &tag, asset, &file)?;
    #[cfg(unix)]
    executable(&file).map_err(failed)?;
    #[cfg(windows)]
    releases::win_attrs::show_normal(&file);
    // Setup and the desktop installer may finish concurrently. Never overwrite an existing CLI.
    match fs::hard_link(file, &target) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists && target.is_file() => Ok(()),
        Err(e) => Err(failed(e)),
    }
}

#[cfg(windows)]
impl Plan {
    fn register(&self) -> io::Result<()> {
        let folder = |key| {
            env::var_os(key)
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .ok_or_else(|| io::Error::other(format!("{key} is missing")))
        };
        let shell = folder("SystemRoot")?.join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let link = folder("APPDATA")?.join("Microsoft/Windows/Start Menu/Programs/hexu.lnk");
        let run = |script: &str, shortcut: &Path| {
            let mut command = std::process::Command::new(&shell);
            host::without_console(&mut command);
            command
                .env("HEXU_UI_LINK", shortcut)
                .env("HEXU_UI_APP", &self.destination)
                .env("HEXU_UI_BIN", &self.bin);
            releases::run(command.args(["-NoProfile", "-NonInteractive", "-Command", script])).map_err(io::Error::other)
        };
        publish(
            &link,
            |new| {
                run(
                    r#"
$ErrorActionPreference = 'Stop'
$link = (New-Object -ComObject WScript.Shell).CreateShortcut($env:HEXU_UI_LINK)
$link.TargetPath = $env:HEXU_UI_APP
$link.WorkingDirectory = $env:USERPROFILE
$link.Save()
"#,
                    new,
                )
            },
            || {
                run(
                    r#"
$ErrorActionPreference = 'Stop'
$key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
try {
    $path = $key.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
    $entries = [Environment]::ExpandEnvironmentVariables([string]$path).Split(';')
    foreach ($dir in $entries) {
        if ($dir.Trim().Trim('"').TrimEnd('\') -eq $env:HEXU_UI_BIN) { return }
    }
    $kind = if ($null -eq $path) { 'ExpandString' } else { $key.GetValueKind('Path') }
    $value = if ($path) { $path.TrimEnd(';') + ';' + $env:HEXU_UI_BIN } else { $env:HEXU_UI_BIN }
    $key.SetValue('Path', $value, $kind)
} finally { $key.Dispose() }
"#,
                    &link,
                )?;
                url_handlers::register(&self.destination)
            },
        )?;
        #[link(name = "user32")]
        unsafe extern "system" {
            fn SendMessageTimeoutW(
                hwnd: usize,
                msg: u32,
                w: usize,
                l: *const u16,
                flags: u32,
                timeout: u32,
                result: *mut usize,
            ) -> isize;
        }
        let environment: Vec<u16> = "Environment\0".encode_utf16().collect();
        // SAFETY: WM_SETTINGCHANGE reads the terminated string during this bounded broadcast.
        unsafe {
            SendMessageTimeoutW(0xffff, 0x001a, 0, environment.as_ptr(), 2, 2000, std::ptr::null_mut());
        }
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Installer {
    checked: bool,
    pub plan: Option<Plan>,
    pub progress: Option<&'static str>,
    pub installed: bool,
    pub cli_error: Option<String>,
    pub error: Option<String>,
    pub relaunch: bool,
    worker: Option<crossbeam_channel::Receiver<Event>>,
}

enum Event {
    Detected(Option<Plan>),
    DesktopReady,
    Cli(Result<(), String>),
    Failed(String),
    Launched,
}

impl Installer {
    fn spawn(&mut self, ctx: &egui::Context, job: impl FnOnce(&dyn Fn(Event)) + Send + 'static) {
        if self.worker.is_some() {
            return;
        }
        self.error = None;
        let ctx = ctx.clone();
        let (send, receive) = crossbeam_channel::unbounded();
        let result = std::thread::Builder::new().name("hexu-ui-install".into()).spawn(move || {
            job(&|event| {
                let _ = send.send(event);
                ctx.request_repaint();
            });
        });
        match result {
            Ok(_) => self.worker = Some(receive),
            Err(e) => {
                self.progress = None;
                self.error = Some(e.to_string());
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn test_offer(&mut self) {
        self.checked = true;
        self.plan = Some(Plan {
            source: "/tmp/Downloads/hexu-ui".into(),
            destination: "/home/amy/.local/bin/hexu-ui".into(),
            bin: "/home/amy/.local/bin".into(),
            missing_path: true,
            #[cfg(target_os = "linux")]
            share: "/home/amy/.local/share".into(),
        });
    }

    pub fn check(&mut self, ctx: &egui::Context) {
        if !cfg!(test) && !self.checked && self.worker.is_none() {
            self.checked = true;
            self.spawn(ctx, |send| send(Event::Detected(detect())));
        }
    }

    pub fn install(&mut self, ctx: &egui::Context) {
        if self.progress.is_some() {
            return;
        }
        let Some(plan) = self.plan.clone() else {
            return;
        };
        self.cli_error = None;
        let cli_only = self.installed;
        self.progress = Some(if cli_only {
            "Installing the hexu CLI"
        } else {
            "Installing hexu"
        });
        if cfg!(test) {
            return;
        }
        self.spawn(ctx, move |send| {
            if !cli_only {
                if let Err(e) = plan.install() {
                    send(Event::Failed(e.to_string()));
                    return;
                }
                send(Event::DesktopReady);
            }
            send(Event::Cli(install_cli(&plan.bin, "https://github.com")));
        });
    }

    pub fn install_missing_cli(&mut self, ctx: &egui::Context) {
        if self.worker.is_some() && self.progress.is_some() {
            return;
        }
        // A pending desktop location probe can be replaced. It may be retried after installation.
        if self.worker.take().is_some() {
            self.checked = false;
        }
        self.start_cli_job(ctx, install_local_cli);
    }

    fn start_cli_job(&mut self, ctx: &egui::Context, install: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.cli_error = None;
        self.progress = Some(CLI_DOWNLOAD_PROGRESS);
        self.spawn(ctx, move |send| send(Event::Cli(install())));
        if self.worker.is_none() {
            self.progress = None;
            self.cli_error = self.error.take();
        }
    }

    pub fn launch(&mut self, ctx: &egui::Context, url: String, password: Option<String>, theme: String) {
        if cfg!(test) || self.worker.is_some() {
            return;
        }
        let Some(plan) = self.plan.clone() else {
            return;
        };
        self.progress = Some("Opening the installed app");
        self.spawn(ctx, move |send| {
            let target = plan.destination;
            #[cfg(target_os = "macos")]
            let target = target.join(releases::MAC_APP_EXE_REL);
            let mut cmd = crate::update::restart_command(&target, &url, password.as_deref(), &theme, "restart");
            #[cfg(windows)]
            cmd.env(crate::update::PREVIOUS_ENV, std::process::id().to_string());
            if let Some(home) = env::home_dir() {
                cmd.current_dir(home);
            }
            match cmd.spawn() {
                Ok(_) => send(Event::Launched),
                Err(e) => send(Event::Failed(format!("Could not open the installed app. {e}"))),
            }
        });
    }

    /// Returns whether the visible card changed and whether hexu needs a fresh status check.
    pub fn poll(&mut self, ctx: &egui::Context) -> (bool, bool) {
        let mut changed = false;
        let mut refresh = false;
        while let Some(rx) = &self.worker {
            let event = match rx.try_recv() {
                Ok(event) => event,
                Err(crossbeam_channel::TryRecvError::Empty) => break,
                Err(_) => Event::Failed("The installer stopped unexpectedly.".into()),
            };
            changed = true;
            match event {
                Event::Detected(plan) => self.plan = plan,
                Event::DesktopReady => {
                    self.installed = true;
                    self.progress = Some("Installing the hexu CLI");
                    continue;
                }
                Event::Cli(result) => {
                    refresh = result.is_ok();
                    self.cli_error = result.err();
                }
                Event::Failed(error) => self.error = Some(error),
                Event::Launched => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            }
            self.progress = None;
            self.worker = None;
        }
        (changed, refresh)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_downloads_desktop_and_temp_only() {
        let offer = |exe: &str| {
            downloaded(
                "windows",
                Path::new(exe),
                Path::new(r"C:\Users\Amy"),
                Path::new(r"D:\Temp"),
                false,
            )
        };
        for exe in [
            r"C:\Users\Amy\Downloads\hexu-ui.exe",
            r"\\?\C:\Users\Amy\Downloads\hexu-ui.exe",
            r"c:\users\amy\DESKTOP\hexu-ui.exe",
            r"C:\Users\Amy\AppData\Local\Temp\123\hexu-ui.exe",
            r"D:\Temp\hexu-ui.exe",
        ] {
            assert!(offer(exe), "{exe}");
        }
        for exe in [
            r"C:\Users\Amy\.local\bin\hexu-ui.exe",
            r"C:\Users\Amy\DownloadsBackup\hexu-ui.exe",
            r"C:\Program Files\hexu-ui.exe",
        ] {
            assert!(!offer(exe), "{exe}");
        }
    }

    #[test]
    fn linux_skips_flatpak_system_and_managed_copies() {
        let offer = |exe: &str, flatpak| {
            downloaded(
                "linux",
                Path::new(exe),
                Path::new("/home/amy"),
                Path::new("/tmp"),
                flatpak,
            )
        };
        for exe in [
            "/home/amy/Downloads/hexu-ui-linux-x64",
            "/tmp/hexu-ui.AppImage",
            "/home/amy/Desktop/hexu-ui",
        ] {
            assert!(offer(exe, false));
            assert!(!offer(exe, true));
        }
        for exe in [
            "/usr/bin/hexu-ui",
            "/home/amy/.local/bin/hexu-ui",
            "/tmp/install/opt/hexu/v1/hexu-ui",
            "/home/amy/src/hexu-ui",
        ] {
            assert!(!offer(exe, false));
        }
    }

    #[test]
    fn macos_dmg_and_downloads_without_prompting_shell_or_drag_installs() {
        let offer = |exe: &str| {
            downloaded(
                "macos",
                Path::new(exe),
                Path::new("/Users/amy"),
                Path::new("/tmp"),
                false,
            )
        };
        for root in [
            "/Volumes/hexu",
            "/Users/amy/Downloads",
            "/private/var/folders/x/AppTranslocation/a/d",
        ] {
            assert!(offer(&format!("{root}/hexu.app/Contents/MacOS/hexu-ui")));
        }
        assert!(!offer("/Users/amy/.local/bin/hexu-ui"));
        for root in [
            "/Applications",
            "/Users/amy/Applications",
            "/Users/amy/.local/opt/hexu/current",
        ] {
            assert!(!offer(&format!("{root}/hexu.app/Contents/MacOS/hexu-ui")));
        }
    }

    #[test]
    fn onboarding_cli_failure_is_retryable_without_reinstalling_the_app() {
        let ctx = egui::Context::default();
        let (tx, rx) = crossbeam_channel::unbounded();
        let mut installer = Installer {
            worker: Some(rx),
            ..Default::default()
        };
        tx.send(Event::DesktopReady).unwrap();
        assert_eq!(installer.poll(&ctx), (true, false));
        assert_eq!(installer.progress, Some("Installing the hexu CLI"));
        tx.send(Event::Cli(Err("offline".into()))).unwrap();
        assert_eq!(installer.poll(&ctx), (true, false));
        assert!(installer.installed);
        assert_eq!(installer.cli_error.as_deref(), Some("offline"));
        assert!(installer.progress.is_none());
        let (tx, rx) = crossbeam_channel::unbounded();
        installer.worker = Some(rx);
        tx.send(Event::Cli(Ok(()))).unwrap();
        assert_eq!(installer.poll(&ctx), (true, true));
        assert!(installer.cli_error.is_none());
        assert_eq!(installer.poll(&ctx), (false, false));
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use super::*;
        use crate::releases::tests::{serve, serve_custom};
        use sha2::{Digest, Sha256};
        use std::os::unix::fs::PermissionsExt;

        fn fixture() -> (Stage, Plan) {
            let tmp = Stage::new(&env::temp_dir()).unwrap();
            let home = tmp.0.join("Amy 50%");
            let bin = home.join(".local/bin");
            let source = home.join("Downloads/hexu-ui-linux-x64.AppImage");
            fs::create_dir_all(source.parent().unwrap()).unwrap();
            fs::write(&source, b"desktop").unwrap();
            (
                tmp,
                Plan {
                    source,
                    destination: bin.join("hexu-ui"),
                    bin,
                    missing_path: true,
                    share: env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| home.join(".local/share")),
                },
            )
        }

        #[test]
        fn atomic_install_keeps_open_handles_and_is_repeatable() {
            use std::io::Read;
            let (_tmp, plan) = fixture();
            plan.install().unwrap();
            let mut original = fs::File::open(&plan.destination).unwrap();
            fs::write(&plan.source, b"replacement").unwrap();
            plan.install().unwrap();
            plan.install().unwrap();
            let mut contents = String::new();
            original.read_to_string(&mut contents).unwrap();
            assert_eq!(contents, "desktop");
            assert_eq!(fs::read(&plan.destination).unwrap(), b"replacement");
            assert_eq!(plan.destination.metadata().unwrap().permissions().mode() & 0o777, 0o755);
            let entry = fs::read_to_string(plan.share.join("applications/hexu.desktop")).unwrap();
            let path = plan.destination.display().to_string().replace('%', "%%");
            assert!(entry.contains(&format!("Exec=\"{path}\" %u\n")));
            assert!(entry.contains("Icon=hexu\n"));
            assert!(entry.contains("MimeType=x-scheme-handler/hexu;x-scheme-handler/paseo;"));
            assert!(plan.share.join("icons/hicolor/512x512/apps/hexu.png").is_file());
            assert_eq!(plan.bin.read_dir().unwrap().count(), 1);
        }

        #[test]
        fn failed_menu_registration_rolls_back_files_and_preserves_links() {
            let (_tmp, plan) = fixture();
            fs::create_dir_all(&plan.share).unwrap();
            fs::write(plan.share.join("applications"), b"blocked").unwrap();
            assert!(plan.install().is_err());
            assert!(!plan.destination.exists());
            let icon = plan.share.join("icons/hicolor/512x512/apps/hexu.png");
            assert!(!icon.exists());
            fs::write(&plan.destination, b"old").unwrap();
            fs::write(&icon, b"old icon").unwrap();
            assert!(plan.install().is_err());
            assert_eq!(fs::read(&plan.destination).unwrap(), b"old");
            assert_eq!(fs::read(&icon).unwrap(), b"old icon");
            fs::remove_file(&plan.destination).unwrap();
            std::os::unix::fs::symlink(&plan.source, &plan.destination).unwrap();
            assert!(plan.install().is_err());
            assert!(plan.destination.is_symlink());
            assert_eq!(fs::read(&plan.source).unwrap(), b"desktop");
        }

        const CLI: &[u8] = b"verified launcher";
        const ASSET: &str = "hexu-linux-x64";

        fn checksum(bytes: &[u8]) -> Vec<u8> {
            let hex: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
            format!("{hex}  {ASSET}\n").into_bytes()
        }

        #[test]
        fn verified_cli_uses_latest_stable_hexu_asset_and_preserves_existing_binary() {
            let (_tmp, plan) = fixture();
            let releases = serde_json::json!([
                {"tag_name":"hexu-ui-v9.0.0","assets":[{"name":ASSET}]},
                {"tag_name":"hexu-v3.0.0","prerelease":true,"assets":[{"name":ASSET}]},
                {"tag_name":"hexu-v2.0.0","draft":true,"assets":[{"name":ASSET}]},
                {"tag_name":"hexu-v1.0.2","assets":[{"name":ASSET}]},
                {"tag_name":"hexu-v1.0.10","assets":[{"name":ASSET}]}
            ]);
            let tag = "hexu-v1.0.10";
            let (base, seen) = serve_custom(
                tag,
                Some(releases.to_string().into_bytes()),
                vec![
                    (tag.into(), ASSET.into(), CLI.into()),
                    (tag.into(), format!("{ASSET}.sha256"), checksum(CLI)),
                ],
            );
            install_cli(&plan.bin, &base).unwrap();
            let target = plan.bin.join("hexu");
            assert_eq!(fs::read(&target).unwrap(), CLI);
            assert_eq!(target.metadata().unwrap().permissions().mode() & 0o777, 0o755);
            fs::write(&target, b"mine").unwrap();
            install_cli(&plan.bin, &base).unwrap();
            assert_eq!(fs::read(&target).unwrap(), b"mine");
            assert_eq!(seen.lock().unwrap().len(), 3);
            assert_eq!(plan.bin.read_dir().unwrap().count(), 1);
        }

        #[test]
        fn mac_cli_prefers_dedicated_releases_and_can_use_a_combined_darwin_build() {
            let names = ["hexu-macos-arm64", "hexu-darwin-arm64"];
            let old = serde_json::json!({"tag_name":"v0.23.0-hexu-12","assets":[{"name":names[1]}]});
            let new = serde_json::json!({"tag_name":"hexu-v1.0.0","assets":[{"name":names[0]}]});
            let latest = |rows: Vec<serde_json::Value>| {
                let (base, _) = serve_custom("hexu-ui-v9.0.0", Some(serde_json::to_vec(&rows).unwrap()), vec![]);
                releases::latest_cli(&base, &names).unwrap()
            };
            assert_eq!(latest(vec![old.clone()]), ("v0.23.0-hexu-12".to_owned(), names[1]));
            assert_eq!(latest(vec![new, old]), ("hexu-v1.0.0".to_owned(), names[0]));
        }

        #[test]
        fn cli_only_worker_reports_download_result_and_can_retry_offline() {
            let (_tmp, plan) = fixture();
            let ctx = egui::Context::default();
            let mut installer = Installer::default();
            let (offline, _) = serve_custom("hexu-v1.0.0", None, vec![]);
            let (online, _) = serve(
                "hexu-v1.0.0",
                vec![(ASSET.into(), CLI.into()), (format!("{ASSET}.sha256"), checksum(CLI))],
            );

            for (base, expected_success) in [(offline, false), (online, true)] {
                let bin = plan.bin.clone();
                installer.start_cli_job(&ctx, move || install_cli(&bin, &base));
                assert_eq!(installer.progress, Some(CLI_DOWNLOAD_PROGRESS));
                let deadline = crate::time::Instant::now() + std::time::Duration::from_secs(15);
                loop {
                    let (changed, refresh) = installer.poll(&ctx);
                    if changed {
                        assert_eq!(refresh, expected_success);
                        break;
                    }
                    assert!(crate::time::Instant::now() < deadline, "CLI worker did not reply");
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                assert!(installer.progress.is_none());
                assert_eq!(installer.cli_error.is_none(), expected_success);
                assert_eq!(plan.bin.join("hexu").exists(), expected_success);
                assert!(!plan.destination.exists());
            }
            assert_eq!(fs::read(plan.bin.join("hexu")).unwrap(), CLI);
            assert_eq!(plan.bin.read_dir().unwrap().count(), 1);
        }

        #[test]
        fn checksum_mismatch_never_publishes_a_cli() {
            let (_tmp, plan) = fixture();
            let (base, _) = serve(
                "hexu-v1.2.3",
                vec![
                    (ASSET.into(), CLI.into()),
                    (format!("{ASSET}.sha256"), checksum(b"other")),
                ],
            );
            assert!(install_cli(&plan.bin, &base).unwrap_err().contains("SHA-256"));
            assert_eq!(plan.bin.read_dir().unwrap().count(), 0);
        }

        #[test]
        fn offline_keeps_desktop_and_retry_accepts_named_manifest_entry() {
            let (_tmp, plan) = fixture();
            plan.install().unwrap();
            let (offline, _) = serve_custom("hexu-v1.0.0", None, vec![]);
            assert!(install_cli(&plan.bin, &offline).is_err());
            assert_eq!(fs::read(&plan.destination).unwrap(), b"desktop");
            assert!(!plan.bin.join("hexu").exists());
            let sums = [b"wrong  other\n".to_vec(), checksum(CLI)].concat();
            let (base, _) = serve(
                "hexu-v1.0.0",
                vec![(ASSET.into(), CLI.into()), ("SHA256SUMS".into(), sums)],
            );
            install_cli(&plan.bin, &base).unwrap();
            assert_eq!(fs::read(plan.bin.join("hexu")).unwrap(), CLI);
        }
    }
}
