//! Actions and confirmation dialogs for subscription accounts.

mod editor;

use crate::accounts::{AccountDialog, AccountTask, Editor, LONGEST_NAME, SIGN_IN_FAMILIES};
use crate::display::{clock_time, home_relative, provider_label};
use crate::icons::{BrandIcon, Icon};
use crate::plugins::{LoginView, SubscriptionAccount, UsageResets};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::plugins::time_until;
use crate::ui::widgets::{
    ButtonKind, FieldStyle, IconButton, MenuRow, TextButton, Tone, busy_button, checkbox, clicked_alone,
    confirm_removal, copy_button, dialog_scroll, dialog_with_actions, loading_row, menu_row, menu_separator, muted,
    notice, text_field,
};
use egui::{Label, RichText, Ui};
use fastframe_fonts::Weight;
use crate::time::Instant;

const WIDTH: f32 = 460.0;
/// The height at which a form starts to scroll.
const TALLEST: f32 = 640.0;

/// What the menu of `account` offers beside its buttons.
fn menu_tasks(
    account: &SubscriptionAccount,
    isolated_browser_profiles: bool,
) -> Vec<(super::plugins::AccountAction, Icon, &'static str)> {
    use super::plugins::AccountAction;
    let mut tasks = Vec::new();
    if account.can_sign_in() {
        tasks.push((AccountAction::Ask(AccountTask::SignIn), Icon::LogIn, "Sign in again"));
    }
    if account.usable_reset().is_some() {
        tasks.push((AccountAction::Ask(AccountTask::Redeem), Icon::RefreshCw, "Use a banked reset"));
    }
    if isolated_browser_profiles && account.browser_profile.as_ref().is_some_and(|bp| bp.enabled) {
        tasks.push((AccountAction::OpenBrowserProfile, Icon::ExternalLink, "Open browser profile"));
        tasks.push((
            AccountAction::Ask(AccountTask::ResetBrowserProfile),
            Icon::RotateCcw,
            "Reset browser profile",
        ));
    }
    let mut edit = |kind: Editor, icon| tasks.push((AccountAction::Ask(AccountTask::Edit(kind)), icon, kind.title()));
    if account.proxy_editable {
        edit(Editor::Proxy, Icon::Globe);
    }
    if account.sessions_shared.is_some() {
        edit(Editor::Sessions, Icon::Folder);
    }
    if account.bedrock.is_some() {
        edit(Editor::Bedrock, Icon::Cloud);
    } else if account.vertex.is_some() {
        edit(Editor::Vertex, Icon::Cloud);
    } else if account.azure.is_some() {
        edit(Editor::Azure, Icon::Cloud);
    } else if account.is_api() || account.api_editable {
        edit(Editor::Api, Icon::KeyRound);
    }
    if !account.is_api() && account.family != "pi" {
        edit(Editor::Priority, Icon::ListOrdered);
        if account.usage.as_ref().is_some_and(|u| !u.windows.is_empty()) {
            edit(Editor::Ceiling, Icon::Gauge);
        }
        if account.family == "codex" {
            edit(Editor::Fast, Icon::Sparkles);
        }
    }
    edit(Editor::Plan, Icon::CalendarDays);
    edit(Editor::Details, Icon::Info);
    tasks.push((AccountAction::Ask(AccountTask::Rename), Icon::Pencil, "Rename"));
    if account.kind != "main" {
        tasks.push((AccountAction::Ask(AccountTask::Remove), Icon::Trash, "Remove"));
    }
    tasks
}

pub(super) fn account_menu(
    ui: &mut Ui,
    p: &Palette,
    account: &SubscriptionAccount,
    tight: bool,
    isolated_browser_profiles: bool,
) -> Option<super::plugins::AccountAction> {
    use super::plugins::AccountAction;
    let tip = format!("More actions for {}", account.label);
    let button = IconButton::new(Icon::Ellipsis, &tip).small().show(ui, p);
    let mut picked = None;
    egui::Popup::menu(&button).gap(4.0).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        if tight {
            let mut had_quick = false;
            for (label, task) in super::plugins::account_actions(account) {
                let icon = match task {
                    AccountAction::SetDefault => Some(Icon::Star),
                    AccountAction::SetNext(true) => Some(Icon::SquarePlus),
                    AccountAction::SetNext(false) => Some(Icon::SquareMinus),
                    AccountAction::ClearLimit => Some(Icon::CircleCheck),
                    AccountAction::Ask(_) => continue,
                    _ => None,
                };
                had_quick = true;
                if menu_row(ui, p, MenuRow { icon, label, ..Default::default() }).clicked() {
                    picked = Some(task);
                }
            }
            if !account.is_api() && account.status != "signed_out" {
                had_quick = true;
                if menu_row(
                    ui,
                    p,
                    MenuRow { label: "Refresh usage", icon: Some(Icon::RefreshCw), ..Default::default() },
                )
                .clicked()
                {
                    picked = Some(AccountAction::Refresh);
                }
            }
            if had_quick {
                menu_separator(ui, p);
            }
        }
        for (action, icon, label) in menu_tasks(account, isolated_browser_profiles) {
            let danger = matches!(
                action,
                AccountAction::Ask(AccountTask::Remove | AccountTask::ResetBrowserProfile)
            );
            if matches!(action, AccountAction::Ask(AccountTask::Remove)) {
                menu_separator(ui, p);
            }
            if menu_row(ui, p, MenuRow { icon: Some(icon), label, danger, ..Default::default() }).clicked() {
                picked = Some(action);
            }
        }
    });
    picked
}

/// How many resets the account can use, and until when.
pub fn resets_line(resets: &UsageResets) -> String {
    let mut line = match resets.available {
        1 => "1 banked reset".to_owned(),
        count => format!("{count} banked resets"),
    };
    if let Some(left) = resets.expires_at.as_deref().and_then(time_until) {
        line.push_str(&format!(", use within {left}"));
    }
    if let Some(reason) = resets.blocked_reason.as_deref().filter(|_| !resets.usable_now) {
        line.push_str(&format!(" · {reason}"));
    }
    line
}

