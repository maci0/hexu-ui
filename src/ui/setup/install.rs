//! Installs only a selected, pinned package. Never execute text from a field or display subprocess output.

use crate::accounts::discovery::{self, Tool};
use crate::theme::{Palette, ui_mono};
use super::provider_row;
use crate::icons::Icon;
use crate::ui::settings::row_rule;
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, card, command_box, copy_button, loading_mark, muted, notice, radio_row,
};
use egui::{RichText, Ui};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::time::Duration;

const NETWORK: &str = "The download failed. Check your internet connection and try again.";
const VERIFY: &str = "We couldn’t verify the download. Update hexu or pick another tool.";
const NPM: &str = "Install Node.js with npm, then retry or choose Grok Build to install without npm.";
const NPM_NOTICE: &str = "Node.js with npm isn’t installed on this computer. Install Node.js with npm first, or choose Grok Build to install without npm.";
const WRITE: &str = "We couldn’t write to your programs folder. Check its permissions and available space.";
const INSTALL: &str = "Installation didn’t finish. Check your internet connection and update Node.js, then retry.";
const NOT_FOUND: &str = "We couldn’t find the new tool. Check your installation in Details and scan again.";

#[derive(Clone, Copy)]
struct Agent {
    id: &'static str,
    name: &'static str,
    description: &'static str,
    package: Option<(&'static str, &'static str, &'static str)>,
}

const AGENTS: [Agent; 4] = [
    Agent {
        id: "claude",
        name: "Claude Code",
        description: "Edit code and run tests. Sign in with a Claude account that includes coding access.",
        package: Some((
            "@anthropic-ai/claude-code",
            "2.1.358",
            "8c491c68645552103b19e25fd00d91250093c1b658503db0d6de2b71d83004ae",
        )),
    },
    Agent {
        id: "codex",
        name: "Codex",
        description: "Build features and review changes. Sign in with a supported ChatGPT account.",
        package: Some((
            "@openai/codex",
            "0.180.0",
            "e901cbeba1224d545f653b84c7e15c105f0d20e249834c0ab6e525b0cbac6524",
        )),
    },
    Agent {
        id: "grok",
        name: "Grok Build",
        description: "Work on your project from the terminal. Requires a Grok account. No npm needed.",
        package: None,
    },
    Agent {
        id: "opencode",
        name: "OpenCode",
        description: "Choose your own provider. Connect it in OpenCode after installation.",
        package: Some((
            "@opencode/cli",
            "2.7.0",
            "0dff35175401a79f35bc8e73f0c7967fe342911221b8db2c7c22cef2f33167e6",
        )),
    },
];

type Failure = &'static str;

impl Agent {
    fn artifact(self) -> Result<(String, &'static str), Failure> {
        if let Some((package, version, sha)) = self.package {
            let name = package.rsplit('/').next().unwrap();
            return Ok((
                format!("https://registry.npmjs.org/{package}/-/{name}-{version}.tgz"),
                sha,
            ));
        }
        let os = std::env::consts::OS;
        let arch = std::env::consts::ARCH;
        let sha = match (os, arch) {
            ("linux", "x86_64") => "096dcc26c625c745dc045761b5ca3025c2c95b954f049af1de4b4af6ec6287fc",
            ("linux", "aarch64") => "a862c2ddf80a818b03730a5077725f46fbe5cc1d1869e0194ceececde086ffc1",
            ("macos", "aarch64") => "f2bcda2e0fa5c9a0606d3e52f75ffe0956ee2c999265bbe5273b42c9e0cbf5c0",
            ("macos", "x86_64") => "456d45b25db31e9e6ff8213c37c5d1bf81b79467b6ac039e38d57063c8ffa830",
            ("windows", "x86_64") => "05e6f2b609831c107df3080af30abc94e72127b340158f7c35efe2a61218d872",
            _ => return Err("Grok Build isn’t available for this computer. Choose another tool."),
        };
        let ext = std::env::consts::EXE_SUFFIX;
        Ok((
            format!("https://x.ai/cli/unified/agent-host-2.0.31-{os}-{arch}{ext}"),
            sha,
        ))
    }

