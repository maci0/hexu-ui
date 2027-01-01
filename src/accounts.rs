//! Changes of subscription accounts: what the page asks `subscriptions` for, and the dialog
//! that is open for it.

mod forms;
pub(crate) mod discovery;
pub use forms::{Editor, Form};

use crate::client::UiCommand;
use crate::display::{plural, provider_label};
use crate::plugins::{LoginView, SubscriptionAccount};
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use serde_json::{Value, json};
use crate::time::{Duration, Instant};

pub const PLUGIN: &str = "subscriptions";
/// The families that `subscriptions.login.start` signs in. The others take an API key.
pub const SIGN_IN_FAMILIES: [&str; 5] = ["claude", "codex", "grok", "antigravity", "muse"];
/// The longest name of an account, in UTF-16 units.
pub const LONGEST_NAME: usize = 40;
const NOT_MOVED: &str = "Account updated, but its agents did not move";
const POLL: Duration = Duration::from_millis(1500);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AccountTask {
    Edit(Editor),
    Rename,
    Remove,
    Redeem,
    ResetBrowserProfile,
    /// Of a new account, or again.
    SignIn,
}

impl AccountTask {
    const fn method(self) -> &'static str {
        match self {
            Self::Edit(_) => "",
            Self::Rename => "subscriptions.accounts.rename",
            Self::Remove => "subscriptions.accounts.remove",
            Self::Redeem => "subscriptions.accounts.redeem",
            Self::ResetBrowserProfile => "subscriptions.accounts.browser_profile.reset",
            Self::SignIn => "subscriptions.login.start",
        }
    }
}

pub struct AccountDialog {
    pub form: Form,
    pub task: AccountTask,
    pub family: String,
    /// Not there while a new account signs in.
    pub account_id: Option<String>,
    pub label: String,
    /// The new name, or the code from the sign-in page.
    pub text: String,
    /// The plugin has yet to answer.
    pub busy: bool,
    pub error: Option<String>,
    pub login: Option<LoginView>,
    /// True while the user is completing this sign-in inside the isolated in-app browser.
    pub in_browser: bool,
    /// True once an isolated in-app browser tab has been auto-opened for the current login.
    pub opened_in_browser: bool,
    pub(crate) opening: Option<std::sync::mpsc::Receiver<bool>>,
    polled: Option<Instant>,
}

/// Changes that the page showed before the plugin made them.
#[derive(Default)]
pub struct AccountChanges {
    pub(crate) completed_sign_ins: u64,
    pub dashboard: crate::ui::plugins::Dashboard,
    pub order: Value,
    command: Option<(String, String)>,
    before: Option<Vec<SubscriptionAccount>>,
    /// Sign-ins whose dialog was closed before the plugin named them.
    abandoned: u32,
    /// In-flight dialog RPCs abandoned when a busy dialog was closed (`method` -> count),
    /// preventing their late replies from corrupting a newly opened dialog.
    abandoned_methods: std::collections::HashMap<String, u32>,
    /// Number of optimistic account mutations currently awaiting plugin replies.
    pub(crate) in_flight_mutations: u32,
    /// Agents currently awaiting a `subscriptions.agents.account` switch reply.
    pub(crate) switching_agents: std::collections::HashSet<String>,
    /// Active isolated in-app browser logins keyed by login ID (covers built-in and compiled UIs).
    pub(crate) isolated_logins: std::collections::HashMap<String, LoginView>,
}

/// Resolves the sign-in URL for `login` and whether the flow asks the user to paste a code.
pub(crate) fn login_sign_in_link(login: &LoginView) -> (Option<&str>, bool) {
    let (url, code_url) = (login.url.as_deref(), login.code_url.as_deref());
    let pastes = matches!(login.family.as_str(), "claude" | "antigravity")
        && (login.method == "code" || url.is_none())
        && code_url.is_some();
    (if pastes { code_url } else { url.or(code_url) }, pastes)
}