/// Where the user signs in, and whether the page gives a code to paste here.
fn sign_in_link(login: &LoginView) -> (Option<&str>, bool) {
    crate::accounts::login_sign_in_link(login)
}

/// Whether `login` asks the user to paste a code after signing in.
pub(crate) fn login_pastes_code(login: &LoginView) -> bool {
    sign_in_link(login).1
}

fn wrapped(ui: &mut Ui, text: RichText) {
    ui.add(Label::new(text).wrap());
}

fn show_loading(ui: &mut Ui, p: &Palette) {
    loading_row(ui, p, "Loading");
}

/// The text field of the dialog. Returns whether Enter was pressed in it.
fn dialog_field(ui: &mut Ui, p: &Palette, text: &mut String, name: &str) -> bool {
    let field = text_field(ui, p, ("account_dialog", name), text, name, ui.available_width(), FieldStyle::default());
    ui.ctx().accesskit_node_builder(field.id, |node| node.set_label(name));
    let enter = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if enter || ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
    enter
}

/// Returns whether Enter was pressed in the field for the code.
fn sign_in_steps(ui: &mut Ui, p: &Palette, login: &LoginView, code: &mut String) -> bool {
    let service = provider_label(&login.family);
    let (link, pastes) = sign_in_link(login);
    let isolated_profile = login
        .use_in_app_browser
        .then_some(login.browser_profile_dir.as_deref())
        .flatten()
        .filter(|dir| !dir.trim().is_empty());
    let step = |text: String| RichText::new(text).font(ui_font(Weight::Medium, 13.0)).color(p.foreground);
    wrapped(ui, step(format!("1. Open the {service} sign-in page")));
    if let Some(profile_dir) = isolated_profile {
        let shown_dir = home_relative(std::path::Path::new(profile_dir));
        wrapped(
            ui,
            RichText::new(format!("Isolated in-app browser profile: {shown_dir}"))
                .font(ui_font(Weight::Regular, 12.0))
                .color(p.accent_text()),
        );
        wrapped(
            ui,
            muted(
                p,
                "Cookies and logins for this sign-in stay isolated from the default browser profile.",
            ),
        );
    }
    if let Some(link) = link {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            copy_button(ui, p, "Copy the link", link);
            wrapped(ui, muted(p, "Copy the link to use another browser."));
        });
        if isolated_profile.is_none() {
            wrapped(
                ui,
                muted(p, "Your browser stays signed in to this account. Open the link in a private window to avoid that."),
            );
        }
    }
    ui.add_space(8.0);
    if let Some(user_code) = &login.user_code {
        wrapped(
            ui,
            step(
                if login.family == "muse" {
                    "2. Check that the page shows this code"
                } else {
                    "2. Enter this code on that page"
                }
                .to_owned(),
            ),
        );
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            copy_button(ui, p, "Copy the code", user_code);
            ui.add(
                Label::new(RichText::new(user_code).font(crate::theme::ui_mono(16.0)).color(p.foreground))
                    .selectable(true),
            );
        });
        if pastes {
            ui.add_space(6.0);
        }
    }
    if pastes {
        let step_num = if login.user_code.is_some() { 3 } else { 2 };
        wrapped(ui, step(format!("{step_num}. Paste the code shown after you sign in")));
        return dialog_field(ui, p, code, "Sign-in code");
    }
    ui.add_space(4.0);
    wrapped(ui, muted(p, "This closes by itself once you have signed in."));
    false
}

/// What the dialog asks, its button, and whether it can be pressed.
fn question(dialog: &AccountDialog) -> (String, ButtonKind, &'static str, bool) {
    let is_named = !dialog.text.trim().is_empty();
    if dialog.preload().is_some() && !dialog.form.loaded && dialog.error.is_some() {
        return ("Could not load account details".into(), ButtonKind::Primary, "Retry", true);
    }
    match dialog.task {
        AccountTask::Edit(kind) => {
            let (button, ready) = match kind {
                Editor::Add | Editor::Details => ("Close", true),
                Editor::Activity => ("Refresh", true),
                Editor::Preview => ("Preview", true),
                Editor::Proxy => {
                    let typed = dialog.form.values["proxy"].as_str().unwrap_or("").trim();
                    if dialog.form.choice == "clear" {
                        ("Remove proxy", true)
                    } else {
                        ("Save", !typed.is_empty() && !typed.contains("•••"))
                    }
                }
                Editor::Backups if dialog.form.result["backups"].as_array().is_some_and(Vec::is_empty) => {
                    ("Close", true)
                }
                Editor::Backups => ("Restore", !dialog.form.choice.is_empty()),
                Editor::Family => ("Apply", !dialog.form.choice.is_empty()),
                Editor::Ceiling => ("Save", dialog.form.values["windowId"].is_string()),
                Editor::Fork => ("Continue", true),
                Editor::Migrate => ("Move", true),
                Editor::HideCli if dialog.form.values["hidden"] == false => ("Show", true),
                Editor::HideCli => ("Hide", true),
                Editor::Import => ("Import", true),
                Editor::Api | Editor::Azure | Editor::Bedrock | Editor::Vertex if dialog.account_id.is_none() => {
                    ("Add account", true)
                }
                _ => ("Save", true),
            };
            let ready = ready && !dialog.is_incomplete(kind);
            let target =
                if dialog.label.is_empty() { provider_label(&dialog.family).to_string() } else { dialog.label.clone() };
            let title = if dialog.family.is_empty() {
                kind.title().to_string()
            } else {
                format!("{} · {target}", kind.title())
            };
            let look = match kind {
                Editor::Backups if button == "Restore" => ButtonKind::Danger,
                Editor::Proxy if button == "Remove proxy" => ButtonKind::Danger,
                // The ways to add an account are what this dialog is for.
                Editor::Add => ButtonKind::Secondary,
                _ => ButtonKind::Primary,
            };
            (title, look, button, ready)
        }
        AccountTask::Rename => {
            let fits = dialog.text.trim().encode_utf16().count() <= LONGEST_NAME;
            let changed = dialog.text.trim() != dialog.label;
            ("Rename account".to_owned(), ButtonKind::Primary, "Rename", is_named && fits && changed)
        }
        AccountTask::Remove => (
            format!("Remove “{}”?", dialog.label),
            ButtonKind::Danger,
            "Remove",
            dialog.form.result["conversations"].as_array().is_none_or(Vec::is_empty) || dialog.form.archive,
        ),
        AccountTask::Redeem => {
            (format!("Use a banked reset on “{}”?", dialog.label), ButtonKind::Primary, "Use reset", true)
        }
        AccountTask::ResetBrowserProfile => (
            format!("Reset browser profile for “{}”?", dialog.label),
            ButtonKind::Danger,
            "Reset",
            true,
        ),
        AccountTask::SignIn => {
            let title = match &dialog.account_id {
                Some(_) => format!("Sign in to “{}”", dialog.label),
                None => format!("Add a {} account", provider_label(&dialog.family)),
            };
            let (label, is_ready) = match &dialog.login {
                Some(login) if login.step == "waiting" => {
                    let (link, pastes) = sign_in_link(login);
                    if pastes && is_named {
                        ("Continue", true)
                    } else if login.use_in_app_browser
                        && login.browser_profile_dir.as_deref().is_some_and(|d| !d.trim().is_empty())
                    {
                        ("Open in-app browser", link.is_some())
                    } else {
                        ("Open sign-in page", link.is_some())
                    }
                }
                Some(login) if login.is_open() => ("Continue", false),
                _ => ("Try again", !dialog.busy),
            };
            (title, ButtonKind::Primary, label, is_ready)
        }
    }
}