    fn command(self) -> String {
        if let Some((package, version, _)) = self.package {
            let prefix = if cfg!(windows) {
                "$env:APPDATA\\npm"
            } else {
                "$HOME/.local"
            };
            return format!(
                "npm install --global --no-fund --no-audit --registry=https://registry.npmjs.org --prefix \"{prefix}\" {package}@{version}"
            );
        }
        match self.artifact() {
            Ok((url, _)) if cfg!(windows) => {
                format!("Invoke-WebRequest {url} -OutFile \"$HOME\\.local\\bin\\grok.exe\"")
            }
            Ok((url, _)) => {
                format!("curl -fL {url} -o \"$HOME/.local/bin/grok\" && chmod 755 \"$HOME/.local/bin/grok\"")
            }
            Err(reason) => reason.into(),
        }
    }
}

enum Update {
    Status(String),
    Finished(Result<Vec<Tool>, Failure>),
}

#[derive(Default)]
pub(super) struct Installer {
    selected: usize,
    user_selected: bool,
    npm_available: Option<bool>,
    details: bool,
    updates: Option<Receiver<Update>>,
    progress: String,
    error: Option<Failure>,
}

impl Installer {
    pub fn set_npm_available(&mut self, available: bool) {
        self.npm_available = Some(available);
        if !available && !self.user_selected && AGENTS[self.selected].package.is_some()
            && let Some(index) = AGENTS.iter().position(|agent| agent.package.is_none())
        {
            self.selected = index;
        }
    }

    pub fn selected_id(&self) -> &'static str {
        AGENTS[self.selected].id
    }

    pub fn running(&self) -> bool {
        self.updates.is_some()
    }

    pub fn primary(&self) -> &'static str {
        if self.running() {
            "Installing"
        } else if self.error.is_some() {
            "Retry"
        } else {
            "Install and set up"
        }
    }

    /// Returns whether to look for tools on this computer again. `note` says what was found so far.
    pub fn show(&mut self, ui: &mut Ui, p: &Palette, note: Option<&str>) -> bool {
        let agent = AGENTS[self.selected];
        if self.running() {
            card(ui, p, |ui| {
                let title = format!("Installing {}", agent.name);
                provider_row(ui, p, agent.id, (&title, &self.progress), |ui| loading_mark(ui, p));
            });
            ui.add_space(12.0);
            ui.add(
                egui::Label::new(muted(
                    p,
                    "You can go on with the setup while the installation runs.",
                ))
                .wrap(),
            );
            return false;
        }
        card(ui, p, |ui| {
            for (index, agent) in AGENTS.iter().enumerate() {
                if index > 0 {
                    row_rule(ui, p);
                }
                let description = if self.npm_available == Some(false) && agent.package.is_some() {
                    format!("{} Needs Node.js with npm.", agent.description)
                } else {
                    agent.description.to_owned()
                };
                if radio_row(ui, p, self.selected == index, Some(agent.id), agent.name, &description).clicked() {
                    self.selected = index;
                    self.user_selected = true;
                    self.error = None;
                }
            }
        });
        ui.add_space(12.0);
        if let Some(reason) = self.error {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, reason);
            ui.add_space(12.0);
        } else if self.npm_available == Some(false) && agent.package.is_some() {
            notice(ui, p, Icon::Info, Tone::Info, NPM_NOTICE);
            ui.add_space(12.0);
        }
        if let Some(note) = note {
            ui.add(egui::Label::new(muted(p, note)).wrap());
            ui.add_space(12.0);
        }
        let mut scan = false;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
            scan = TextButton::new(ButtonKind::Secondary, "Scan again").show(ui, p).clicked();
            let label = if self.details { "Hide details" } else { "Installation details" };
            self.details ^= TextButton::new(ButtonKind::Ghost, label).show(ui, p).clicked();
        });
        if self.details {
            ui.add_space(12.0);
            // The one that is selected now.
            let agent = AGENTS[self.selected];
            card(ui, p, |ui| {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Setup verifies the download before it installs the tool for your user. To install it by hand, run:",
                    ))
                    .wrap(),
                );
                ui.add_space(8.0);
                command_box(ui, p, &agent.command());
                ui.add_space(10.0);
                if agent.package.is_some() {
                    ui.add(
                        egui::Label::new(muted(
                            p,
                            "It needs Node.js with npm. Setup runs npm with the verified file in place of the package name. If the tool is missing afterwards, check that your user programs folder is on PATH.",
                        ))
                        .wrap(),
                    );
                    ui.add_space(10.0);
                }
                if let Ok((_, sha)) = agent.artifact() {
                    ui.horizontal(|ui| {
                        ui.label(muted(p, "SHA-256 of the download"));
                        copy_button(ui, p, "Copy SHA-256", sha);
                    });
                    ui.add_space(2.0);
                    ui.add(egui::Label::new(RichText::new(sha).font(ui_mono(12.0)).color(p.foreground)).wrap());
                }
            });
        }
        scan
    }

    pub fn begin(&mut self, ctx: &egui::Context) {
        if cfg!(test) || self.running() {
            return;
        }
        let agent = AGENTS[self.selected];
        let (tx, rx) = mpsc::channel();
        self.updates = Some(rx);
        self.error = None;
        self.progress = "Checking requirements".into();
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("hexu-ui-agent-install".into())
            .spawn(move || {
                let done = install(agent, &|text| {
                    let _ = tx.send(Update::Status(text));
                    ctx.request_repaint();
                });
                let _ = tx.send(Update::Finished(done));
                ctx.request_repaint();
            });
    }

    #[cfg(test)]
    pub(super) fn simulate_rescan(&mut self, tools: Vec<Tool>) {
        let (send, recv) = mpsc::channel();
        self.updates = Some(recv);
        send.send(Update::Finished(Ok(tools))).unwrap();
    }

    pub fn poll(&mut self) -> Option<Vec<Tool>> {
        while let Some(rx) = &self.updates {
            match rx.try_recv() {
                Ok(Update::Status(status)) => self.progress = status,
                Err(mpsc::TryRecvError::Empty) => break,
                result => {
                    self.updates = None;
                    match result {
                        Ok(Update::Finished(Ok(tools))) => {
                            self.error = (!tools.iter().any(|t| t.installed() && t.id == AGENTS[self.selected].id))
                                .then_some(NOT_FOUND);
                            return Some(tools);
                        }
                        Ok(Update::Finished(Err(reason))) => self.error = Some(reason),
                        _ => self.error = Some(INSTALL),
                    }
                }
            }
        }
        None
    }
}

