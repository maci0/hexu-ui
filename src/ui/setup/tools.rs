//! Local tool choices and sequential sign-ins. Only the explicit primary action starts a batch.

use crate::accounts::{
    AccountTask, PLUGIN,
    discovery::{self, Choice, Handoff, Tool},
};
use super::provider_row;
use crate::display::home_relative;
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use crate::ui::settings::row_rule;
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, badge, card, loading_mark, loading_row, muted, notice, segmented_control,
};
use egui::Ui;
use std::sync::mpsc::{self, Receiver};
use crate::time::{Duration, Instant};

enum Pending {
    Copy(Receiver<Option<Handoff>>),
    Register {
        call: u64,
        _handoff: Handoff,
        deadline: Instant,
    },
    Login(u64),
}

#[derive(Default)]
pub(super) struct Tools {
    tools: Vec<Tool>,
    scan: Option<Receiver<(Vec<Tool>, bool)>>,
    started: bool,
    installer: super::install::Installer,
    pending: Option<Pending>,
    running: bool,
    error: Option<&'static str>,
    server: Option<String>,
}

fn local_server(state: &AppState) -> Option<&str> {
    let ConnectionState::Connected(info) = &state.connection else {
        return None;
    };
    let conn = crate::connection::Connection::parse(&state.daemon_url).ok()?;
    let loopback = matches!(conn.url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
    (loopback
        && !info.server_id.is_empty()
        && conn.relay.is_none()
        && !state.is_remote_host()
        && state.sees_processes()
        && state.has_plugin(PLUGIN))
    .then_some(info.server_id.as_str())
}

impl Tools {
    fn scan(&mut self, ctx: &egui::Context) {
        self.started = true;
        if cfg!(test) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        self.scan = Some(rx);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-coding-tools".into())
            .spawn(move || {
                let home = crate::plugins::real_user_home();
                let has_npm = home.is_absolute() && discovery::npm(&home).is_some();
                let _ = tx.send((discovery::scan(), has_npm));
                ctx.request_repaint();
            });
    }

    pub(super) fn empty(&self) -> bool {
        self.started && self.scan.is_none() && !self.tools.iter().any(|tool| tool.installed())
    }

    pub(super) fn installing(&self) -> bool {
        self.installer.running()
    }

    pub(super) fn busy(&self) -> bool {
        self.running
    }

    pub(super) fn skip(&mut self) {
        if !self.running {
            self.error = None;
            for tool in &mut self.tools {
                tool.select(Choice::Skip);
            }
        }
    }

    fn selected(&self) -> Option<usize> {
        self.tools.iter().position(|t| !t.added && t.choice != Choice::Skip)
    }

    pub(super) fn primary(&self) -> Option<&'static str> {
        if self.empty() {
            return Some(self.installer.primary());
        }
        if self.running {
            return Some("Adding accounts");
        }
        let tool = &self.tools[self.selected()?];
        Some(if self.error.is_some() {
            "Retry"
        } else if tool.choice == Choice::Fresh {
            "Sign in now"
        } else {
            "Add accounts"
        })
    }

    pub(super) fn summary(&self) -> String {
        let added = self
            .tools
            .iter()
            .filter(|t| t.added)
            .map(|t| t.name)
            .collect::<Vec<_>>();
        if added.is_empty() {
            "No accounts added".into()
        } else {
            added.join(", ")
        }
    }

    fn failed(&mut self, text: &'static str) {
        self.running = false;
        self.pending = None;
        self.error = Some(text);
    }

    fn complete(&mut self) {
        if let Some(index) = self.selected() {
            self.tools[index].added = true;
        }
        self.pending = None;
        self.running = self.selected().is_some();
    }

    pub(super) fn answered(&mut self, call: u64, added: bool) {
        if matches!(&self.pending, Some(Pending::Register { call: active, .. }) if call == *active) {
            if added {
                self.complete();
            } else {
                self.failed("We couldn’t add this sign-in. Check Subscriptions for an existing account or choose Sign in fresh.");
            }
        }
    }

    pub(super) fn begin(&mut self, ctx: &egui::Context, state: &AppState) {
        if self.empty() {
            self.installer.begin(ctx);
            return;
        }
        self.server = local_server(state).map(str::to_owned);
        self.running = true;
        self.error = None;
        ctx.request_repaint();
    }

    pub(super) fn poll(&mut self, ctx: &egui::Context, state: &mut AppState) {
        if !self.started {
            self.scan(ctx);
        }
        if let Some(rx) = &self.scan {
            match rx.try_recv() {
                Ok((mut found, has_npm)) => {
                    for tool in &mut found {
                        tool.added = self.tools.iter().any(|old| old.family() == tool.family() && old.added);
                    }
                    self.tools = found;
                    self.installer.set_npm_available(has_npm);
                    self.scan = None;
                    self.error = None;
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(_) => {
                    self.scan = None;
                    self.error =
                        Some("We couldn’t check this computer. Scan again or add accounts later in Subscriptions.");
                }
            }
        }
        if let Some(mut tools) = self.installer.poll() {
            if local_server(state).is_some() {
                for tool in tools
                    .iter_mut()
                    .filter(|tool| tool.id == self.installer.selected_id() && tool.installed() && !tool.signed_in)
                {
                    tool.select(Choice::Fresh);
                }
                state.refresh();
            }
            self.tools = tools;
        }
        if !self.running {
            return;
        }
        if self.server.is_none() || local_server(state) != self.server.as_deref() {
            if matches!(self.pending, Some(Pending::Login(_))) {
                state.account_dialog = None;
            }
            self.failed("The connection changed. Reconnect before adding accounts.");
            return;
        }
        let Some(index) = self.selected() else {
            self.running = false;
            return;
        };
        let tool = &self.tools[index];
        match &self.pending {
            Some(Pending::Copy(rx)) => match rx.try_recv() {
                Ok(Some(handoff)) => {
                    let call = state.import_sign_in(&handoff.ticket);
                    let deadline = Instant::now() + Duration::from_secs(90);
                    self.pending = Some(Pending::Register {
                        call,
                        _handoff: handoff,
                        deadline,
                    });
                    ctx.request_repaint_after(Duration::from_secs(90));
                }
                Err(mpsc::TryRecvError::Empty) => {}
                _ => self.failed("That sign-in is no longer available. Sign in fresh or skip this tool."),
            },
            Some(Pending::Register { deadline, .. }) => {
                if Instant::now() >= *deadline {
                    self.failed("We couldn’t confirm the import. Check Subscriptions before trying again.");
                } else {
                    ctx.request_repaint_after(deadline.saturating_duration_since(Instant::now()));
                }
            }
            Some(Pending::Login(before)) if state.account_dialog.is_none() => {
                if state.account_changes.completed_sign_ins != *before {
                    self.complete();
                    ctx.request_repaint();
                } else {
                    self.failed("Sign-in was canceled. Try again or skip this tool.");
                }
            }
            Some(Pending::Login(_)) => {}
            None if tool.choice == Choice::Fresh && tool.can_sign_in() => {
                self.pending = Some(Pending::Login(state.account_changes.completed_sign_ins));
                state.open_account_dialog(AccountTask::SignIn, tool.family().into(), None);
                ctx.request_repaint();
            }
            None if tool.can_reuse() && state.subscriptions.local_sign_in_import => {
                self.pending = Some(Pending::Copy(discovery::prepare(tool.clone(), ctx.clone())));
                ctx.request_repaint();
            }
            None => self.failed("This version of Subscriptions needs a fresh sign-in."),
        }
    }

    pub(super) fn show(&mut self, ui: &mut Ui, p: &Palette, state: &mut AppState) {
        if self.scan.is_some() {
            card(ui, p, |ui| {
                loading_row(ui, p, "Checking this computer for coding tools…");
            });
            return;
        }
        let online = local_server(state).is_some();
        let can_reuse = online && state.subscriptions.local_sign_in_import;
        if !self.running && self.selected().is_some() && !online {
            self.skip();
        }
        if self.empty() {
            if let Some(error) = self.error {
                notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
                ui.add_space(12.0);
            }
            let found = self.tools.iter().map(|t| t.name).collect::<Vec<_>>().join(", ");
            let note = format!("Saved sign-ins found for {found}. You can choose whether to reuse them after installation.");
            if self.installer.show(ui, p, (!found.is_empty()).then_some(note.as_str())) {
                self.scan(ui.ctx());
            }
            return;
        }
        let has_import = self.tools.iter().any(|t| !t.added && t.can_reuse());
        let has_login = self.tools.iter().any(|t| !t.added && t.can_sign_in());
        if !online {
            let hint = if state.is_remote_host() {
                "Local sign-ins stay here. Add accounts on the other computer in Subscriptions."
            } else if !matches!(state.connection, ConnectionState::Connected(_)) {
                "Go back to connect this computer or add accounts later in Subscriptions."
            } else {
                "Subscriptions isn’t ready here. Enable it in Settings → Plugins and run setup again."
            };
            notice(ui, p, Icon::Info, Tone::Info, hint);
            ui.add_space(12.0);
        } else if has_login {
            if has_import && !can_reuse {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "This version of Subscriptions supports fresh sign-in. Update hexu to reuse sign-ins.",
                    ))
                    .wrap(),
                );
            } else if has_import {
                ui.add(
                    egui::Label::new(muted(
                        p,
                        "Reuse copies the current sign-in into a private profile. You may need to sign in again when it expires.",
                    ))
                    .wrap(),
                );
            }
            ui.add_space(10.0);
            ui.add_enabled_ui(!self.running, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(8.0, 6.0);
                    for (choice, label) in [
                        (Choice::Reuse, "Reuse all"),
                        (Choice::Fresh, "Sign in fresh to all"),
                        (Choice::Skip, "Skip all"),
                    ] {
                        if choice == Choice::Reuse && !(has_import && can_reuse) {
                            continue;
                        }
                        if TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked() {
                            self.error = None;
                            for tool in &mut self.tools {
                                tool.select(choice);
                            }
                        }
                    }
                });
            });
            ui.add_space(12.0);
        }
        let running = self.running;
        let active = running.then(|| self.selected()).flatten();
        let mut picked = None;
        card(ui, p, |ui| {
            for (index, tool) in self.tools.iter().enumerate() {
                if index > 0 {
                    row_rule(ui, p);
                }
                let at = tool.installation.as_ref().map(|found| home_relative(&found.path)).unwrap_or_default();
                let detail = if tool.added {
                    "Its account is in Subscriptions.".to_owned()
                } else if active == Some(index) {
                    "Adding the account…".to_owned()
                } else if !tool.installed() {
                    "Sign-in found. Install the tool to use it.".to_owned()
                } else if !tool.can_sign_in() {
                    match tool.id {
                        "pi" => "Use /login in Pi or add an API key in Subscriptions.",
                        "opencode" => "Open OpenCode and type /connect to choose a provider.",
                        _ => "Manage this sign-in in the tool itself.",
                    }
                    .to_owned()
                } else if tool.id == "claude" && online && cfg!(target_os = "macos") {
                    "Use a fresh sign-in to keep your Keychain login private.".to_owned()
                } else if tool.signed_in {
                    format!("Existing sign-in found · {at}")
                } else {
                    format!("No saved sign-in · {at}")
                };
                ui.push_id(tool.id, |ui| {
                    provider_row(ui, p, tool.family(), (tool.name, &detail), |ui| {
                        if tool.added {
                            badge(ui, p, Tone::Success, "Added");
                        } else if active == Some(index) {
                            loading_mark(ui, p);
                        } else if !tool.installed() {
                            badge(ui, p, Tone::Warning, "Not installed");
                        } else if !tool.can_sign_in() || !online {
                            badge(ui, p, Tone::Neutral, "Installed");
                        } else {
                            if running {
                                ui.disable();
                            }
                            let choices = [(Choice::Reuse, "Reuse"), (Choice::Fresh, "Sign in fresh"), (Choice::Skip, "Skip")];
                            let options = if tool.can_reuse() && can_reuse { &choices[..] } else { &choices[1..] };
                            if let Some(choice) = segmented_control(ui, p, options, tool.choice) {
                                picked = Some((index, choice));
                            }
                        }
                    });
                });
            }
        });
        if let Some((index, choice)) = picked {
            self.tools[index].select(choice);
            self.error = None;
        }
        ui.add_space(12.0);
        if let Some(text) = self.error {
            notice(ui, p, Icon::CircleAlert, Tone::Danger, text);
        } else if self.selected().is_some() {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Accounts are added now. You can remove them later in Subscriptions.",
                ))
                .wrap(),
            );
        } else if !self.running && TextButton::new(ButtonKind::Secondary, "Scan again").show(ui, p).clicked() {
            self.scan(ui.ctx());
            if matches!(state.connection, ConnectionState::Connected(_)) {
                state.refresh();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::UiCommand;
    use crate::plugins::PluginListItem;
    use serde_json::json;

    fn local(state: &mut AppState) {
        state.daemon_url = "ws://127.0.0.1:45781/ws".into();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo {
            server_id: "fixture".into(),
            hostname: state.processes.hostname().into(),
            ..Default::default()
        });
        state.plugins.push(PluginListItem {
            id: PLUGIN.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        state.subscriptions.local_sign_in_import = true;
    }

    #[test]
    fn empty_step_offers_install_then_only_the_chosen_tool_is_ready_to_sign_in() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        local(&mut state);
        let mut tools = Tools::default();
        tools.poll(&ctx, &mut state);
        assert!(tools.empty());
        assert_eq!(tools.primary(), Some("Install and set up"));
        tools.begin(&ctx, &state);
        assert!(!tools.installing());
        tools.installer.simulate_rescan(vec![
            discovery::fixture("claude", false),
            discovery::fixture("codex", false),
        ]);
        assert!(tools.installing());
        tools.poll(&ctx, &mut state);
        assert!(!tools.empty() && !tools.installing());
        assert_eq!(tools.primary(), Some("Sign in now"));
        assert_eq!(tools.tools[0].choice, Choice::Fresh);
        assert_eq!(tools.tools[1].choice, Choice::Skip);
        assert!(state.account_dialog.is_none());
        tools.skip();
        assert!(tools.primary().is_none() && !tools.busy());
    }

    #[test]
    fn each_tool_says_where_it_is_and_what_happened_to_its_account() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        local(&mut state);
        let mut added = discovery::fixture("grok", true);
        added.added = true;
        let mut missing = discovery::fixture("claude", true);
        missing.installation = None;
        let mut tools = Tools {
            started: true,
            tools: vec![discovery::fixture("codex", true), added, missing, discovery::fixture("pi", false)],
            ..Default::default()
        };
        let p = state.palette;
        let mut out = ctx.run_ui(Default::default(), |ui| tools.show(ui, &p, &mut state));
        out.textures_delta.clear();
        let texts: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        for text in [
            "Existing sign-in found · codex",
            "Added",
            "Not installed",
            "Use /login in Pi or add an API key in Subscriptions.",
            "Reuse all",
        ] {
            assert!(texts.iter().any(|shown| shown == text), "{text:?} is missing: {texts:?}");
        }
    }

    #[test]
    fn bulk_choice_supports_overrides_and_only_sends_the_handoff_ticket() {
        let ctx = egui::Context::default();
        let (mut state, mut sent) = crate::session_import::tests::connected(&[]);
        local(&mut state);
        let mut wizard = super::super::Wizard::new(&state.config);
        let tools = &mut wizard.tools;
        tools.started = true;
        tools.tools = vec![
            discovery::fixture("codex", true),
            discovery::fixture("grok", true),
            discovery::fixture("claude", false),
        ];
        assert!(tools.selected().is_none());
        for tool in &mut tools.tools {
            tool.select(Choice::Reuse);
        }
        assert_eq!(tools.tools[2].choice, Choice::Skip);
        tools.tools[1].select(Choice::Skip);
        tools.tools[2].select(Choice::Fresh);
        tools.begin(&ctx, &state);
        let (tx, rx) = mpsc::channel();
        tools.pending = Some(Pending::Copy(rx));
        tx.send(Some(discovery::handoff("setup-fixture"))).unwrap();
        tools.poll(&ctx, &mut state);
        let call = std::iter::from_fn(|| sent.try_recv().ok())
            .find_map(|cmd| match cmd {
                UiCommand::PluginCall {
                    method,
                    plugin_id,
                    call,
                    input,
                } => {
                    assert_eq!(plugin_id, PLUGIN);
                    assert_eq!(method, "subscriptions.accounts.import");
                    assert_eq!(input, json!({"path":"setup-fixture"}));
                    Some(call)
                }
                _ => None,
            })
            .unwrap();
        tools.answered(call + 1, true);
        assert!(!tools.tools[0].added);
        tools.answered(call, true);
        tools.poll(&ctx, &mut state);
        assert!(tools.tools[0].added && !tools.tools[1].added);
        assert!(matches!(sent.try_recv(), Ok(UiCommand::PluginRpc { method, input, .. })
            if method == "subscriptions.login.start" && input == json!({"family":"claude","method":"code"})));
        state.account_answered(
            "subscriptions.login.start",
            Ok(&json!({"id":"l","step":"done","family":"claude","method":"code"})),
        );
        tools.poll(&ctx, &mut state);
        assert!(tools.tools[2].added && !tools.busy() && tools.primary().is_none());
        assert!(sent.try_recv().is_err());
    }

    #[test]
    fn managed_accounts_arrive_in_the_subscriptions_view_and_older_plugins_fail_closed() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        local(&mut state);
        state.handle_plugin_rpc_response(
            PLUGIN,
            "subscriptions.state",
            false,
            json!({
                "localSignInImport":true,
                "accounts":[{"family":"grok","kind":"managed","id":"grok-fixture","label":"Work","status":"ready"}]
            }),
        );
        assert_eq!(state.subscriptions.accounts.len(), 1);
        let account = &state.subscriptions.accounts[0];
        assert_eq!(
            (&*account.id, &*account.family, &*account.kind),
            ("grok-fixture", "grok", "managed")
        );
        assert!(state.subscriptions.local_sign_in_import);
        state.handle_plugin_rpc_response(PLUGIN, "subscriptions.state", false, json!({"accounts":[]}));
        assert!(!state.subscriptions.local_sign_in_import);
        let mut tools = Tools {
            started: true,
            tools: vec![discovery::fixture("grok", true)],
            ..Default::default()
        };
        tools.tools[0].select(Choice::Reuse);
        tools.begin(&ctx, &state);
        tools.poll(&ctx, &mut state);
        assert!(tools.error.is_some() && tools.pending.is_none());
        assert!(state.account_dialog.is_none());
    }

    #[test]
    fn offline_or_changed_host_cannot_receive_a_local_import() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        local(&mut state);
        let mut tools = Tools {
            started: true,
            tools: vec![discovery::fixture("grok", true)],
            ..Default::default()
        };
        tools.tools[0].select(Choice::Reuse);
        tools.begin(&ctx, &state);
        state.daemon_url = "wss://remote.invalid/ws".into();
        tools.poll(&ctx, &mut state);
        assert!(tools.error.is_some() && tools.pending.is_none());
        assert!(!tools.tools[0].added);
        assert!(local_server(&state).is_none());
    }
}