pub fn show_account_dialog(ctx: &egui::Context, state: &mut AppState) {
    if let Some(wait) = state.poll_sign_in(Instant::now()) {
        ctx.request_repaint_after(wait);
    }
    let Some(mut dialog) = state.account_dialog.take() else { return };
    if dialog.in_browser {
        if state.active_view == crate::state::ActiveView::Browser
            && state.browser.is_isolated_active()
            && dialog.task == AccountTask::SignIn
            && dialog.login.as_ref().is_some_and(LoginView::is_open)
        {
            state.account_dialog = Some(dialog);
            return;
        }
        dialog.in_browser = false;
    }
    if let Some(opening) = &dialog.opening {
        match opening.try_recv() {
            Ok(true) => dialog.opening = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            _ => {
                dialog.opening = None;
                dialog.error = Some("We couldn’t open a browser. Copy the link and open it yourself.".into());
            }
        }
    }
    let p = state.palette;
    let account = state.subscriptions.accounts.iter().find(|account| Some(&account.id) == dialog.account_id.as_ref());
    let (title, kind, label, is_ready) = question(&dialog);
    let waits = dialog.busy || dialog.login.as_ref().is_some_and(|login| login.is_open() && login.step != "waiting");
    let confirm = busy_button(TextButton::new(kind, label).enabled(is_ready && !waits), waits);
    let mut other_method = None;
    let mut enter = false;
    let mut step = None;
    let removal = matches!(dialog.task, AccountTask::Remove | AccountTask::ResetBrowserProfile) && label != "Retry";
    let removal_verb = if dialog.task == AccountTask::ResetBrowserProfile { "Reset" } else { "Remove" };
    let only_shows = matches!(dialog.task, AccountTask::Edit(Editor::Activity | Editor::Preview));
    let read = dialog.preload();
    let scroll = matches!(dialog.task, AccountTask::Edit(_) | AccountTask::Remove | AccountTask::SignIn);
    let content = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let mut draw = |ui: &mut Ui| {
            if read.is_some() && !dialog.form.loaded {
                if dialog.busy {
                    show_loading(ui, &p);
                }
            } else {
                match dialog.task {
                    AccountTask::Edit(kind) => {
                        ui.add_enabled_ui(!waits, |ui| {
                            step = editor::editor(ui, &p, &mut dialog, kind, &state.subscriptions, account)
                        });
                    }
                    AccountTask::Rename => {
                        enter |= dialog_field(ui, &p, &mut dialog.text, "Account name");
                        if dialog.text.trim().encode_utf16().count() > LONGEST_NAME {
                            wrapped(
                                ui,
                                RichText::new(format!("At most {LONGEST_NAME} characters"))
                                    .font(ui_font(Weight::Regular, 12.0))
                                    .color(p.status_text(p.status_danger, p.surface1)),
                            );
                        }
                    }
                    AccountTask::Remove => {
                        if let Some(a) = account {
                            if a.external_home {
                                wrapped(
                                    ui,
                                    muted(
                                        &p,
                                        "The account leaves the registry. Its folder and files stay on the host.",
                                    ),
                                );
                                if !a.is_api() && a.family != "pi" {
                                    checkbox(ui, &p, &mut dialog.form.sign_out, "Also sign out on the host");
                                }
                            } else {
                                wrapped(
                                    ui,
                                    muted(
                                        &p,
                                        if a.is_api() {
                                            "The plugin keeps the folder and saved credentials in trash for 7 days. External service account files stay in place."
                                        } else {
                                            "The plugin signs out on the host and deletes the account folder after 7 days."
                                        },
                                    ),
                                );
                            }
                        }
                        if let Some(held) = dialog.form.result["conversations"].as_array().filter(|v| !v.is_empty()) {
                            notice(
                                ui,
                                &p,
                                Icon::TriangleAlert,
                                Tone::Warning,
                                "These conversations cannot move to another account.",
                            );
                            for item in held {
                                let name = item["title"]
                                    .as_str()
                                    .or(item["agentId"].as_str())
                                    .unwrap_or("Conversation");
                                wrapped(ui, muted(&p, format!("• {name}")));
                            }
                            checkbox(ui, &p, &mut dialog.form.archive, "Archive these conversations before removal");
                        } else {
                            wrapped(
                                ui,
                                muted(&p, "New agents use the default account. Portable conversations move with them."),
                            );
                        }
                    }
                    AccountTask::Redeem => {
                        if let Some(resets) = account.and_then(SubscriptionAccount::usable_reset) {
                            wrapped(ui, muted(&p, resets_line(resets)));
                            if !resets.refills.is_empty() {
                                wrapped(ui, muted(&p, format!("It refills: {}", resets.refills.join(", "))));
                            }
                        }
                        wrapped(
                            ui,
                            RichText::new("A used reset cannot be undone.")
                                .font(ui_font(Weight::Medium, 13.0))
                                .color(p.foreground),
                        );
                    }
                    AccountTask::ResetBrowserProfile => {
                        wrapped(
                            ui,
                            muted(
                                &p,
                                "Deletes this account’s isolated in-app browser cookies and profile folder. Your CLI login stays signed in.",
                            ),
                        );
                        if let Some(dir) = account
                            .and_then(|a| a.browser_profile.as_ref())
                            .map(|bp| bp.profile_dir.as_str())
                            .filter(|d| !d.is_empty())
                        {
                            wrapped(
                                ui,
                                RichText::new(dir)
                                    .font(crate::theme::ui_mono(12.0))
                                    .color(p.foreground_muted),
                            );
                        }
                    }
                    AccountTask::SignIn => match &dialog.login {
                        Some(login) if login.step == "waiting" => {
                            let login = login.clone();
                            enter |= sign_in_steps(ui, &p, &login, &mut dialog.text) && label == "Continue";
                            let has_both = login.family != "claude" || login.url.is_some() && login.code_url.is_some();
                            let has_browser = state.subscriptions.browser_sign_in && state.sees_processes();
                            if has_browser
                                && has_both
                                && !matches!(login.family.as_str(), "antigravity" | "muse")
                                && !dialog.busy
                            {
                                let (method, label) = match login.method.as_str() {
                                    "code" => ("browser", "Use the browser on this computer"),
                                    _ => ("code", "Use a code from another device"),
                                };
                                if TextButton::new(ButtonKind::Ghost, label).show(ui, &p).clicked() {
                                    other_method = Some(method);
                                }
                            }
                        }
                        Some(login) if login.is_open() => loading_row(
                            ui,
                            &p,
                            if login.step == "verifying" {
                                "Checking the account"
                            } else {
                                "Preparing the sign-in"
                            },
                        ),
                        Some(_) => notice(
                            ui,
                            &p,
                            Icon::CircleAlert,
                            Tone::Danger,
                            "Sign-in didn’t finish. Try again or cancel to skip.",
                        ),
                        None if dialog.busy => loading_row(ui, &p, "Preparing the sign-in"),
                        None => {}
                    },
                }
            }
            if let Some(error) = &dialog.error {
                ui.add_space(4.0);
                notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
            }
        };
        if scroll {
            dialog_scroll(ui, (ctx.viewport_rect().height() - 180.0).clamp(100.0, TALLEST), draw);
        } else {
            draw(ui);
        }
    };
    let answer = dialog_with_actions(
        ctx,
        &p,
        "account_dialog",
        if scroll { ui_row(540.0) } else { ui_row(WIDTH) },
        &title,
        content,
        |ui| {
            if removal && !waits {
                if is_ready {
                    return confirm_removal(ui, &p, removal_verb);
                }
                TextButton::new(ButtonKind::Danger, removal_verb).enabled(false).show(ui, &p);
                return TextButton::new(ButtonKind::Secondary, "Keep").show(ui, &p).clicked().then_some(false);
            }
            let response = ui.add_enabled_ui(is_ready || waits, |ui| confirm.show(ui, &p)).inner;
            let accepted = clicked_alone(&response);
            let decline = if only_shows { "Close" } else { "Cancel" };
            let canceled = label != "Close" && TextButton::new(ButtonKind::Secondary, decline).show(ui, &p).clicked();
            (accepted || canceled).then_some(accepted)
        });
    let answer = answer.or(enter.then_some(true));
    let method = dialog.login.as_ref().map_or_else(|| "code".to_owned(), |login| login.method.clone());
    let link = dialog
        .login
        .as_ref()
        .filter(|login| login.step == "waiting")
        .and_then(|login| sign_in_link(login).0.map(str::to_owned));
    let isolated_login = dialog
        .login
        .as_ref()
        .filter(|login| login.step == "waiting" && login.use_in_app_browser)
        .and_then(|login| {
            let dir = login
                .browser_profile_dir
                .as_deref()
                .filter(|d| !d.trim().is_empty())?
                .to_owned();
            let account_id = login.account_id.clone().or_else(|| dialog.account_id.clone());
            let family = login.provider.as_deref().unwrap_or(&login.family).to_owned();
            Some((dir, account_id, family))
        });
    if let Some(step) = step {
        match step {
            editor::Step::Open(task, scope) => {
                let options = if task != AccountTask::SignIn {
                    serde_json::Value::Null
                } else if let Some(scope) = scope {
                    serde_json::json!({"scope":scope})
                } else {
                    dialog.form.values
                };
                let account = account.cloned();
                state.open_account_form(task, dialog.family, account.as_ref(), options);
            }
            editor::Step::Query(method, input) => {
                state.account_dialog = Some(dialog);
                state.submit_account_request(method, input);
            }
        }
        state.changes.everything();
        ctx.request_repaint();
        return;
    }
    state.account_dialog = Some(dialog);
    match (answer, other_method) {
        (Some(false), _) => state.close_account_dialog(),
        (Some(true), _) if waits || !is_ready => {}
        (Some(true), _) => match label {
            "Close" => state.close_account_dialog(),
            "Retry" | "Refresh" => {
                if let Some((method, input)) = read {
                    state.submit_account_request(method, input);
                }
            }
            "Open in-app browser" => {
                if let (Some(link), Some((dir, account_id, family))) = (link, isolated_login) {
                    let profile_label = state
                        .account_dialog
                        .as_ref()
                        .map(|d| d.label.clone())
                        .filter(|l| !l.trim().is_empty())
                        .unwrap_or_else(|| state.isolated_profile_label(account_id.as_deref(), &family));
                    match state.open_in_isolated_browser_profile(
                        ctx,
                        &link,
                        std::path::Path::new(&dir),
                        &profile_label,
                        account_id,
                    ) {
                        Ok(()) => {
                            if let Some(dialog) = &mut state.account_dialog {
                                dialog.error = None;
                                dialog.in_browser = true;
                                dialog.opened_in_browser = true;
                            }
                        }
                        Err(err) => {
                            if let Some(dialog) = &mut state.account_dialog {
                                dialog.error = Some(err);
                            }
                        }
                    }
                }
            }
            "Open sign-in page" => {
                if !cfg!(test) && let (Some(link), Some(dialog)) = (link, &mut state.account_dialog) {
                    let (send, recv) = std::sync::mpsc::channel();
                    dialog.opening = Some(recv);
                    dialog.error = None;
                    let ctx = ctx.clone();
                    let _ = std::thread::Builder::new().name("hexu-ui-login-page".into()).spawn(move || {
                        let _ = send.send(crate::browser::open_external_url(&link).is_ok());
                        ctx.request_repaint();
                    });
                }
            }
            "Try again" => state.start_sign_in(&method),
            _ => state.confirm_account_dialog(),
        },
        (None, Some(method)) => state.start_sign_in(method),
        (None, None) => return,
    }
    state.changes.everything();
    ctx.request_repaint();
}