impl AppState {
    pub(crate) fn ask_accounts(&self, method: &str, input: Value) {
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: method.into(),
            input,
        });
    }

    /// Asks `paseo-subscriptions` for an account's isolated browser profile metadata so hexu-ui can
    /// open it directly in the in-app browser.
    pub fn open_account_browser_profile(&mut self, account_id: &str) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning(crate::client::NOT_CONNECTED));
            return;
        }
        self.ask_accounts(
            "subscriptions.accounts.browser_profile.open",
            json!({ "accountId": account_id }),
        );
    }

    /// Resolves a user-friendly label for an isolated browser profile belonging to `account_id`
    /// or `family`.
    pub(crate) fn isolated_profile_label(&self, account_id: Option<&str>, family: &str) -> String {
        if let Some(id) = account_id
            && let Some(account) = self.subscriptions.accounts.iter().find(|a| a.id == id)
            && !account.label.trim().is_empty()
        {
            return account.label.clone();
        }
        if let Some(id) = account_id.filter(|id| !id.trim().is_empty()) {
            return id.to_owned();
        }
        provider_label(family).to_string()
    }

    /// Records or removes `login` from the isolated-login registry and builds a validated open
    /// request if it is a waiting in-app-browser login with a URL and `browserProfileDir`.
    pub(crate) fn record_isolated_login(&mut self, login: &LoginView) {
        if login.id.is_empty() {
            return;
        }
        if login.is_open()
            && login.use_in_app_browser
            && login.browser_profile_dir.as_deref().is_some_and(|d| !d.trim().is_empty())
        {
            self.account_changes
                .isolated_logins
                .insert(login.id.clone(), login.clone());
        } else {
            self.account_changes.isolated_logins.remove(&login.id);
        }
    }

    /// Looks up a waiting isolated in-app browser login matching `url`.
    pub(crate) fn isolated_login_for_url(&self, url: &str) -> Option<(String, String, Option<String>)> {
        let trimmed = url.trim();
        let matches_login = |login: &LoginView| -> Option<(String, String, Option<String>)> {
            if !login.is_open() || !login.use_in_app_browser {
                return None;
            }
            let dir = login
                .browser_profile_dir
                .as_deref()
                .filter(|d| !d.trim().is_empty())?;
            let url_hit = login.url.as_deref() == Some(trimmed)
                || login.code_url.as_deref() == Some(trimmed);
            if !url_hit {
                return None;
            }
            let family = login.provider.as_deref().unwrap_or(&login.family);
            let label = self.isolated_profile_label(login.account_id.as_deref(), family);
            Some((dir.to_owned(), label, login.account_id.clone()))
        };
        if let Some(dialog_login) = self.account_dialog.as_ref().and_then(|d| d.login.as_ref())
            && let Some(hit) = matches_login(dialog_login)
        {
            return Some(hit);
        }
        self.subscriptions
            .logins
            .iter()
            .chain(self.account_changes.isolated_logins.values())
            .find_map(matches_login)
    }

    /// Validates and queues an isolated browser profile open for a `LoginView` if it has
    /// `useInAppBrowser: true`, `browserProfileDir`, and a sign-in link.
    pub(crate) fn maybe_queue_isolated_login_open(&mut self, login: &LoginView, fallback_label: &str) -> Result<bool, String> {
        if login.step != "waiting" || !login.use_in_app_browser {
            return Ok(false);
        }
        let Some(profile_dir) = login
            .browser_profile_dir
            .as_deref()
            .filter(|d| !d.trim().is_empty())
        else {
            return Ok(false);
        };
        let Some(link) = login_sign_in_link(login).0 else {
            return Ok(false);
        };
        let url = crate::browser::safe_isolated_profile_url(link)?;
        let validated_dir = crate::browser::validate_isolated_profile_dir(std::path::Path::new(profile_dir))?;
        let family = login.provider.as_deref().unwrap_or(&login.family);
        let label = if !fallback_label.trim().is_empty() {
            fallback_label.trim().to_owned()
        } else {
            self.isolated_profile_label(login.account_id.as_deref(), family)
        };
        self.queue_isolated_browser_open(crate::browser::IsolatedProfileOpenRequest {
            url,
            profile_dir: validated_dir,
            label,
            account_id: login.account_id.clone(),
        });
        Ok(true)
    }

    /// Handles `subscriptions.accounts.browser_profile.open` replies from both built-in and
    /// compiled Subscriptions UIs, routing directly into the isolated in-app browser.
    pub(crate) fn handle_browser_profile_open_response(&mut self, output: &Value) {
        let exists = output.get("exists").and_then(Value::as_bool).unwrap_or(false);
        let profile_dir = output
            .get("profileDir")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let account_id = output
            .get("accountId")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let provider = output
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("claude");
        if !exists || profile_dir.is_empty() {
            self.show_toast(
                Toast::warning("Browser profile missing on disk")
                    .detail("Sign in again to recreate it"),
            );
            return;
        }
        let label = self.isolated_profile_label(account_id.as_deref(), provider);
        let home_url = crate::browser::provider_browser_home_url(provider);
        match (
            crate::browser::safe_isolated_profile_url(home_url),
            crate::browser::validate_isolated_profile_dir(std::path::Path::new(profile_dir)),
        ) {
            (Ok(url), Ok(validated_dir)) => {
                self.queue_isolated_browser_open(crate::browser::IsolatedProfileOpenRequest {
                    url,
                    profile_dir: validated_dir,
                    label,
                    account_id,
                });
            }
            (Err(err), _) | (_, Err(err)) => {
                self.show_toast(
                    Toast::failed("Could not open isolated browser profile").detail(err),
                );
            }
        }
    }

    /// Shuts down any active isolated browser profile for `account_id` before profile reset or
    /// account removal.
    pub(crate) fn shutdown_account_browser_profile(&mut self, account_id: &str) {
        let profile_dir = self
            .subscriptions
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .and_then(|a| a.browser_profile.as_ref())
            .map(|bp| std::path::PathBuf::from(&bp.profile_dir));
        self.shutdown_isolated_profile(profile_dir.as_deref(), Some(account_id));
    }

    pub(crate) fn import_sign_in(&self, ticket: &str) -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1 << 63);
        let call = NEXT.fetch_add(1, Ordering::Relaxed);
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "subscriptions.accounts.import".into(),
            input: json!({ "path": ticket }),
            call,
        });
        call
    }

    pub fn switch_account(&mut self, agent_id: &str, account: Option<String>, allow_limited: bool, command: bool) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Account not switched").detail(crate::client::NOT_CONNECTED));
            return;
        }
        // Replies identify the method but omit the requesting chat.
        if !self.account_changes.switching_agents.is_empty() {
            self.show_toast(Toast::warning("An account is being switched already"));
            return;
        }
        self.account_changes.switching_agents.insert(agent_id.to_owned());
        if command {
            self.account_changes.command = Some((agent_id.to_owned(), std::mem::take(&mut self.composer_text)));
        }
        let mut input = json!({"agentId":agent_id,"accountId":account});
        if allow_limited {
            input["allowLimited"] = json!(true);
        }
        self.ask_accounts("subscriptions.agents.account", input);
        self.show_toast(Toast::working("Switching the account"));
    }

    pub fn finish_account_switch(&mut self, failed: bool) {
        self.account_changes.switching_agents.clear();
        if let Some((agent_id, text)) = self.account_changes.command.take()
            && failed
        {
            self.restore_draft(&agent_id, crate::state::ComposerDraft { text, ..Default::default() });
        }
    }

    pub fn account_command(&mut self, query: &str) {
        if query.is_empty() {
            self.composer_text.clear();
            self.open_view(crate::state::ActiveView::Subscriptions);
            return;
        }
        let Some(agent) = self.selected_agent_id.clone() else { return };
        let Some(family) = self
            .subscriptions
            .agents
            .iter()
            .find(|r| r.agent_id == agent)
            .map(|r| &r.family)
            .or_else(|| self.subscriptions.providers.get(&self.agents.get(&agent)?.snapshot.provider))
        else {
            return self.show_toast(Toast::warning("The provider of this agent has no accounts"));
        };
        if query.eq_ignore_ascii_case("default") {
            return self.switch_account(&agent, None, false, true);
        }
        let query = query.to_lowercase();
        let mut best = 4;
        let mut picked = None;
        for a in self.subscriptions.accounts.iter().filter(|a| &a.family == family) {
            let name = a.label.to_lowercase();
            let email = a.email.as_deref().unwrap_or_default().to_lowercase();
            let rank = if name == query {
                0
            } else if email == query {
                1
            } else if name.starts_with(&query) || email.starts_with(&query) {
                2
            } else if name.contains(&query) || email.contains(&query) {
                3
            } else {
                continue;
            };
            if rank < best {
                best = rank;
                picked = Some(a);
            } else if rank == best {
                picked = None;
            }
        }
        match picked {
            None => self.show_toast(Toast::warning("No single account matches").detail("Enter more of its name or email")),
            Some(a) if !a.selectable(self.subscriptions.auto_switch) => {
                self.show_toast(Toast::warning(format!("{} cannot be used now", a.label)).detail("Subscriptions shows why"))
            }
            Some(a) => self.switch_account(&agent, Some(a.id.clone()), false, true),
        }
    }

    /// Keeps the accounts as they are now, until the plugin made or refused a change.
    pub fn keep_accounts(&mut self) {
        let accounts = &self.subscriptions.accounts;
        self.account_changes.before.get_or_insert_with(|| accounts.clone());
    }

    /// The plugin sent the accounts, so nothing is left to take back.
    pub fn accounts_read(&mut self) {
        self.account_changes.before = None;
        let logins = self.subscriptions.logins.clone();
        self.account_changes.isolated_logins.retain(|id, _| {
            logins
                .iter()
                .any(|l| l.id == *id && l.is_open() && l.use_in_app_browser)
        });
        for login in &logins {
            self.record_isolated_login(login);
        }
        let mut auto_open: Option<(LoginView, String)> = None;
        {
            let Some(dialog) = &mut self.account_dialog else { return };
            let Some(login) = dialog.login.as_mut().filter(|login| login.is_open()) else { return };
            match self.subscriptions.logins.iter().find(|known| known.id == login.id) {
                Some(known) => *login = known.clone(),
                None => {
                    login.step = "failed".into();
                    login.message = Some("The daemon ended this sign-in. Start it again.".into());
                }
            }
            if login.step == "done" {
                let name = provider_label(&dialog.family);
                let is_new = dialog.account_id.is_none();
                self.account_changes.completed_sign_ins = self.account_changes.completed_sign_ins.wrapping_add(1);
                self.account_dialog = None;
                self.show_toast(Toast::done(if is_new { format!("{name} account added") } else { "Signed in".to_owned() }));
                return;
            }
            if !dialog.opened_in_browser && login.step == "waiting" && login.use_in_app_browser {
                auto_open = Some((login.clone(), dialog.label.clone()));
            }
        }
        if let Some((login, label)) = auto_open {
            match self.maybe_queue_isolated_login_open(&login, &label) {
                Ok(true) => {
                    if let Some(dialog) = &mut self.account_dialog {
                        dialog.opened_in_browser = true;
                        dialog.in_browser = true;
                    }
                }
                Ok(false) => {}
                Err(err) => {
                    if let Some(dialog) = &mut self.account_dialog {
                        dialog.opened_in_browser = true;
                        dialog.error = Some(err);
                    }
                }
            }
        }
    }

    pub fn open_account_dialog(&mut self, task: AccountTask, family: String, account: Option<&SubscriptionAccount>) {
        self.open_account_form(task, family, account, Value::Null);
    }

    pub fn open_account_form(
        &mut self,
        task: AccountTask,
        family: String,
        account: Option<&SubscriptionAccount>,
        options: Value,
    ) {
        if task == AccountTask::SignIn && self.account_changes.abandoned > 0 {
            self.show_toast(Toast::warning("The last sign-in is still being canceled").detail("Try again in a moment"));
            return;
        }
        let label = account.map(|account| account.label.clone()).unwrap_or_default();
        let mut form = Form::default();
        if let AccountTask::Edit(editor) = task {
            form.values = editor.initial(account, &family);
            if editor == Editor::Homes {
                let key = if family == "pi" { "piHomes" } else { "claudeHomes" };
                form.values["dir"] =
                    json!(self.subscriptions.setup.get(key).and_then(|v| v["dir"].as_str()).unwrap_or_default());
            }
        }
        if task == AccountTask::Edit(Editor::HideCli) {
            form.values = json!({ "hidden": !self.subscriptions.hide_cli_logins });
        }
        if task == AccountTask::Edit(Editor::Add) && self.subscriptions.isolated_browser_profiles {
            form.values["useInAppBrowser"] = json!(true);
        }
        if !options.is_null() {
            form.values = options;
        }
        let text = match task {
            AccountTask::Rename => label.clone(),
            AccountTask::Edit(Editor::Priority) => account.map(|a| a.excluded_models.join(", ")).unwrap_or_default(),
            _ => String::new(),
        };
        self.account_dialog = Some(AccountDialog {
            form,
            task,
            family,
            account_id: account.map(|account| account.id.clone()),
            text,
            label,
            busy: false,
            error: None,
            login: None,
            in_browser: false,
            opened_in_browser: false,
            opening: None,
            polled: None,
        });
        if let Some((method, input)) = self.account_dialog.as_ref().and_then(AccountDialog::preload) {
            self.submit_account_request(method, input);
        }
        if task == AccountTask::SignIn {
            // The sign-in page can answer to this computer only if the daemon runs here.
            let has_browser = self.subscriptions.browser_sign_in && self.sees_processes();
            self.start_sign_in(if has_browser { "browser" } else { "code" });
        }
    }

    fn is_dialog_ready(&mut self) -> bool {
        let is_connected = matches!(self.connection, ConnectionState::Connected(_));
        let Some(dialog) = self.account_dialog.as_mut().filter(|dialog| !dialog.busy) else { return false };
        dialog.error = (!is_connected).then(|| crate::client::NOT_CONNECTED.to_owned());
        dialog.busy = is_connected;
        is_connected
    }

    pub fn submit_account_request(&mut self, method: &'static str, input: Value) {
        if self.account_changes.abandoned_methods.contains_key(method) {
            if let Some(dialog) = &mut self.account_dialog {
                dialog.error = Some("The previous request is still in progress. Try again shortly.".into());
            }
            return;
        }
        let mut input = input;
        if let Err(error) = forms::parse_rates(&mut input) {
            if let Some(dialog) = &mut self.account_dialog {
                dialog.error = Some(error.into());
            }
            return;
        }
        if !self.is_dialog_ready() {
            return;
        }
        if let Some(dialog) = &mut self.account_dialog {
            dialog.form.pending = Some(method);
        }
        self.ask_accounts(method, input);
    }

    pub fn start_sign_in(&mut self, method: &str) {
        if !self.is_dialog_ready() {
            return;
        }
        let isolated_enabled = self.subscriptions.isolated_browser_profiles;
        let Some(dialog) = &mut self.account_dialog else { return };
        let mut input = json!({ "family": dialog.family, "method": method });
        if let Some(id) = &dialog.account_id {
            input["accountId"] = json!(id);
        }
        for key in ["proxy", "shareSessions", "scope"] {
            if let Some(value) = dialog.form.values.get(key).filter(|value| value.as_str() != Some("")) {
                input[key] = value.clone();
            }
        }
        if isolated_enabled {
            let use_in_app = dialog
                .form
                .values
                .get("useInAppBrowser")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            input["useInAppBrowser"] = json!(use_in_app);
        }
        dialog.text.clear();
        dialog.in_browser = false;
        dialog.opened_in_browser = false;
        if let Some(login) = dialog.login.take().filter(LoginView::is_open) {
            self.ask_accounts("subscriptions.login.cancel", json!({ "loginId": login.id }));
        }
        self.ask_accounts("subscriptions.login.start", input);
    }

    /// Does what the open dialog asks about.
    pub fn confirm_account_dialog(&mut self) {
        let Some((method, input, shutdown_account)) = self.account_dialog.as_ref().and_then(|dialog| {
            let text = dialog.text.trim();
            match (dialog.task, &dialog.login, &dialog.account_id) {
                (AccountTask::SignIn, Some(login), _) => {
                    Some(("subscriptions.login.code", json!({ "loginId": login.id, "code": text }), None))
                }
                (AccountTask::Rename, _, Some(id)) => {
                    Some((dialog.task.method(), json!({ "accountId": id, "label": text }), None))
                }
                (AccountTask::Edit(editor), _, _) => dialog.editor_request(editor).map(|(m, i)| (m, i, None)),
                (AccountTask::ResetBrowserProfile, _, Some(id)) => {
                    Some((dialog.task.method(), json!({ "accountId": id }), Some(id.clone())))
                }
                (AccountTask::Remove | AccountTask::Redeem, _, Some(id)) => {
                    let mut input = json!({ "accountId": id });
                    let mut shutdown = None;
                    if dialog.task == AccountTask::Remove {
                        if dialog.preload().is_some() && !dialog.form.loaded {
                            return None;
                        }
                        if dialog.form.sign_out {
                            input["signOut"] = json!(true);
                        }
                        if let Some(held) = dialog.form.result["conversations"].as_array().filter(|v| !v.is_empty()) {
                            if !dialog.form.archive {
                                return None;
                            }
                            input["archive"] = held.iter().map(|a| a["agentId"].clone()).collect();
                        }
                        shutdown = Some(id.clone());
                    } else if let Some(agent) = &dialog.form.agent {
                        input["agentId"] = json!(agent);
                    }
                    Some((dialog.task.method(), input, shutdown))
                }
                _ => None,
            }
        }) else {
            return;
        };
        if let Some(account_id) = shutdown_account {
            self.shutdown_account_browser_profile(&account_id);
        }
        self.submit_account_request(method, input);
    }

    pub fn close_account_dialog(&mut self) {
        let Some(dialog) = self.account_dialog.take() else { return };
        if dialog.task == AccountTask::SignIn {
            match dialog.login {
                Some(login) if login.is_open() => {
                    if dialog.busy {
                        *self
                            .account_changes
                            .abandoned_methods
                            .entry("subscriptions.login.code".to_owned())
                            .or_insert(0) += 1;
                    }
                    self.ask_accounts("subscriptions.login.cancel", json!({ "loginId": login.id }));
                }
                None if dialog.busy => self.account_changes.abandoned += 1,
                _ => {}
            }
        } else if dialog.busy {
            *self
                .account_changes
                .abandoned_methods
                .entry(dialog.form.pending.unwrap_or(dialog.task.method()).to_owned())
                .or_insert(0) += 1;
        }
    }

    /// Asks how an open sign-in goes on. Returns when to call this again.
    pub fn poll_sign_in(&mut self, now: Instant) -> Option<Duration> {
        let dialog = self.account_dialog.as_mut()?;
        dialog.login.as_ref().filter(|login| login.is_open())?;
        if dialog.polled.is_none_or(|at| now.duration_since(at) >= POLL) {
            dialog.polled = Some(now);
            self.ask_accounts("subscriptions.state", json!({ "refreshUsage": false }));
        }
        Some(POLL)
    }

    /// Takes the answer to a request about accounts. The state of the accounts is read after it.
    pub fn account_answered(&mut self, method: &str, result: Result<&Value, &str>) {
        if matches!(method, "settings.tile-order.read" | "settings.tile-order.write")
            && let Ok(output) = result
            && output["values"].is_object()
            && output["status"] != "invalid"
        {
            if output["values"].as_object().is_some_and(|v| !v.is_empty()) && output["status"] != "conflict" {
                self.account_changes.dashboard.use_card_order();
            }
            self.account_changes.order = output["values"].clone();
            self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
        }
        let is_start = method == "subscriptions.login.start";
        let result = if method.starts_with("subscriptions.login.") {
            result.map_err(|_| "We couldn’t finish signing in. Try again or cancel to skip.")
        } else {
            result
        };
        if is_start && self.account_changes.abandoned > 0 {
            self.account_changes.abandoned -= 1;
            if let Some(id) = result.ok().and_then(|login| login.get("id")?.as_str()) {
                self.ask_accounts("subscriptions.login.cancel", json!({ "loginId": id }));
            }
            return;
        }
        if let Some(count) = self.account_changes.abandoned_methods.get_mut(method)
            && *count > 0
        {
            *count -= 1;
            if *count == 0 {
                self.account_changes.abandoned_methods.remove(method);
            }
            return;
        }
        let optimistic = matches!(
            method,
            "subscriptions.accounts.enabled"
                | "subscriptions.accounts.default"
                | "subscriptions.accounts.next_agent"
                | "subscriptions.accounts.available"
        );
        if optimistic {
            self.account_changes.in_flight_mutations = self.account_changes.in_flight_mutations.saturating_sub(1);
        }
        let is_code = method == "subscriptions.login.code";
        let dialog = self.account_dialog.as_mut();
        let dialog =
            dialog.filter(|dialog| dialog.busy && (dialog.form.pending.unwrap_or(dialog.task.method()) == method));
        let Some(dialog) = dialog else {
            if let Err(reason) = result {
                if method == "subscriptions.login.cancel" {
                    log::warn!("could not cancel a sign-in");
                    return;
                }
                if optimistic && let Some(before) = self.account_changes.before.take() {
                    self.subscriptions.accounts = before;
                    self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
                }
                self.show_toast(Toast::failed("Account not changed").detail(reason));
                self.ask_accounts("subscriptions.state", json!({ "refreshUsage": false }));
            } else if optimistic && let Ok(output) = result {
                self.account_changes.before = None;
                if let Some(error) = output.pointer("/failed/0/error").and_then(Value::as_str) {
                    self.show_toast(Toast::warning(NOT_MOVED).detail(error));
                } else if output["deferred"].as_array().is_some_and(|items| !items.is_empty()) {
                    self.show_toast(Toast::done("Account updated").detail("Busy agents move after their turns"));
                } else {
                    self.show_toast(Toast::done("Account updated"));
                }
            }
            return;
        };
        dialog.busy = false;
        dialog.form.pending = None;
        let output = match result {
            Ok(output) => output,
            Err(reason) => {
                if method == "subscriptions.accounts.bedrock.region" {
                    dialog.form.loaded = true;
                }
                dialog.error = Some(reason.to_owned());
                return;
            }
        };
        if dialog.receive(method, output) {
            return;
        }
        if is_start || is_code {
            match serde_json::from_value::<LoginView>(output.clone()) {
                Ok(login) if login.step == "done" => {
                    let message = if dialog.account_id.is_none() {
                        format!("{} account added", provider_label(&dialog.family))
                    } else {
                        "Signed in".to_owned()
                    };
                    self.account_changes.isolated_logins.remove(&login.id);
                    self.account_changes.completed_sign_ins = self.account_changes.completed_sign_ins.wrapping_add(1);
                    self.account_dialog = None;
                    self.show_toast(Toast::done(message));
                }
                Ok(login) => {
                    let label = dialog.label.clone();
                    let should_auto_open = is_start && !dialog.opened_in_browser;
                    dialog.login = Some(login.clone());
                    dialog.text.clear();
                    dialog.polled = None;
                    self.record_isolated_login(&login);
                    if should_auto_open {
                        match self.maybe_queue_isolated_login_open(&login, &label) {
                            Ok(true) => {
                                if let Some(dialog) = &mut self.account_dialog {
                                    dialog.opened_in_browser = true;
                                    dialog.in_browser = true;
                                }
                            }
                            Ok(false) => {}
                            Err(err) => {
                                if let Some(dialog) = &mut self.account_dialog {
                                    dialog.opened_in_browser = true;
                                    dialog.error = Some(err);
                                }
                            }
                        }
                    }
                }
                Err(_) => {
                    dialog.error = Some("We couldn’t read the sign-in response. Try again.".into())
                }
            }
            return;
        }
        let toast = match dialog.task {
            AccountTask::Rename => Toast::done(format!("Renamed to {}", dialog.text.trim())),
            AccountTask::Edit(editor) => {
                if let Some(warning) = output["warning"].as_str() {
                    Toast::warning(warning)
                } else if let Some(error) = output.pointer("/moves/failed/0/error").and_then(Value::as_str) {
                    Toast::warning(NOT_MOVED).detail(error)
                } else if editor == Editor::Backups {
                    let count = output["accounts"].as_u64().unwrap_or_default() as usize;
                    Toast::done(format!("Restored {}", plural(count, "account")))
                } else if editor == Editor::Fork {
                    Toast::done(format!("Continued in “{}”", output["title"].as_str().unwrap_or("a new agent")))
                } else {
                    Toast::done(format!("{} updated", editor.title()))
                }
            }
            AccountTask::Remove => Toast::done(format!("Removed {}", dialog.label)),
            AccountTask::ResetBrowserProfile => {
                let id = dialog.account_id.clone();
                let label = dialog.label.clone();
                if let Some(account_id) = id {
                    self.shutdown_account_browser_profile(&account_id);
                }
                Toast::done(format!("Cleared browser profile for {label}"))
            }
            _ => match output.get("message").and_then(Value::as_str) {
                Some(message) => Toast::note(message),
                None => Toast::warning("The plugin did not say whether it used the reset").detail("Refresh the usage to check"),
            },
        };
        self.account_dialog = None;
        self.show_toast(toast);
    }

    /// The daemon will not answer what was asked before the connection dropped.
    pub fn accounts_disconnected(&mut self) {
        self.account_changes.abandoned = 0;
        self.account_changes.abandoned_methods.clear();
        self.account_changes.in_flight_mutations = 0;
        self.finish_account_switch(true);
        if let Some(before) = self.account_changes.before.take() {
            self.subscriptions.accounts = before;
            self.subscriptions_revision = self.subscriptions_revision.wrapping_add(1);
        }
        let Some(dialog) = self.account_dialog.as_mut().filter(|dialog| dialog.busy) else { return };
        dialog.busy = false;
        dialog.form.pending = None;
        dialog.error = Some(match dialog.task {
            // A second try could use up another one.
            AccountTask::Redeem => {
                "The connection dropped. The reset may be used already, so check the limits first.".into()
            }
            _ => "The connection dropped. Check the account before you try again.".into(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use tokio::sync::mpsc::UnboundedReceiver;

    struct Page {
        state: AppState,
        sent: UnboundedReceiver<UiCommand>,
        events: crossbeam_channel::Sender<DaemonEvent>,
    }

    impl Page {
        fn new() -> Self {
            let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            let mut state = AppState::new(
                "ws://elsewhere.invalid/ws".into(),
                None,
                crate::theme::ThemeKind::HexuDark,
                fastframe_text::detect(),
                Some(DaemonClientHandle { cmd_tx, event_rx }),
                crate::config::AppConfig::default(),
            );
            state.connection = ConnectionState::Connected(Default::default());
            let mut page = Self { state, sent, events };
            page.accounts(json!([]));
            page
        }

        fn accounts(&mut self, logins: Value) {
            let accounts = json!([{ "id": "main", "family": "claude", "label": "Main", "kind": "main", "isDefault": true },
                { "id": "work", "family": "claude", "label": "Work", "kind": "added" }]);
            self.answer("subscriptions.state", Ok(json!({ "accounts": accounts, "logins": logins })));
        }

        fn answer(&mut self, method: &str, result: Result<Value, &str>) {
            let (plugin_id, method, refresh_usage) = (PLUGIN.to_owned(), method.to_owned(), false);
            let event = match result {
                Ok(output) => DaemonEvent::PluginRpcResponse { plugin_id, method, refresh_usage, output },
                Err(reason) => DaemonEvent::PluginRpcFailed { plugin_id, method, refresh_usage, reason: reason.into() },
            };
            self.events.send(event).unwrap();
            self.state.drain_daemon_events(&egui::Context::default());
        }

        fn open(&mut self, task: AccountTask, id: Option<&str>) {
            let account =
                self.state.subscriptions.accounts.iter().find(|account| Some(account.id.as_str()) == id).cloned();
            self.state.open_account_dialog(task, "claude".into(), account.as_ref());
        }

        /// The requests since the last call, without those for the accounts.
        fn sent(&mut self) -> Vec<(String, Value)> {
            let all = std::iter::from_fn(|| self.sent.try_recv().ok());
            let calls = all.filter_map(|command| match command {
                UiCommand::PluginRpc { method, input, .. } if method != "subscriptions.state" => Some((method, input)),
                _ => None,
            });
            calls.collect()
        }

        fn toast(&mut self) -> String {
            self.state.toast.take().map(|toast| toast.text()).unwrap_or_default()
        }
    }

    fn login(step: &str) -> Value {
        json!({ "id": "l1", "family": "claude", "method": "code", "accountId": null, "step": step, "codeUrl": "https://claude.ai/code" })
    }

    #[test]
    fn immediate_sign_in_closes_without_waiting_for_a_state_event() {
        let mut page = Page::new();
        page.open(AccountTask::SignIn, Some("work"));
        page.answer("subscriptions.login.start", Ok(login("done")));
        assert!(page.state.account_dialog.is_none());
        assert_eq!(page.toast(), "Signed in");
    }

    #[test]
    fn a_refused_switch_restores_the_command_before_newer_input() {
        let mut page = Page::new();
        page.state.selected_agent_id = Some("agent".into());
        page.state.composer_text = "/account Work".into();
        page.state.switch_account("agent", Some("work".into()), false, true);
        assert_eq!(
            page.sent(),
            [("subscriptions.agents.account".into(), json!({"agentId":"agent","accountId":"work"}))]
        );
        assert!(page.state.composer_text.is_empty());
        page.state.composer_text = "new text".into();
        page.answer("subscriptions.agents.account", Err("Unavailable"));
        assert_eq!(page.state.composer_text, "/account Work\n\nnew text");
        assert!(page.state.account_changes.switching_agents.is_empty());
    }

    #[test]
    fn a_new_account_signs_in_with_a_code() {
        let mut page = Page::new();
        page.open(AccountTask::SignIn, None);
        assert_eq!(
            page.sent(),
            [("subscriptions.login.start".into(), json!({ "family": "claude", "method": "code" }))]
        );
        page.answer("subscriptions.login.start", Ok(login("waiting")));
        let now = Instant::now();
        assert_eq!(page.state.poll_sign_in(now), Some(POLL));
        page.state.account_dialog.as_mut().unwrap().text = " abc#1 ".into();
        page.state.confirm_account_dialog();
        assert_eq!(page.sent(), [("subscriptions.login.code".into(), json!({ "loginId": "l1", "code": "abc#1" }))]);
        page.answer("subscriptions.login.code", Ok(login("verifying")));
        page.accounts(json!([login("done")]));
        assert!(page.state.account_dialog.is_none());
        assert_eq!(page.toast(), "Claude account added");
    }

    #[test]
    fn closing_the_dialog_cancels_the_sign_in_also_before_it_has_a_name() {
        let mut page = Page::new();
        page.open(AccountTask::SignIn, Some("work"));
        assert_eq!(page.sent()[0].1["accountId"], "work");
        page.state.close_account_dialog();
        page.open(AccountTask::SignIn, None);
        assert!(page.state.account_dialog.is_none(), "one sign-in at a time");
        assert!(page.sent().is_empty());
        page.answer("subscriptions.login.start", Ok(login("waiting")));
        assert_eq!(page.sent(), [("subscriptions.login.cancel".into(), json!({ "loginId": "l1" }))]);
        page.open(AccountTask::SignIn, None);
        page.answer("subscriptions.login.start", Ok(login("waiting")));
        page.sent();
        page.state.close_account_dialog();
        assert_eq!(page.sent()[0].0, "subscriptions.login.cancel");
    }

    #[test]
    fn a_sign_in_that_the_daemon_forgot_failed() {
        let mut page = Page::new();
        page.open(AccountTask::SignIn, None);
        page.answer("subscriptions.login.start", Ok(login("waiting")));
        page.accounts(json!([]));
        assert_eq!(page.state.account_dialog.as_ref().unwrap().login.as_ref().unwrap().step, "failed");
        assert_eq!(page.state.poll_sign_in(Instant::now()), None);
    }

    #[test]
    fn a_refused_change_keeps_the_dialog_and_its_text() {
        let mut page = Page::new();
        page.open(AccountTask::Rename, Some("work"));
        page.state.account_dialog.as_mut().unwrap().text = "Office".into();
        page.state.confirm_account_dialog();
        page.state.confirm_account_dialog();
        assert_eq!(
            page.sent(),
            [("subscriptions.accounts.rename".into(), json!({ "accountId": "work", "label": "Office" }))]
        );
        page.answer("subscriptions.accounts.rename", Err("Another account has this name"));
        let dialog = page.state.account_dialog.as_ref().unwrap();
        assert_eq!((dialog.text.as_str(), dialog.error.as_deref()), ("Office", Some("Another account has this name")));
        page.state.confirm_account_dialog();
        page.answer("subscriptions.accounts.rename", Ok(json!({ "ok": true })));
        assert_eq!(page.toast(), "Renamed to Office");
    }

    #[test]
    fn a_reset_is_asked_for_once_and_reports_what_the_plugin_says() {
        let mut page = Page::new();
        page.open(AccountTask::Redeem, Some("work"));
        assert!(page.sent().is_empty(), "opening the dialog uses nothing");
        page.state.confirm_account_dialog();
        page.state.confirm_account_dialog();
        assert_eq!(page.sent().len(), 1);
        page.state.accounts_disconnected();
        assert!(page.state.account_dialog.as_ref().unwrap().error.as_ref().unwrap().contains("may be used already"));
        page.state.confirm_account_dialog();
        page.answer(
            "subscriptions.accounts.redeem",
            Ok(json!({ "outcome": "not_limited", "message": "Kept: Work is not at a limit." })),
        );
        assert_eq!(page.toast(), "Kept: Work is not at a limit");
    }

    #[test]
    fn preferences_preserve_other_keys_and_keep_edits_on_conflict() {
        let mut page = Page::new();
        page.open(AccountTask::Edit(Editor::Preferences), None);
        assert_eq!(page.sent(), [("settings.preferences.read".into(), json!({}))]);
        page.answer("settings.preferences.read", Ok(json!({"revision":"r1","values":{"autoSwitch":true,"future":42}})));
        page.state.account_dialog.as_mut().unwrap().form.values["autoSwitch"] = json!(false);
        page.state.confirm_account_dialog();
        assert_eq!(
            page.sent(),
            [("settings.preferences.write".into(), json!({"revision":"r1","values":{"autoSwitch":false,"future":42}}))]
        );
        page.answer("settings.preferences.write", Ok(json!({"status":"conflict"})));
        let d = page.state.account_dialog.as_ref().unwrap();
        assert!(!d.busy && d.error.is_some());
        assert_eq!(d.form.values["autoSwitch"], false);
    }

    #[test]
    fn held_chats_require_explicit_archive_before_removal() {
        let mut page = Page::new();
        let a = page.state.subscriptions.accounts[1].clone();
        page.state.open_account_dialog(AccountTask::Remove, "codex".into(), Some(&a));
        assert_eq!(page.sent(), [("subscriptions.accounts.held_conversations".into(), json!({"accountId":"work"}))]);
        page.answer(
            "subscriptions.accounts.held_conversations",
            Ok(json!({"conversations":[{"agentId":"busy","title":"Work"}]})),
        );
        page.state.confirm_account_dialog();
        assert!(page.sent().is_empty());
        page.state.account_dialog.as_mut().unwrap().form.archive = true;
        page.state.confirm_account_dialog();
        assert_eq!(
            page.sent(),
            [("subscriptions.accounts.remove".into(), json!({"accountId":"work","archive":["busy"]}))]
        );
    }

    #[test]
    fn proxy_failure_keeps_input_and_does_not_change_the_account() {
        let mut page = Page::new();
        page.open(AccountTask::Edit(Editor::Proxy), Some("work"));
        page.state.account_dialog.as_mut().unwrap().form.values["proxy"] = json!("https://example.org");
        page.state.confirm_account_dialog();
        page.state.confirm_account_dialog();
        assert_eq!(
            page.sent(),
            [("subscriptions.accounts.proxy".into(), json!({"accountId":"work","proxy":"https://example.org"}))]
        );
        page.answer("subscriptions.accounts.proxy", Err("Refused"));
        let d = page.state.account_dialog.as_ref().unwrap();
        assert_eq!(d.error.as_deref(), Some("Refused"));
        assert_eq!(d.form.values["proxy"], "https://example.org");
        assert!(page.state.subscriptions.accounts[1].proxy.is_none());
    }

    #[test]
    fn backup_selection_requires_a_separate_restore_request() {
        let mut page = Page::new();
        page.open(AccountTask::Edit(Editor::Backups), None);
        assert_eq!(page.sent(), [("subscriptions.backups.list".into(), json!({}))]);
        page.answer("subscriptions.backups.list", Ok(json!({"backups":[{"name":"a.json"}]})));
        assert!(page.sent().is_empty());
        page.state.account_dialog.as_mut().unwrap().form.choice = "a.json".into();
        page.state.confirm_account_dialog();
        assert_eq!(page.sent(), [("subscriptions.backups.restore".into(), json!({"name":"a.json"}))]);
    }

    #[test]
    fn a_switch_goes_back_when_the_plugin_refuses_it() {
        let mut page = Page::new();
        page.state.keep_accounts();
        page.state.subscriptions.accounts[1].disabled = true;
        page.answer("subscriptions.accounts.enabled", Err("Agents run on it"));
        assert!(!page.state.subscriptions.accounts[1].disabled);
        assert_eq!(page.toast(), "Account not changed: Agents run on it");
        page.state.keep_accounts();
        page.state.subscriptions.accounts[1].disabled = true;
        page.state.accounts_disconnected();
        assert!(!page.state.subscriptions.accounts[1].disabled);
    }

    #[test]
    fn isolated_login_start_routes_directly_into_isolated_in_app_browser() {
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-subs-login-{}",
            crate::browser::new_uuid_v4()
        ));
        let profile = root.join("browser-profiles").join("claude-new");
        std::fs::create_dir_all(&profile).expect("create profile dir");

        let mut page = Page::new();
        let (default_handle, mut default_cmds) = crate::browser::BrowserHandle::for_tests();
        page.state.browser.handle = Some(default_handle);

        // When experimental isolatedBrowserProfiles is off, login.start omits useInAppBrowser.
        page.open(AccountTask::SignIn, None);
        let sent_off = page.sent();
        assert_eq!(sent_off.len(), 1);
        assert_eq!(sent_off[0].0, "subscriptions.login.start");
        assert!(sent_off[0].1.get("useInAppBrowser").is_none());
        page.state.close_account_dialog();
        page.answer("subscriptions.login.start", Ok(login("waiting")));
        page.sent();

        // Enable isolatedBrowserProfiles on subscriptions.state.
        page.answer(
            "subscriptions.state",
            Ok(json!({
                "isolatedBrowserProfiles": true,
                "accounts": [
                    { "id": "work", "family": "claude", "label": "Work", "kind": "added" }
                ],
                "logins": []
            })),
        );
        assert!(page.state.subscriptions.isolated_browser_profiles);

        // Starting sign-in sends useInAppBrowser: true and routes reply straight into isolated browser.
        page.open(AccountTask::SignIn, Some("work"));
        let sent_on = page.sent();
        assert_eq!(sent_on[0].0, "subscriptions.login.start");
        assert_eq!(sent_on[0].1["useInAppBrowser"], json!(true));

        let _ = crate::browser::take_test_opened_external();
        page.answer(
            "subscriptions.login.start",
            Ok(json!({
                "id": "l-iso",
                "family": "claude",
                "provider": "claude",
                "method": "browser",
                "accountId": "work",
                "step": "waiting",
                "url": "https://claude.ai/oauth/authorize?state=1",
                "browserProfileDir": profile.to_string_lossy(),
                "useInAppBrowser": true
            })),
        );

        let canon = std::fs::canonicalize(&profile).unwrap();
        assert_eq!(page.state.active_view, crate::state::ActiveView::Browser);
        assert_eq!(
            page.state.browser.active_isolated_profile.as_ref(),
            Some(&canon)
        );
        assert!(page.state.account_dialog.as_ref().unwrap().in_browser);
        assert!(
            crate::browser::take_test_opened_external().is_empty(),
            "isolated login must not open external system browser"
        );
        assert!(
            default_cmds.try_recv().is_err(),
            "isolated login must not touch default browser profile"
        );
        let mut opened = Vec::new();
        while let Ok(cmd) = page
            .state
            .browser
            .isolated_profiles
            .get_mut(&canon)
            .unwrap()
            .test_commands
            .as_mut()
            .unwrap()
            .try_recv()
        {
            if let crate::browser::BrowserCommand::OpenTab { url, .. } = cmd {
                opened.push(url);
            }
        }
        assert_eq!(opened, ["https://claude.ai/oauth/authorize?state=1"]);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn open_and_reset_browser_profile_route_and_shutdown_cleanly() {
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-subs-profile-{}",
            crate::browser::new_uuid_v4()
        ));
        let profile = root.join("browser-profiles").join("claude-work");
        std::fs::create_dir_all(&profile).expect("create profile dir");

        let mut page = Page::new();
        page.answer(
            "subscriptions.state",
            Ok(json!({
                "isolatedBrowserProfiles": true,
                "accounts": [{
                    "id": "work",
                    "family": "claude",
                    "label": "Work",
                    "kind": "added",
                    "browserProfile": {
                        "enabled": true,
                        "profileDir": profile.to_string_lossy(),
                        "createdAt": "2026-12-31T00:00:00Z",
                        "lastUsedAt": null
                    }
                }],
                "logins": []
            })),
        );

        page.state.open_account_browser_profile("work");
        assert_eq!(
            page.sent(),
            [(
                "subscriptions.accounts.browser_profile.open".into(),
                json!({ "accountId": "work" })
            )]
        );

        page.answer(
            "subscriptions.accounts.browser_profile.open",
            Ok(json!({
                "accountId": "work",
                "provider": "claude",
                "profileDir": profile.to_string_lossy(),
                "exists": true,
                "enabled": true,
                "createdAt": "2026-12-31T00:00:00Z",
                "lastUsedAt": "2026-12-31T00:05:00Z"
            })),
        );

        let canon = std::fs::canonicalize(&profile).unwrap();
        assert_eq!(page.state.active_view, crate::state::ActiveView::Browser);
        assert_eq!(
            page.state.browser.active_isolated_profile.as_ref(),
            Some(&canon)
        );
        let mut iso_cmds = page
            .state
            .browser
            .isolated_profiles
            .get_mut(&canon)
            .unwrap()
            .test_commands
            .take()
            .unwrap();
        let mut opened = Vec::new();
        while let Ok(cmd) = iso_cmds.try_recv() {
            if let crate::browser::BrowserCommand::OpenTab { url, .. } = cmd {
                opened.push(url);
            }
        }
        assert_eq!(opened, ["https://claude.ai/"]);

        // Resetting the browser profile shuts down the isolated browser before calling RPC.
        page.open(AccountTask::ResetBrowserProfile, Some("work"));
        page.state.confirm_account_dialog();
        assert_eq!(
            page.sent(),
            [(
                "subscriptions.accounts.browser_profile.reset".into(),
                json!({ "accountId": "work" })
            )]
        );
        assert_eq!(page.state.browser.active_isolated_profile, None);
        assert!(page.state.browser.isolated_profiles.is_empty());
        let mut got_shutdown = false;
        while let Ok(cmd) = iso_cmds.try_recv() {
            if matches!(cmd, crate::browser::BrowserCommand::Shutdown) {
                got_shutdown = true;
            }
        }
        assert!(got_shutdown, "reset must shut down active isolated engine");

        page.answer(
            "subscriptions.accounts.browser_profile.reset",
            Ok(json!({ "ok": true, "accountId": "work", "removed": true })),
        );
        assert!(page.state.account_dialog.is_none());
        assert_eq!(page.toast(), "Cleared browser profile for Work");

        let _ = std::fs::remove_dir_all(&root);
    }
}