#[cfg(target_arch = "wasm32")]
fn fetch(_agent: Agent, _path: &Path, _report: &dyn Fn(String)) -> Result<(), Failure> {
    Err(INSTALL)
}

#[cfg(not(target_arch = "wasm32"))]
fn fetch(agent: Agent, path: &Path, report: &dyn Fn(String)) -> Result<(), Failure> {
    if cfg!(test) {
        return Err(INSTALL);
    }
    let (url, expected) = agent.artifact()?;
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(300)))
        .timeout_per_read(Some(Duration::from_secs(30)))
        .build();
    report("Downloading the installer".into());
    let response = ureq::Agent::new_with_config(config)
        .get(&url)
        .call()
        .map_err(|_| NETWORK)?;
    let mut body = response.into_body().into_with_config().limit(1 << 30).reader();
    let mut file = fs::File::create_new(path).map_err(|_| WRITE)?;
    let mut hash = Sha256::new();
    let mut buffer = [0; 65536];
    let mut total = 0usize;
    loop {
        let n = body.read(&mut buffer).map_err(|_| NETWORK)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        file.write_all(&buffer[..n]).map_err(|_| WRITE)?;
        if total >> 22 != (total + n) >> 22 {
            report(format!("Downloaded {} MB", (total + n) >> 20));
        }
        total += n;
    }
    report("Checking the download".into());
    let actual: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err(VERIFY);
    }
    file.sync_all().map_err(|_| WRITE)
}