/// Opens the ways to add an account of `family`.
pub fn open_adding(state: &mut AppState, family: String) {
    state.open_account_dialog(editor::first_step(&family), family, None);
}

/// Menu rows for every provider family that supports adding an account here.
pub fn add_menu_rows(ui: &mut Ui, p: &Palette) -> Option<&'static str> {
    let mut picked = None;
    for family in SIGN_IN_FAMILIES.into_iter().chain(["pi"]) {
        let label = provider_label(family);
        let (icon, brand) = (Some(Icon::for_provider(family)), BrandIcon::for_provider(family));
        if menu_row(ui, p, MenuRow { icon, brand, label: &label, ..Default::default() }).clicked() {
            picked = Some(family);
        }
    }
    picked
}

/// The button that adds an account, with a menu of the providers that sign in here.
pub fn add_button(ui: &mut Ui, p: &Palette) -> Option<&'static str> {
    let button = TextButton::new(ButtonKind::Primary, "Add account").icon(Icon::Plus).show(ui, p);
    let mut picked = None;
    egui::Popup::menu(&button).gap(4.0).align(egui::RectAlign::BOTTOM_END).show(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        picked = add_menu_rows(ui, p);
    });
    picked
}

/// Why the usage is missing or old.
pub fn usage_note(account: &SubscriptionAccount) -> Option<String> {
    let usage = account.usage.as_ref()?;
    let reason = usage.error.as_deref().filter(|reason| !reason.is_empty())?;
    Some(if usage.windows.is_empty() || usage.fetched_at.is_empty() {
        format!("Usage could not be read: {reason}")
    } else {
        format!("Usage is from {}. The last try failed: {reason}", clock_time(&usage.fetched_at))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::ConnectionState;
    use egui::{Event, Key, Modifiers};
    use serde_json::json;

    fn page() -> (egui::Context, AppState) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(Default::default());
        state.subscriptions.accounts =
            serde_json::from_value(json!([{ "id": "work", "family": "claude", "label": "Work", "kind": "added",
            "usage": { "resets": { "available": 1, "usableNow": true, "refills": ["Weekly"] } } }]))
            .unwrap();
        (ctx, state)
    }

    fn open(state: &mut AppState, task: AccountTask) {
        let account = state.subscriptions.accounts[0].clone();
        state.open_account_dialog(task, "claude".into(), Some(&account));
    }

    fn press(ctx: &egui::Context, state: &mut AppState, key: Option<Key>) {
        let event =
            |key| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let input =
            egui::RawInput { events: key.map(event).into_iter().collect(), focused: true, ..Default::default() };
        ctx.run_ui(input, |ui| show_account_dialog(ui.ctx(), state)).drop_without_applying_deltas();
    }

    #[test]
    fn enter_renames_but_never_removes_or_uses_a_reset() {
        for (task, is_sent) in [(AccountTask::Rename, true), (AccountTask::Remove, false), (AccountTask::Redeem, false)]
        {
            let (ctx, mut state) = page();
            open(&mut state, task);
            (0..3).for_each(|_| press(&ctx, &mut state, None));
            state.account_dialog.as_mut().unwrap().text = "Office".into();
            press(&ctx, &mut state, Some(Key::Enter));
            assert_eq!(state.account_dialog.as_ref().unwrap().busy, is_sent, "{task:?}");
            press(&ctx, &mut state, Some(Key::Escape));
            assert!(state.account_dialog.is_none());
        }
    }

    #[test]
    fn the_picker_clears_only_elapsed_windows_and_ignores_signed_out_readings() {
        let mut account: SubscriptionAccount = serde_json::from_value(json!({
            "status":"ready","usage":{"windows":[
                {"label":"5-hour","id":"primary","usedPercent":99,"resetsAt":"2000-01-01T00:00:00Z"},
                {"label":"Weekly","id":"secondary","usedPercent":35}
            ]}
        }))
        .unwrap();
        assert_eq!(crate::ui::composer::current_usage(&account), Some(35.0));
        let text = crate::ui::composer::account_detail(&account);
        assert!(text.contains("5-hour 100% left"));
        assert!(text.contains("Weekly 65% left"));
        assert_eq!(crate::ui::composer::picker_summary(&account).as_deref(), Some("5-hour 100% left · Weekly 65% left"));
        account.status = "signed_out".into();
        assert_eq!(crate::ui::composer::current_usage(&account), None);
    }

    #[test]
    fn provider_forms_render_without_credentials_and_escape_cancels() {
        for (kind, family) in [
            (Editor::Add, "claude"),
            (Editor::Api, "claude"),
            (Editor::Azure, "codex"),
            (Editor::Vertex, "pi"),
            (Editor::Bedrock, "claude"),
            (Editor::Preferences, ""),
            (Editor::Backups, ""),
            (Editor::Family, "claude"),
            (Editor::Order, "claude"),
        ] {
            let (ctx, mut state) = page();
            state.open_account_dialog(AccountTask::Edit(kind), family.into(), None);
            if let Some((method, _)) = state.account_dialog.as_ref().unwrap().preload() {
                state.account_answered(method, Ok(&json!({"values":{},"revision":"r","backups":[]})));
            }
            for _ in 0..3 {
                press(&ctx, &mut state, None);
            }
            assert!(!state.account_dialog.as_ref().unwrap().busy, "{kind:?}");
            press(&ctx, &mut state, Some(Key::Escape));
            assert!(state.account_dialog.is_none(), "{kind:?}");
        }
    }

    /// Every form, filled where it shows more then.
    fn forms() -> Vec<(Editor, &'static str, serde_json::Value)> {
        let prices = json!({"prices":{"gpt-6.2-sol":{"input":1.25}}});
        let budget = json!({"plan":{"kind":"budget","usd":50,"day":1,"time":"00:00","zone":"UTC"}});
        vec![
            (Editor::Add, "claude", json!({})),
            (Editor::Add, "codex", json!({})),
            (Editor::Api, "claude", json!({})),
            (Editor::Azure, "codex", prices),
            (Editor::Bedrock, "claude", json!({"source":"keys"})),
            (Editor::Vertex, "pi", json!({})),
            (Editor::Import, "claude", json!({})),
            (Editor::Homes, "claude", json!({})),
            (Editor::Proxy, "claude", json!({})),
            (Editor::Priority, "claude", json!({"priority":3,"weight":9})),
            (Editor::Ceiling, "claude", json!({"windowId":"weekly","percent":100})),
            (Editor::Fast, "codex", json!({})),
            (Editor::Plan, "claude", budget),
            (Editor::Preferences, "", json!({"balanceNewAgents":true,"usageAlert":100,"usageAlerts":{"work":100},
                "modelFallbacks":[{"provider":"claude","from":"a","to":"b"}]})),
            (Editor::Backups, "", json!({})),
            (Editor::Activity, "", json!({})),
            (Editor::Preview, "claude", json!({})),
            (Editor::Family, "claude", json!({})),
            (Editor::Order, "claude", json!({})),
            (Editor::Details, "claude", json!({})),
        ]
    }

    /// The painted texts of a form with their visible places, and the place of the dialog.
    fn painted(ctx: &egui::Context, state: &mut AppState) -> (Vec<(String, egui::Rect)>, egui::Rect) {
        fn texts(shape: &egui::Shape, clip: egui::Rect, found: &mut Vec<(String, egui::Rect)>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| texts(shape, clip, found)),
                egui::Shape::Text(text) if !text.galley.text().is_empty() => {
                    let rect = text.galley.rect.translate(text.pos.to_vec2());
                    if clip.intersects(rect) {
                        found.push((text.galley.text().to_owned(), rect.intersect(clip)));
                    }
                }
                _ => {}
            }
        }
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1440.0, 1000.0));
        let mut found = Vec::new();
        for _ in 0..4 {
            let input = egui::RawInput { screen_rect: Some(screen), ..Default::default() };
            let output = ctx.run_ui(input, |ui| show_account_dialog(ui.ctx(), state));
            found.clear();
            output.shapes.iter().for_each(|shape| texts(&shape.shape, shape.clip_rect, &mut found));
            output.drop_without_applying_deltas();
        }
        let area = egui::AreaState::load(ctx, egui::Id::unique("account_dialog")).unwrap();
        (found, area.rect())
    }

    #[test]
    fn every_form_keeps_its_text_inside_the_dialog() {
        for (kind, family, values) in forms() {
            let (ctx, mut state) = page();
            ctx.set_fonts(crate::theme::fonts_of(false));
            let account = &mut state.subscriptions.accounts[0];
            account.label = "a-very-long-account-name-of-a-whole-team@department.example.com".into();
            account.proxy = Some("http://user:•••@a-proxy-with-a-long-name.department.example.com:8080".into());
            account.excluded_models = vec!["claude-haiku-5-5".into(); 6];
            account.usage = serde_json::from_value(
                json!({"windows":[{"id":"weekly","label":"Weekly","usedPercent":40}],"error":"a long reason ".repeat(12)}),
            )
            .unwrap();
            let account = account.clone();
            state.open_account_dialog(AccountTask::Edit(kind), family.into(), Some(&account));
            let events: Vec<_> = (0..9)
                .map(|n| json!({"at":"2026-12-28T08:00:00Z","kind":"switch","accountLabel":account.label,
                    "fromLabel":account.label,"reason":"a long reason ".repeat(12 + n)}))
                .collect();
            let backup = json!({"name":"b","at":"2026-12-28T08:00:00Z","accountCount":9,
                "labels":vec![&account.label; 9],"addedLabels":[],"removedLabels":[]});
            let answer = json!({"values":values,"revision":"r","backups":[backup],"events":events});
            if let Some((method, _)) = state.account_dialog.as_ref().unwrap().preload() {
                state.account_answered(method, Ok(&answer));
            } else {
                state.account_dialog.as_mut().unwrap().form.values = values;
            }
            state.account_dialog.as_mut().unwrap().form.choice = "b".into();
            let (texts, dialog) = painted(&ctx, &mut state);
            assert_eq!(dialog.width(), 542.0, "{kind:?}");
            assert!(texts.len() > 3, "{kind:?}: {texts:?}");
            for (text, rect) in texts {
                assert!(dialog.shrink(20.0).x_range().contains(rect.right()), "{kind:?}: {text:?} at {rect:?}");
            }
        }
    }

    #[test]
    fn an_account_follows_the_common_alert_until_its_own_is_set() {
        let (ctx, mut state) = page();
        ctx.enable_accesskit();
        state.open_account_dialog(AccountTask::Edit(Editor::Preferences), String::new(), None);
        let answer = json!({"values":{"usageAlert":83,"usageAlerts":{}},"revision":"r"});
        state.account_answered("settings.preferences.read", Ok(&answer));
        let click = |state: &mut AppState, name: &str| {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 3000.0));
            let run = |state: &mut AppState, events| {
                let input = egui::RawInput { screen_rect: Some(screen), events, focused: true, ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| show_account_dialog(ui.ctx(), state));
                let update = output.platform_output.accesskit_update.take().unwrap();
                output.drop_without_applying_deltas();
                update
            };
            run(state, Vec::new());
            // The form scrolls; its last rows are the alerts.
            for _ in 0..40 {
                let unit = egui::MouseWheelUnit::Point;
                let delta = egui::vec2(0.0, -200.0);
                let phase = egui::TouchPhase::Move;
                let source = egui::MouseWheelSource::Wheel;
                let wheel = Event::MouseWheel { unit, delta, modifiers: Modifiers::NONE, phase, source };
                run(state, vec![Event::PointerMoved(screen.center()), wheel]);
            }
            let nodes = run(state, Vec::new()).nodes;
            let (_, node) = nodes.iter().find(|(_, node)| node.label() == Some(name)).expect(name);
            let at = node.bounds().unwrap();
            let at = egui::pos2((at.x0 + at.x1) as f32 * 0.5, (at.y0 + at.y1) as f32 * 0.5);
            for pressed in [true, false] {
                let button = egui::PointerButton::Primary;
                let press = Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE };
                run(state, vec![Event::PointerMoved(at), press]);
            }
            state.account_dialog.as_ref().unwrap().form.values.clone()
        };
        assert_eq!(click(&mut state, "Alert for Work: more")["usageAlerts"], json!({"work":85}));
        let values = click(&mut state, "Notify when a window is used to: less");
        assert_eq!((&values["usageAlert"], &values["usageAlerts"]), (&json!(80), &json!({"work":85})));
        assert_eq!(click(&mut state, "Follow the common value")["usageAlerts"], json!({}));
    }

    #[test]
    fn an_account_is_added_once_its_required_fields_are_filled() {
        for (kind, family, fields) in [
            (Editor::Api, "claude", vec!["label", "key"]),
            (Editor::Azure, "codex", vec!["label", "endpoint", "key"]),
            (Editor::Bedrock, "claude", vec!["label", "region"]),
            (Editor::Import, "claude", vec!["path"]),
        ] {
            let (_, mut state) = page();
            state.open_account_dialog(AccountTask::Edit(kind), family.into(), None);
            let mut dialog = state.account_dialog.unwrap();
            dialog.form.loaded = true;
            for field in fields {
                assert!(!question(&dialog).3, "{kind:?} without {field}");
                dialog.form.values[field] = json!("filled");
            }
            assert!(question(&dialog).3, "{kind:?}");
        }
    }

    #[test]
    fn a_backup_can_be_restored_only_where_there_is_one() {
        for (backups, button) in [(json!([]), "Close"), (json!([{"name":"b"}]), "Restore")] {
            let (_, mut state) = page();
            state.open_account_dialog(AccountTask::Edit(Editor::Backups), String::new(), None);
            state.account_answered("subscriptions.backups.list", Ok(&json!({"backups":backups})));
            assert_eq!(question(state.account_dialog.as_ref().unwrap()).2, button);
        }
    }

    #[test]
    fn the_prices_of_an_account_are_shown_with_its_credentials() {
        for (kind, family) in [(Editor::Azure, "codex"), (Editor::Bedrock, "claude")] {
            let (ctx, mut state) = page();
            let account = state.subscriptions.accounts[0].clone();
            state.open_account_dialog(AccountTask::Edit(kind), family.into(), Some(&account));
            state.account_dialog.as_mut().unwrap().form.values = json!({"prices":{"gpt-6.2-sol":{"input":1.25}}});
            let (texts, _) = painted(&ctx, &mut state);
            for wanted in ["gpt-6.2-sol", "1.25"] {
                assert!(texts.iter().any(|(text, _)| text == wanted), "{kind:?}: {wanted} in {texts:?}");
            }
        }
    }

    #[test]
    fn a_provider_with_one_way_to_add_an_account_goes_right_to_the_sign_in() {
        for (family, task) in [
            ("grok", AccountTask::SignIn),
            ("muse", AccountTask::SignIn),
            ("codex", AccountTask::Edit(Editor::Add)),
            ("pi", AccountTask::Edit(Editor::Add)),
        ] {
            let (_, mut state) = page();
            open_adding(&mut state, family.into());
            assert_eq!(state.account_dialog.unwrap().task, task, "{family}");
        }
    }

    #[test]
    fn an_unchanged_name_leaves_the_button_dimmed() {
        let (ctx, mut state) = page();
        ctx.enable_accesskit();
        open(&mut state, AccountTask::Rename);
        for (name, is_dimmed) in [("Work", true), ("Office", false), ("", true)] {
            state.account_dialog.as_mut().unwrap().text = name.into();
            press(&ctx, &mut state, None);
            let mut output = ctx.run_ui(Default::default(), |ui| show_account_dialog(ui.ctx(), &mut state));
            let update = output.platform_output.accesskit_update.take().unwrap();
            output.drop_without_applying_deltas();
            let mut buttons = update.nodes.iter().filter(|(_, node)| node.label() == Some("Rename"));
            let (_, button) = buttons.next().expect("a button");
            assert_eq!(button.is_disabled(), is_dimmed, "{name:?}");
        }
    }

    #[test]
    fn the_menu_offers_only_what_the_account_can_do() {
        let (_, state) = page();
        let mut account = state.subscriptions.accounts[0].clone();
        let tasks = |account: &SubscriptionAccount| {
            menu_tasks(account, false)
                .into_iter()
                .filter_map(|(action, ..)| match action {
                    crate::ui::plugins::AccountAction::Ask(task) => Some(task),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(
            tasks(&account),
            [
                AccountTask::SignIn,
                AccountTask::Redeem,
                AccountTask::Edit(Editor::Priority),
                AccountTask::Edit(Editor::Plan),
                AccountTask::Edit(Editor::Details),
                AccountTask::Rename,
                AccountTask::Remove
            ]
        );
        account.kind = "main".into();
        account.auth = "api".into();
        account.usage.as_mut().unwrap().resets.as_mut().unwrap().usable_now = false;
        assert_eq!(
            tasks(&account),
            [
                AccountTask::Edit(Editor::Api),
                AccountTask::Edit(Editor::Plan),
                AccountTask::Edit(Editor::Details),
                AccountTask::Rename
            ]
        );
    }

    #[test]
    fn editing_a_proxy_never_resubmits_the_masked_password() {
        let (_, mut state) = page();
        let a = &mut state.subscriptions.accounts[0];
        a.proxy = Some("https://user:•••@example.org".into());
        a.proxy_editable = true;
        assert!(
            menu_tasks(a, false)
                .iter()
                .any(|(action, ..)| *action == crate::ui::plugins::AccountAction::Ask(AccountTask::Edit(Editor::Proxy)))
        );
        open(&mut state, AccountTask::Edit(Editor::Proxy));
        let d = state.account_dialog.as_ref().unwrap();
        assert_eq!(d.editor_request(Editor::Proxy).unwrap().1, json!({"accountId":"work","proxy":""}));
    }

    #[test]
    fn signed_out_and_capped_accounts_do_not_offer_resets_or_picks() {
        let (_, state) = page();
        let mut a = state.subscriptions.accounts[0].clone();
        for status in ["signed_out", "limited"] {
            a.status = status.into();
            a.ceiling_hit = status == "limited";
            assert!(!a.selectable(false));
            assert!(
                !menu_tasks(&a, false)
                    .iter()
                    .any(|(action, ..)| *action == crate::ui::plugins::AccountAction::Ask(AccountTask::Redeem))
            );
        }
        a.ceiling_hit = false;
        assert!(a.selectable(false));
        assert!(!a.selectable(true));
    }

    #[test]
    fn the_link_and_the_code_follow_the_provider() {
        let login = |family: &str, method: &str, url: Option<&str>, code_url: Option<&str>| LoginView {
            family: family.into(),
            method: method.into(),
            url: url.map(Into::into),
            code_url: code_url.map(Into::into),
            ..Default::default()
        };
        assert_eq!(sign_in_link(&login("claude", "code", Some("a"), Some("b"))), (Some("b"), true));
        assert_eq!(sign_in_link(&login("claude", "browser", Some("a"), Some("b"))), (Some("a"), false));
        assert_eq!(sign_in_link(&login("claude", "browser", None, Some("b"))), (Some("b"), true));
        assert_eq!(sign_in_link(&login("codex", "code", Some("a"), None)), (Some("a"), false));
    }

    #[test]
    fn isolated_browser_profile_menu_and_reset_dialog_gate_on_feature_flag() {
        use crate::plugins::BrowserProfileInfo;
        use crate::ui::plugins::AccountAction;

        let (ctx, mut state) = page();
        let a = &mut state.subscriptions.accounts[0];
        a.browser_profile = Some(BrowserProfileInfo {
            enabled: true,
            profile_dir: "/tmp/paseo/browser-profiles/claude-work".into(),
            created_at: "2026-12-31T00:00:00Z".into(),
            last_used_at: None,
        });

        // Hidden when experimental flag is off.
        let off = menu_tasks(a, false);
        assert!(!off.iter().any(|(act, ..)| *act == AccountAction::OpenBrowserProfile));
        assert!(!off.iter().any(|(act, ..)| *act == AccountAction::Ask(AccountTask::ResetBrowserProfile)));

        // Visible when experimental flag is on and account has an enabled browser profile.
        let on = menu_tasks(a, true);
        assert!(on.iter().any(|(act, _, label)| *act == AccountAction::OpenBrowserProfile && *label == "Open browser profile"));
        assert!(on.iter().any(|(act, _, label)| *act == AccountAction::Ask(AccountTask::ResetBrowserProfile) && *label == "Reset browser profile"));

        // Reset dialog renders cleanly and Escape cancels without sending RPC.
        open(&mut state, AccountTask::ResetBrowserProfile);
        (0..2).for_each(|_| press(&ctx, &mut state, None));
        assert!(!state.account_dialog.as_ref().unwrap().busy);
        press(&ctx, &mut state, Some(Key::Escape));
        assert!(state.account_dialog.is_none());
    }
}