fn install(agent: Agent, report: &dyn Fn(String)) -> Result<Vec<Tool>, Failure> {
    if cfg!(test) {
        return Err(INSTALL);
    }
    let home = crate::plugins::real_user_home();
    if !home.is_absolute() {
        return Err(WRITE);
    }
    let prefix = if cfg!(windows) && agent.package.is_some() {
        crate::host::folder("APPDATA").ok_or(WRITE)?.join("npm")
    } else {
        home.join(".local")
    };
    let bin = prefix.join("bin");
    let npm = if agent.package.is_some() {
        Some(discovery::npm(&home).ok_or(NPM)?)
    } else {
        None
    };
    fs::create_dir_all(&bin).map_err(|_| WRITE)?;
    let dir = bin.join(format!(".hexu-ui-{}-{}", agent.id, std::process::id()));
    fs::create_dir(&dir).map_err(|_| WRITE)?;
    let file = dir.join(if npm.is_some() { "package.tgz" } else { "grok" });
    let result: Result<(), Failure> = (|| {
        fetch(agent, &file, report)?;
        report("Installing for your user account".into());
        if let Some(npm) = npm {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let paths = npm
                .parent()
                .into_iter()
                .map(Path::to_owned)
                .chain(std::env::split_paths(&path));
            let expanded = std::env::join_paths(paths).map_err(|_| NPM)?;
            let mut command = crate::host::command(npm, &[]);
            command.env("PATH", expanded);
            command
                .current_dir(&dir)
                .args([
                    "install",
                    "--global",
                    "--no-fund",
                    "--no-audit",
                    "--registry=https://registry.npmjs.org",
                    "--prefix",
                ])
                .arg(&prefix)
                .arg(&file);
            use std::process::Stdio;
            let mut child = command
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| INSTALL)?;
            let deadline = crate::time::Instant::now() + Duration::from_secs(300);
            loop {
                if let Ok(Some(status)) = child.try_wait() {
                    if status.success() {
                        break;
                    }
                    return Err(INSTALL);
                }
                if crate::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(INSTALL);
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        } else {
            #[cfg(unix)]
            fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|_| WRITE)?;
            fs::hard_link(&file, bin.join(format!("grok{}", std::env::consts::EXE_SUFFIX))).map_err(|_| WRITE)?;
        }
        Ok(())
    })();
    let _ = fs::remove_file(&file);
    let _ = fs::remove_dir(&dir);
    result?;
    report("Looking for your new coding tool".into());
    Ok(discovery::scan())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn actions_only_offer_verified_packages_and_cannot_launch_during_tests() {
        for agent in AGENTS {
            let (url, hash) = agent.artifact().unwrap();
            assert!(url.starts_with("https://") && hash.len() == 64);
            assert!(hash.bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(agent.command().contains(agent.id));
            assert!(install(agent, &|_| panic!("unexpected installer")).is_err());
        }
    }

    #[test]
    fn failure_can_retry_and_success_returns_the_new_scan() {
        let mut installer = Installer {
            selected: 1,
            ..Default::default()
        };
        let (send, rx) = mpsc::channel();
        installer.updates = Some(rx);
        send.send(Update::Status("Checking requirements".into())).unwrap();
        assert!(installer.poll().is_none());
        assert_eq!(installer.progress, "Checking requirements");
        assert_eq!(installer.primary(), "Installing");
        send.send(Update::Finished(Err(NPM))).unwrap();
        assert!(installer.poll().is_none());
        assert!(!installer.running());
        assert_eq!(installer.primary(), "Retry");
        assert_eq!(installer.error, Some(NPM));
        let (send, rx) = mpsc::channel();
        installer.updates = Some(rx);
        send.send(Update::Finished(Ok(vec![]))).unwrap();
        assert!(installer.poll().unwrap().is_empty());
        assert_eq!(installer.error, Some(NOT_FOUND));
        let (send, rx) = mpsc::channel();
        installer.updates = Some(rx);
        send.send(Update::Finished(Ok(vec![discovery::fixture("codex", false)])))
            .unwrap();
        assert_eq!(installer.poll().unwrap()[0].id, "codex");
        assert!(!installer.running() && installer.error.is_none());
    }

    #[test]
    fn panel_selection_and_retry_help_are_visible() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut installer = Installer {
            error: Some(NPM),
            ..Default::default()
        };
        let mut frame = |events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| _ = installer.show(ui, &state.palette, None));
            output.textures_delta.clear();
            output.shapes
        };
        let shapes = frame(vec![]);
        let position = |name: &str| {
            shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos + text.galley.size() * 0.5),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        for agent in AGENTS {
            position(agent.name);
        }
        position(NPM);
        let pos = position("Codex");
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        assert_eq!(AGENTS[installer.selected].id, "codex");
        assert!(installer.error.is_none());
    }

    #[test]
    fn missing_npm_selects_grok_and_warns_before_installing_npm_tools() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut installer = Installer::default();
        assert_eq!(installer.selected_id(), "claude");
        installer.set_npm_available(false);
        assert_eq!(installer.selected_id(), "grok");

        let mut frame = |events| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| _ = installer.show(ui, &state.palette, None));
            output.textures_delta.clear();
            output.shapes
        };
        let shapes = frame(vec![]);
        let position = |name: &str| {
            shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == name => Some(text.pos + text.galley.size() * 0.5),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        assert!(!shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == NPM_NOTICE)));
        let claude = position("Claude Code");
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(claude),
                egui::Event::PointerButton {
                    pos: claude,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ]);
        }
        let after = frame(vec![]);
        assert!(after.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == NPM_NOTICE)));
        assert_eq!(installer.selected_id(), "claude");
        installer.set_npm_available(false);
        assert_eq!(installer.selected_id(), "claude");
    }
}
