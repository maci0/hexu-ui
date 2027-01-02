//! Provider and registry forms for the Subscriptions page.

use super::*;
use crate::accounts::Editor;
use crate::display::{capitalize, plural};
use crate::plugins::SubscriptionsStateView;
use crate::theme::ui_row;
use crate::ui::settings::setting_row;
use crate::ui::widgets::{
    CONTROL_HEIGHT, MENU_ROW_HEIGHT, Tone, checkbox, fact_row, hairline, notice, paint_cached_text, paint_focus_ring,
    paint_hover, paint_icon, paint_truncated_text, segmented_control, stepper_in_words, tooltip,
};
use egui::{Align, Align2, CornerRadius, Layout, Sense, Stroke, StrokeKind, Vec2};
use serde_json::{Value, json};

pub(super) enum Step {
    Open(AccountTask, Option<String>),
    Query(&'static str, Value),
}

fn string(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}

/// Names joined by commas.
fn names(list: &Value) -> String {
    list.as_array().into_iter().flatten().map(string).collect::<Vec<_>>().join(", ")
}

const SHARE_SESSIONS: (&str, &str) = ("shareSessions", "Share the sessions folder of the CLI");

fn note(ui: &mut Ui, p: &Palette, text: impl Into<String>) {
    wrapped(ui, muted(p, text));
}

fn heading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(RichText::new(text).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
}

/// Starts another part of a form.
fn part(ui: &mut Ui, p: &Palette, title: &str) {
    ui.add_space(4.0);
    hairline(ui, p);
    ui.add_space(4.0);
    heading(ui, p, title);
}

/// A control with its name above it.
fn named<R>(ui: &mut Ui, p: &Palette, name: &str, control: impl FnOnce(&mut Ui) -> R) -> R {
    let shown = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        ui.label(muted(p, name));
        control(ui)
    });
    shown.inner
}

/// A name with its control at the right edge.
fn row(ui: &mut Ui, p: &Palette, name: &str, control: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT));
    ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_height(size.y);
        ui.spacing_mut().item_spacing.x = 8.0;
        control(ui);
        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
            let text = RichText::new(name).font(ui_font(Weight::Regular, 13.0)).color(p.foreground);
            ui.add(Label::new(text).truncate());
        });
    });
}

fn hinted_field(ui: &mut Ui, p: &Palette, data: &mut Value, key: &str, label: &str, hint: &str) {
    let password = matches!(key, "key" | "proxy" | "accessKeyId" | "secretAccessKey" | "sessionToken");
    let mut text = string(&data[key]).to_owned();
    named(ui, p, label, |ui| {
        let style = FieldStyle { password, ..Default::default() };
        let response = text_field(ui, p, key, &mut text, hint, ui.available_width(), style);
        ui.ctx().accesskit_node_builder(response.id, |node| node.set_label(label));
        if response.changed() {
            data[key] = Value::String(text);
        }
    });
}

fn field(ui: &mut Ui, p: &Palette, data: &mut Value, key: &str, label: &str) {
    hinted_field(ui, p, data, key, label, "");
}

/// Two short fields beside each other.
fn field_pair(ui: &mut Ui, p: &Palette, data: &mut Value, fields: [(&str, &str); 2]) {
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.columns(2, |sides| {
            for (ui, (key, label)) in sides.iter_mut().zip(fields) {
                field(ui, p, data, key, label);
            }
        });
    });
}

/// Boxes to tick, closer to each other than the parts of the form.
fn checks(ui: &mut Ui, p: &Palette, data: &mut Value, rows: &[(&str, &str)]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        for (key, label) in rows {
            let before = data[*key].as_bool().unwrap_or_default();
            let mut on = before;
            checkbox(ui, p, &mut on, label);
            if on != before || data[*key].is_null() {
                data[*key] = json!(on);
            }
        }
    });
}

fn choice(ui: &mut Ui, p: &Palette, data: &mut Value, key: &str, label: &str, choices: &[(&str, &str)]) {
    let picked = named(ui, p, label, |ui| segmented_control(ui, p, choices, string(&data[key])));
    if let Some(picked) = picked {
        data[key] = json!(picked);
    }
}

/// What a number reads as.
type Words = fn(usize) -> String;

fn percent_or_off(n: usize) -> String {
    if n == 0 { "Off".into() } else { format!("{n}%") }
}

/// The buttons that change the number in `v`, with a step for wide ranges.
fn stepper(ui: &mut Ui, p: &Palette, v: &mut Value, label: &str, min: usize, max: usize, words: Words) {
    let before = v.as_u64().map_or(min, |n| n as usize).clamp(min, max);
    let mut n = before;
    let step = if max >= 100 { 5 } else { 1 };
    // One width for all, as they stand in a column.
    stepper_in_words(ui, p, label, &mut n, min..=max, step, 72.0, words);
    if n != before {
        *v = json!(n);
    }
}

fn number(ui: &mut Ui, p: &Palette, v: &mut Value, label: &str, min: usize, max: usize, words: Words) {
    row(ui, p, label, |ui| stepper(ui, p, v, label, min, max, words));
}

fn secondary(ui: &mut Ui, p: &Palette, label: &str) -> bool {
    TextButton::new(ButtonKind::Secondary, label).show(ui, p).clicked()
}

fn visible_rows(ui: &mut Ui, count: usize, row_h: f32, mut draw: impl FnMut(&mut Ui, usize)) {
    let top = ui.cursor().top();
    let first = (((ui.clip_rect().top() - top) / row_h).floor() as usize).min(count);
    let end = (((ui.clip_rect().bottom() - top) / row_h).ceil() as usize).clamp(first, count);
    if first > 0 {
        ui.add_space(first as f32 * row_h);
    }
    for i in first..end {
        draw(ui, i);
    }
    if end < count {
        ui.add_space((count - end) as f32 * row_h);
    }
}

/// A way to go on, such as a kind of account to add.
fn way(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, detail: &str) -> bool {
    let size = Vec2::new(ui.available_width(), ui_row(50.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    let hot = resp.hovered() || resp.has_focus();
    let radius = CornerRadius::same(if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        8
    });
    paint_hover(ui, p, resp.id, rect, radius, hot);
    let border = if hot { p.hover_border() } else { p.border };
    ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, border), StrokeKind::Inside);
    paint_focus_ring(ui, p, rect, &resp);
    let cy = rect.center().y;
    let tint = if hot { p.foreground } else { p.foreground_muted };
    paint_icon(ui, icon, rect.left_center() + Vec2::new(22.0, 0.0), 16.0, tint);
    paint_icon(ui, Icon::ChevronRight, rect.right_center() - Vec2::new(18.0, 0.0), 14.0, tint);
    let (left, room) = (rect.left() + 42.0, (rect.width() - 42.0 - 32.0).max(0.0));
    let title_font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), left, cy - ui_row(9.0), room, title, title_font, p.foreground);
    let detail_font = ui_font(Weight::Regular, 12.0);
    paint_truncated_text(ui.painter(), left, cy + ui_row(9.0), room, detail, detail_font, p.foreground_muted);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), title));
    resp.clicked()
}

fn settings(ui: &mut Ui, p: &Palette, v: &mut Value, subs: &SubscriptionsStateView) {
    heading(ui, p, "At a limit");
    checks(
        ui,
        p,
        v,
        &[
            ("autoSwitch", "Move agents when an account reaches its limit"),
            ("autoContinue", "Resume interrupted turns after a switch or reset"),
            ("autoResumeAfterLimit", "Resume when a limit resets"),
            ("codexSameConversation", "Keep the same Codex conversation when switching"),
            ("autoRedeem", "Spend a banked reset when all accounts are limited"),
            ("useCredits", "Spend ChatGPT credits past the limit"),
            ("paidApiFallback", "Allow paid API fallback when subscriptions run out"),
        ],
    );
    let tries: Words = |n| if n == 0 { "None".into() } else { n.to_string() };
    number(ui, p, &mut v["failoverRetries"], "Retries after a switch", 0, 3, tries);
    field(ui, p, v, "continuePrompt", "Message that resumes a turn");

    part(ui, p, "New agents");
    checks(
        ui,
        p,
        v,
        &[
            ("balanceNewAgents", "Balance new agents across accounts"),
            ("moveAgentsOnDefaultChange", "Move unpinned agents when the default changes"),
        ],
    );
    if v["balanceNewAgents"] == true {
        let choices = [("usage", "Quota"), ("soonest", "Reset"), ("weighted", "Weight"), ("fill_first", "Fill first")];
        choice(ui, p, v, "routingStrategy", "Choose the account by", &choices);
    }

    part(ui, p, "When all accounts are limited");
    checks(ui, p, v, &[("forkOtherProvider", "Continue in a new agent of another provider")]);
    choice(ui, p, v, "claudeForkDestination", "Continue Claude on", &[("codex", "Codex"), ("opencode", "OpenCode")]);
    hinted_field(ui, p, v, "forkOpenCodeModel", "OpenCode model ID", "Default of the host");
    hinted_field(ui, p, v, "forkOpenCodeThinking", "OpenCode thinking option", "Default of the model");

    part(ui, p, "Backup models for new agents");
    fallback_rules(ui, p, v);

    part(ui, p, "Composer and sign-ins");
    let mut rows = vec![
        ("showComposerPill", "Show accounts in the composer"),
        ("keepComposerPill", "Keep the account visible when the regular control is hidden"),
        ("shareMcpSignIns", "Copy MCP sign-ins between Claude accounts"),
    ];
    if subs.setup.get("claudeConfigDirs") == Some(&Value::Bool(true)) {
        rows.push(("routeClaudeConfigDirs", "Route provider-specific Claude folders"));
    }
    checks(ui, p, v, &rows);

    if v.get("experimental").is_some_and(Value::is_object) || subs.isolated_browser_profiles {
        part(ui, p, "Experimental");
        if !v["experimental"].is_object() {
            v["experimental"] = json!({});
        }
        checks(
            ui,
            p,
            &mut v["experimental"],
            &[(
                "isolatedBrowserProfiles",
                "Isolated in-app browser profiles (Experimental)",
            )],
        );
        note(
            ui,
            p,
            "Save an isolated in-app browser profile per account during sign-in so browser logins and cookies stay separate.",
        );
    }

    part(ui, p, "Alerts");
    checks(ui, p, v, &[("reminderAlerts", "Notify before renewals and before banked resets expire")]);
    number(ui, p, &mut v["usageAlert"], "Notify when a window is used to", 0, 100, percent_or_off);
    if subs.accounts.is_empty() {
        return;
    }
    note(ui, p, "Accounts follow this value until you change theirs.");
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        visible_rows(ui, subs.accounts.len(), ui_row(CONTROL_HEIGHT), |ui, i| {
            let a = &subs.accounts[i];
            ui.push_id(&a.id, |ui| account_alert(ui, p, v, a));
        });
    });
}

/// The usage at which `a` alerts, which is its own once it was changed here.
fn account_alert(ui: &mut Ui, p: &Palette, v: &mut Value, a: &SubscriptionAccount) {
    let own = v["usageAlerts"].get(&a.id).cloned();
    let is_own = own.is_some();
    let shown = own.unwrap_or_else(|| v["usageAlert"].clone());
    let mut alert = shown.clone();
    row(ui, p, &a.label, |ui| {
        stepper(ui, p, &mut alert, &format!("Alert for {}", a.label), 0, 100, percent_or_off);
        if is_own && IconButton::new(Icon::RotateCcw, "Follow the common value").small().show(ui, p).clicked() {
            alert = Value::Null;
        }
    });
    if alert.is_null() && is_own {
        if let Some(alerts) = v["usageAlerts"].as_object_mut() {
            alerts.remove(&a.id);
        }
    } else if alert != shown {
        v["usageAlerts"][&a.id] = alert;
    }
}

fn fallback_rules(ui: &mut Ui, p: &Palette, v: &mut Value) {
    if !v["modelFallbacks"].is_array() {
        v["modelFallbacks"] = json!([]);
    }
    let legacy = v["modelFallback"].take();
    let Some(rules) = v["modelFallbacks"].as_array_mut() else { return };
    if legacy.is_object() && !rules.iter().any(|r| r["provider"] == legacy["provider"] && r["from"] == legacy["from"]) {
        rules.push(legacy);
    }
    let mut remove = None;
    for (i, rule) in rules.iter_mut().enumerate() {
        let frame = egui::Frame::new()
            .fill(p.surface0)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(if p.win2k || p.macos9 || p.nextstep {
                0
            } else if p.winxp {
                4
            } else {
                8
            }))
            .inner_margin(egui::Margin::same(12));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.push_id(("rule", i), |ui| {
                row(ui, p, &format!("Rule {}", i + 1), |ui| {
                    if IconButton::new(Icon::Trash, "Remove rule").danger().small().show(ui, p).clicked() {
                        remove = Some(i);
                    }
                    let choices = [("claude", "Claude"), ("codex", "Codex"), ("antigravity", "Antigravity")];
                    if let Some(provider) = segmented_control(ui, p, &choices, string(&rule["provider"])) {
                        rule["provider"] = json!(provider);
                    }
                });
                field_pair(ui, p, rule, [("from", "Unavailable model"), ("to", "Replacement model")]);
            });
        });
    }
    if let Some(i) = remove {
        rules.remove(i);
    }
    if rules.len() < 16 && TextButton::new(ButtonKind::Secondary, "Add rule").icon(Icon::Plus).show(ui, p).clicked() {
        rules.push(json!({"provider":"claude","from":"","to":""}));
    }
}

/// The ways to add an account of `family` beside signing in.
fn other_ways(family: &str) -> Vec<(Editor, Icon, &'static str, &'static str)> {
    use Editor::*;
    let mut ways = Vec::new();
    match family {
        "antigravity" => ways.push((Api, Icon::KeyRound, "Gateway API key", "Use a Gemini-compatible gateway.")),
        "claude" | "codex" | "pi" => {
            ways.push((Api, Icon::KeyRound, "API key or token", "Pay per use with a key of the provider."));
        }
        _ => {}
    }
    if family == "codex" {
        ways.push((Azure, Icon::Cloud, "Azure OpenAI", "Pay per use for models deployed in Azure."));
    }
    if family == "claude" {
        ways.push((Bedrock, Icon::Cloud, "AWS Bedrock", "Pay per use through an AWS account."));
    }
    if matches!(family, "claude" | "antigravity" | "pi") {
        ways.push((Vertex, Icon::Cloud, "Vertex AI", "Pay per use through a Google Cloud project."));
    }
    if matches!(family, "claude" | "pi") {
        ways.push((Import, Icon::Import, "Import a folder", "Use an account folder that is already signed in."));
    }
    ways
}

/// What adding an account of `family` opens: the choices, or the sign-in where it is the only one.
pub(super) fn first_step(family: &str) -> AccountTask {
    if other_ways(family).is_empty() { AccountTask::SignIn } else { AccountTask::Edit(Editor::Add) }
}

fn add(ui: &mut Ui, p: &Palette, v: &mut Value, family: &str, isolated_browser_profiles: bool) -> Option<AccountTask> {
    let mut picked = None;
    if isolated_browser_profiles && v["useInAppBrowser"].is_null() {
        v["useInAppBrowser"] = json!(true);
    }
    if family == "claude" {
        heading(ui, p, "Subscription");
        let hint = "http://proxy.example.com:8080";
        hinted_field(ui, p, v, "proxy", "Proxy for the sign-in and agents (optional)", hint);
        let mut rows = vec![SHARE_SESSIONS];
        if isolated_browser_profiles {
            rows.push(("useInAppBrowser", "Use isolated in-app browser profile (Experimental)"));
        }
        checks(ui, p, v, &rows);
        if TextButton::new(ButtonKind::Secondary, "Sign in").icon(Icon::LogIn).show(ui, p).clicked() {
            picked = Some(AccountTask::SignIn);
        }
        part(ui, p, "Other accounts");
    } else if family != "pi" {
        if isolated_browser_profiles {
            checks(
                ui,
                p,
                v,
                &[("useInAppBrowser", "Use isolated in-app browser profile (Experimental)")],
            );
        }
        if way(ui, p, Icon::LogIn, "Subscription", &format!("Sign in to {}.", provider_label(family))) {
            picked = Some(AccountTask::SignIn);
        }
    }
    for (editor, icon, title, detail) in other_ways(family) {
        if way(ui, p, icon, title, detail) {
            picked = Some(AccountTask::Edit(editor));
        }
    }
    picked
}

pub(super) fn editor(
    ui: &mut Ui,
    p: &Palette,
    d: &mut AccountDialog,
    kind: Editor,
    subs: &SubscriptionsStateView,
    a: Option<&SubscriptionAccount>,
) -> Option<Step> {
    use Editor::*;
    ui.spacing_mut().item_spacing.y = 10.0;
    let mut step = None;
    let family = d.family.as_str();
    let adding = d.account_id.is_none();
    let f = &mut d.form;
    let v = &mut f.values;
    let mut open = |task| step = Some(Step::Open(task, None));
    if matches!(kind, Api | Bedrock | Azure | Vertex) {
        note(ui, p, "Billed per use. Credentials are stored on the daemon host.");
        if adding || kind == Vertex {
            field(ui, p, v, "label", "Account name");
        } else {
            note(ui, p, "Leave secret fields empty to keep the saved credentials.");
        }
    }
    match kind {
        Add => {
            if let Some(task) = add(ui, p, v, family, subs.isolated_browser_profiles) {
                open(task);
            }
        }
        Api | Azure => {
            if kind == Azure {
                hinted_field(ui, p, v, "endpoint", "Endpoint", "https://my-resource.openai.azure.com");
            } else if family == "antigravity" {
                field(ui, p, v, "baseUrl", "URL of the Gemini-compatible gateway");
            } else if family != "codex" {
                hinted_field(ui, p, v, "baseUrl", "Base URL (optional)", "https://api.anthropic.com");
            }
            if kind == Api && family == "claude" {
                let kinds = [("api_key", "API key"), ("auth_token", "Bearer token")];
                choice(ui, p, v, "keyKind", "Credential type", &kinds);
            }
            field(ui, p, v, "key", "API key or token");
            if adding && family != "codex" {
                hinted_field(ui, p, v, "proxy", "Proxy (optional)", "http://proxy.example.com:8080");
            }
            if kind == Api && family == "claude" {
                let mut rows = vec![
                    ("disableTelemetry", "Disable telemetry"),
                    ("disableErrorReporting", "Disable error reporting"),
                    ("disableNonessentialTraffic", "Only send model traffic"),
                ];
                rows.extend(adding.then_some(SHARE_SESSIONS));
                checks(ui, p, v, &rows);
            }
            if kind == Azure && !adding {
                prices(ui, p, v, &mut f.choice);
            }
        }
        Bedrock => {
            field(ui, p, v, "region", "AWS region");
            let sources = [("host", "Host"), ("profile", "Profile"), ("keys", "Keys")];
            choice(ui, p, v, "source", "Credentials", &sources);
            if v["source"] == "profile" {
                field(ui, p, v, "profile", "AWS profile");
            }
            if v["source"] == "keys" {
                field_pair(ui, p, v, [("accessKeyId", "Access key ID"), ("secretAccessKey", "Secret access key")]);
                field(ui, p, v, "sessionToken", "Session token (optional)");
            }
            if adding {
                checks(ui, p, v, &[SHARE_SESSIONS]);
            }
            part(ui, p, "Model IDs (optional)");
            field_pair(ui, p, &mut v["models"], [("model", "Default"), ("opus", "Opus")]);
            field_pair(ui, p, &mut v["models"], [("sonnet", "Sonnet"), ("haiku", "Haiku")]);
            if !adding {
                prices(ui, p, v, &mut f.choice);
            }
        }
        Vertex => {
            field(ui, p, v, "credentialsPath", "Service account file on the host (JSON, optional)");
            field_pair(ui, p, v, [("project", "Project"), ("region", "Region")]);
            checks(ui, p, v, &[("openCode", "Use with OpenCode")]);
            if family == "pi" || v["openCode"] == true {
                field(ui, p, v, "model", "Model ID");
            }
            if secondary(ui, p, "Find endpoints") {
                let mut input = json!({"project":v["project"],"region":v["region"]});
                if let Some(id) = &d.account_id {
                    input["accountId"] = json!(id);
                }
                step = Some(Step::Query("subscriptions.vertex", input));
            }
            if let Some(items) = f.result.as_array() {
                if items.is_empty() {
                    note(ui, p, "No endpoints found.");
                } else {
                    for item in items {
                        let traffic = format!("{} · {}% of the traffic", string(&item["endpoint"]), item["traffic"]);
                        fact_row(ui, p, string(&item["name"]), &traffic);
                    }
                }
            }
        }
        Import => {
            hinted_field(ui, p, v, "path", "Account folder on the host", "~/.claude-work");
            let found = subs.setup.get("unclaimedHomes").and_then(Value::as_array).filter(|found| !found.is_empty());
            if let Some(found) = found {
                named(ui, p, "Folders found on the host", |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    visible_rows(ui, found.len(), ui_row(MENU_ROW_HEIGHT), |ui, i| {
                        let path = &found[i];
                        let row = MenuRow {
                            icon: Some(Icon::Folder),
                            label: string(path),
                            selected: v["path"] == *path,
                            ..Default::default()
                        };
                        if menu_row(ui, p, row).clicked() {
                            v["path"] = path.clone();
                        }
                    });
                });
            }
        }
        Homes => {
            hinted_field(ui, p, v, "dir", "Folder on the host", "Default location");
            note(ui, p, "The plugin moves the account folders that exist. An empty field means the default location.");
        }
        Migrate => note(ui, p, "The scripts that start Claude move to the launcher folder of the plugin."),
        Proxy => {
            if let Some(a) = a {
                if let Some(reason) = a.details.get("proxyBlocked").and_then(Value::as_str) {
                    notice(ui, p, Icon::TriangleAlert, Tone::Warning, reason);
                }
                let own = a.proxy.as_deref().unwrap_or("None, uses the settings of the host");
                let mut rows = vec![("Current proxy", own.to_owned())];
                rows.extend(proxy_facts(a));
                facts(ui, p, &rows);
            }
            if a.is_some_and(|a| a.proxy.is_some()) {
                let mut clear = f.choice == "clear";
                checkbox(ui, p, &mut clear, "Remove the proxy and use the settings of the host");
                f.choice = if clear { "clear".into() } else { String::new() };
            }
            if f.choice != "clear" {
                let hint = "http://user:password@proxy.example.com:8080";
                hinted_field(ui, p, v, "proxy", "New HTTP or HTTPS proxy", hint);
            }
        }
        Sessions => note(
            ui,
            p,
            if v["shared"] == true {
                "The account will use the sessions folder of the CLI. Running sessions of all accounts there see each other."
            } else {
                "The account will use a sessions folder of its own."
            },
        ),
        Priority => {
            let automatic: Words = |n| if n == 0 { "Automatic".into() } else { n.to_string() };
            number(ui, p, &mut v["priority"], "Priority (1 goes first)", 0, 9, automatic);
            if v["priority"] == 0 {
                v["priority"] = Value::Null;
            }
            number(ui, p, &mut v["weight"], "Weight in the rotation", 1, 9, |n| format!("{n}×"));
            let changed = named(ui, p, "Models to skip, separated by commas", |ui| {
                let hint = "claude-haiku-5-5";
                text_field(ui, p, "excluded", &mut d.text, hint, ui.available_width(), FieldStyle::default()).changed()
            });
            if changed {
                v["excludedModels"] =
                    json!(d.text.split(',').map(str::trim).filter(|s| !s.is_empty()).collect::<Vec<_>>());
            }
        }
        Ceiling => {
            let mut windows: Vec<_> = a.and_then(|a| a.usage.as_ref()).into_iter().flat_map(|u| &u.windows).collect();
            windows.sort_by_key(|w| w.rank());
            if windows.is_empty() {
                note(ui, p, "No usage windows available yet.");
            } else {
                named(ui, p, "Usage window", |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    for w in windows {
                        let selected = v["windowId"] == w.id;
                        let detail = format!("{:.0}% used", w.used_percent);
                        let row = MenuRow { label: &w.label, detail: &detail, selected, ..Default::default() };
                        if menu_row(ui, p, row).clicked() {
                            v["windowId"] = json!(w.id);
                            v["percent"] = json!(a.map_or(100.0, |a| a.ceiling(w)) as u8);
                        }
                    }
                });
            }
            if v["windowId"].is_string() {
                let limit: Words = |n| if n >= 100 { "No limit".into() } else { format!("{n}%") };
                number(ui, p, &mut v["percent"], "Stop using the account at", 1, 100, limit);
            }
        }
        Fast => {
            hinted_field(ui, p, v, "until", "Last day of Fast mode", "2027-01-31");
            hinted_field(ui, p, v, "zone", "Time zone", "UTC");
            note(ui, p, "Agents of this account use Fast mode through the end of that day where they can. It typically uses more quota.");
        }
        Plan => plan(ui, p, v, a.is_some_and(SubscriptionAccount::is_api)),
        Preferences => settings(ui, p, v, subs),
        Backups => backups(ui, p, &f.result, &mut f.choice),
        Activity => activity(ui, p, &f.result),
        Preview => {
            hinted_field(ui, p, v, "model", "Model ID", "Any model");
            let family_accounts: Vec<_> = subs.accounts.iter().filter(|a| a.family == family).collect();
            if family_accounts.is_empty() {
                note(ui, p, "No accounts in this provider yet.");
            } else {
                named(ui, p, "Pretend that an account is unavailable", |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    visible_rows(ui, family_accounts.len(), ui_row(MENU_ROW_HEIGHT), |ui, i| {
                        let account = family_accounts[i];
                        let selected = v["unavailable"] == account.id;
                        if menu_row(ui, p, MenuRow { label: &account.label, selected, ..Default::default() }).clicked() {
                            v["unavailable"] = json!(if selected { "" } else { &account.id });
                        }
                    });
                });
            }
            if f.loaded {
                part(ui, p, "The next agent");
                let selected = f.result["selected"].as_str().filter(|s| !s.is_empty()).unwrap_or("None");
                let mut rows = vec![("Account", selected.to_owned())];
                for r in f.result["reasons"].as_array().into_iter().flatten() {
                    rows.push((string(&r["label"]), string(&r["reason"]).to_owned()));
                }
                facts(ui, p, &rows);
            }
        }
        Family => {
            if matches!(family, "claude" | "pi") {
                let (homes, launchers) =
                    if family == "pi" { ("piHomes", "piLaunchers") } else { ("claudeHomes", "launchers") };
                let dir = subs.setup.get(homes).and_then(|item| item["dir"].as_str()).unwrap_or("Default location");
                setting_row(ui, p, "Account folders", dir, |ui| {
                    if secondary(ui, p, "Change") {
                        open(AccountTask::Edit(Homes));
                    }
                });
                let moves = family == "claude" && subs.setup.contains_key("launcherMigration");
                if let Some(dir) = subs.setup.get(launchers).and_then(Value::as_str) {
                    setting_row(ui, p, "Terminal launchers", dir, |ui| {
                        if moves && secondary(ui, p, "Move") {
                            open(AccountTask::Edit(Migrate));
                        }
                    });
                }
            }
            setting_row(ui, p, "Card order", "The order of the accounts on the page.", |ui| {
                if secondary(ui, p, "Edit") {
                    open(AccountTask::Edit(Order));
                }
            });
            part(ui, p, "Change all accounts");
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                for (key, icon, label) in [
                    ("clear_limits", Icon::CircleCheck, "Clear limits"),
                    ("enable_all", Icon::CirclePlay, "Enable all"),
                    ("pause_non_default", Icon::CirclePause, "Pause non-default accounts"),
                ] {
                    if family == "pi" && key == "pause_non_default" {
                        continue;
                    }
                    let row = MenuRow { icon: Some(icon), label, selected: f.choice == key, ..Default::default() };
                    if menu_row(ui, p, row).clicked() {
                        f.choice = if f.choice == key { String::new() } else { key.into() };
                    }
                }
            });
        }
        Order => {
            let mut ids = v[family].as_array().cloned().unwrap_or_default();
            let by_id: std::collections::HashMap<&str, &SubscriptionAccount> = subs
                .accounts
                .iter()
                .filter(|a| a.family == family)
                .map(|a| (a.id.as_str(), a))
                .collect();
            let mut seen = std::collections::HashSet::with_capacity(by_id.len());
            ids.retain(|id| {
                let key = string(id);
                by_id.contains_key(key) && seen.insert(key.to_owned())
            });
            for a in subs.accounts.iter().filter(|a| a.family == family) {
                if seen.insert(a.id.clone()) {
                    ids.push(json!(a.id));
                }
            }
            if ids.is_empty() {
                note(ui, p, "No accounts in this group yet.");
            } else {
                let mut swap = None;
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    visible_rows(ui, ids.len(), ui_row(CONTROL_HEIGHT), |ui, i| {
                        let Some(a) = by_id.get(string(&ids[i])).copied() else { return };
                        ui.push_id(&a.id, |ui| {
                            row(ui, p, &a.label, |ui| {
                                for (icon, name, can, to) in [
                                    (Icon::ChevronDown, "down", i + 1 < ids.len(), i + 1),
                                    (Icon::ChevronUp, "up", i > 0, i.saturating_sub(1)),
                                ] {
                                    let tip = format!("Move {} {name}", a.label);
                                    let button = IconButton::new(icon, &tip).small();
                                    if ui.add_enabled_ui(can, |ui| button.show(ui, p)).inner.clicked() {
                                        swap = Some((i, to));
                                    }
                                }
                            });
                        });
                    });
                });
                if let Some((i, to)) = swap {
                    ids.swap(i, to);
                }
            }
            v[family] = Value::Array(ids);
        }
        HideCli => note(
            ui,
            p,
            if v["hidden"] == true {
                "Hides the logins of the CLIs that other accounts can stand in for, and moves their agents to those accounts."
            } else {
                "Shows the logins of the CLIs on the page again."
            },
        ),
        Fork => {
            let to = if v["destination"] == "opencode" { "OpenCode" } else { "the other provider" };
            note(ui, p, format!("Sends this conversation to a new agent on {to}. This agent stays as it is."));
        }
        Details => {
            if let Some(a) = a
                && let Some(folder) = show_details(ui, p, a, subs)
            {
                step = Some(Step::Open(AccountTask::SignIn, Some(folder)));
            }
        }
    }
    step
}

/// Names with their values, as a table.
fn facts(ui: &mut Ui, p: &Palette, rows: &[(&str, String)]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for (name, value) in rows {
            fact_row(ui, p, name, value);
        }
    });
}

fn proxy_facts(a: &SubscriptionAccount) -> Vec<(&'static str, String)> {
    let text = |key: &str| a.details.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let inherited = a.details.get("inheritedProxy").filter(|v| v.is_object()).map(|v| {
        let (proxy, from) = (string(&v["proxy"]), string(&v["from"]));
        if from.is_empty() { proxy.to_owned() } else { format!("{proxy}, set in {from}") }
    });
    let shared = a.details.get("proxyFollowers").map(names).filter(|s| !s.is_empty());
    [("Proxy of the host", inherited), ("Proxy is set in", text("proxyFile")), ("Proxy also used by", shared)]
        .into_iter()
        .filter_map(|(name, value)| Some((name, value?)))
        .collect()
}

/// What the card has no room for.
fn detail_facts(a: &SubscriptionAccount, subs: &SubscriptionsStateView) -> Vec<(&'static str, String)> {
    let kind = if a.kind == "main" {
        "Login of the CLI"
    } else if a.is_api() {
        "Billed per use"
    } else {
        "Subscription"
    };
    let some = |text: &Option<String>| text.clone().filter(|text| !text.is_empty());
    let text = |key: &str| a.details.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
    let key = [&a.api, &a.bedrock, &a.azure]
        .into_iter()
        .flatten()
        .find_map(|v| v["keyHint"].as_str())
        .filter(|hint| !hint.is_empty())
        .map(|hint| format!("Ends in {hint}"));
    let used = a.is_api().then(|| {
        let falls_back =
            subs.paid_api_fallback && (a.fallback_eligible || a.azure.is_some() || a.bedrock.is_some());
        let when = if falls_back { "Also when all subscriptions run out" } else { "When selected or set as default" };
        when.to_owned()
    });
    let sessions = a.sessions_shared.map(|shared| if shared { "Shared with the CLI" } else { "A folder of its own" });
    let seen = a.details.get("egress").map(|v| {
        let place = [string(&v["ip"]), string(&v["country"])];
        place.into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    });
    let moving = a.details.get("moving").filter(|v| v.is_object()).map(|v| {
        let state = ["error", "stays", "waiting"].iter().map(|key| string(&v[*key])).find(|s| !s.is_empty());
        state.map_or_else(|| string(&v["to"]).to_owned(), |state| format!("{} ({state})", string(&v["to"])))
    });
    let uncounted = a.details.get("uncounted").and_then(Value::as_u64).filter(|n| *n > 0);
    let mut rows: Vec<_> = [
        ("Type", Some(kind.to_owned())),
        ("Status", Some(capitalize(&a.status.replace('_', " ")))),
        ("Email", some(&a.email)),
        ("Organization", some(&a.organization)),
        ("Plan", a.plan_name()),
        ("Key", key),
        ("Used", used),
        ("Folder", text("home")),
        ("Folder moves to", moving),
        (
            "Browser profile",
            a.browser_profile
                .as_ref()
                .filter(|bp| bp.enabled && !bp.profile_dir.is_empty())
                .map(|bp| bp.profile_dir.clone()),
        ),
        ("Terminal launcher", text("launcher")),
        ("Sessions", sessions.map(str::to_owned)),
        ("Skipped models", Some(a.excluded_models.join(", "))),
        ("Turns not counted", uncounted.map(|n| n.to_string())),
        ("Proxy", some(&a.proxy)),
    ]
    .into_iter()
    .filter_map(|(name, value)| Some((name, value.filter(|value| !value.is_empty())?)))
    .collect();
    rows.extend(proxy_facts(a));
    rows.extend(seen.filter(|seen| !seen.is_empty()).map(|seen| ("Seen by the provider", seen)));
    rows
}

/// Returns the folder that should be signed in to.
fn show_details(
    ui: &mut Ui,
    p: &Palette,
    a: &SubscriptionAccount,
    subs: &SubscriptionsStateView,
) -> Option<String> {
    let mut sign_in = None;
    if let Some(error) = &a.api_error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
    }
    if let Some(note) = usage_note(a) {
        notice(ui, p, Icon::TriangleAlert, Tone::Warning, &note);
    }
    facts(ui, p, &detail_facts(a, subs));
    let folders = a.details.get("scopeHomes").and_then(Value::as_array).filter(|folders| !folders.is_empty());
    if let Some(folders) = folders {
        part(ui, p, "Folders of other providers");
        for item in folders {
            let (folder, signed_in) = (string(&item["folder"]), item["signedIn"] == true);
            let status = if signed_in { "Signed in" } else { "Not signed in" };
            ui.push_id(folder, |ui| {
                setting_row(ui, p, folder, status, |ui| {
                    if !signed_in && secondary(ui, p, "Sign in") {
                        sign_in = Some(folder.to_owned());
                    }
                });
            });
        }
    }
    sign_in
}

fn backups(ui: &mut Ui, p: &Palette, result: &Value, choice: &mut String) {
    let list = result["backups"].as_array().map(Vec::as_slice).unwrap_or_default();
    if list.is_empty() {
        note(ui, p, "No backups yet. The plugin saves one before each change of the accounts.");
        return;
    }
    note(ui, p, "The accounts as they are now are saved before a backup is restored.");
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        visible_rows(ui, list.len(), ui_row(MENU_ROW_HEIGHT), |ui, i| {
            let b = &list[i];
            let name = string(&b["name"]);
            let time = b["at"].as_str().map(clock_time).filter(|time| !time.is_empty());
            let count = plural(b["accountCount"].as_u64().unwrap_or_default() as usize, "account");
            let row = MenuRow {
                icon: Some(Icon::Database),
                label: time.as_deref().unwrap_or(name),
                detail: &count,
                selected: *choice == name,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                *choice = name.into();
            }
        });
    });
    let Some(picked) = list.iter().find(|b| !choice.is_empty() && string(&b["name"]) == choice) else { return };
    part(ui, p, "What this backup holds");
    let rows = [("Accounts", "labels"), ("Accounts that return", "addedLabels"), ("Accounts that leave", "removedLabels")]
        .map(|(title, key)| (title, names(&picked[key])));
    facts(ui, p, &rows.into_iter().filter(|(_, names)| !names.is_empty()).collect::<Vec<_>>());
}

/// The icon, its tone and the words for what the routing did.
fn event_look(kind: &str) -> (Icon, Tone, &str) {
    match kind {
        "route" => (Icon::Route, Tone::Neutral, "New agent"),
        "switch" => (Icon::ArrowRightLeft, Tone::Info, "Switched"),
        "limit" => (Icon::Gauge, Tone::Warning, "Limit reached"),
        "reset" => (Icon::RotateCcw, Tone::Success, "Limit reset"),
        "fallback" => (Icon::Sparkles, Tone::Info, "Backup model"),
        other => (Icon::Activity, Tone::Neutral, other),
    }
}

fn activity(ui: &mut Ui, p: &Palette, result: &Value) {
    let events = result["events"].as_array().map(Vec::as_slice).unwrap_or_default();
    if events.is_empty() {
        note(ui, p, "Switches, limits and resets show up here.");
        return;
    }
    ui.spacing_mut().item_spacing.y = 0.0;
    let row_h = ui_row(48.0);
    visible_rows(ui, events.len(), row_h, |ui, i| {
        let event = &events[i];
        let size = Vec2::new(ui.available_width(), row_h);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
        if i > 0 {
            ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, p.border));
        }
        let (icon, tone, what) = event_look(string(&event["kind"]));
        let account = string(&event["accountLabel"]);
        let who = match event["fromLabel"].as_str().filter(|from| !from.is_empty() && *from != account) {
            Some(from) => format!("{from} → {account}"),
            None => account.to_owned(),
        };
        let title = if who.is_empty() { what.to_owned() } else { format!("{what} · {who}") };
        let reason = string(&event["reason"]);
        let time = clock_time(string(&event["at"]));
        let (top, bottom) = (rect.center().y - ui_row(9.0), rect.center().y + ui_row(9.0));
        let color = if tone == Tone::Neutral {
            p.foreground_muted
        } else {
            p.status_text(tone.color(p), p.surface1)
        };
        paint_icon(ui, icon, egui::pos2(rect.left() + 8.0, top), 16.0, color);
        let small = ui_font(Weight::Regular, 12.0);
        let at = egui::pos2(rect.right(), top);
        let time_rect =
            paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, &time, small.clone(), p.foreground_muted);
        let left = rect.left() + 26.0;
        let font = ui_font(Weight::Medium, 13.0);
        paint_truncated_text(
            ui.painter(),
            left,
            top,
            (time_rect.left() - 12.0 - left).max(0.0),
            &title,
            font,
            p.foreground,
        );
        paint_truncated_text(
            ui.painter(),
            left,
            bottom,
            (rect.right() - left).max(0.0),
            reason,
            small,
            p.foreground_muted,
        );
        let whole = if reason.is_empty() { title } else { format!("{title}\n{reason}") };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, format!("{whole}, {time}")));
        tooltip(resp, p, &whole, None);
    });
}

fn rates(ui: &mut Ui, p: &Palette, v: &mut Value) {
    for key in ["input", "cachedInput", "cacheWrite", "output"] {
        if v[key].is_number() {
            v[key] = json!(v[key].to_string());
        }
    }
    field_pair(ui, p, v, [("input", "Input"), ("output", "Output")]);
    field_pair(ui, p, v, [("cachedInput", "Cached input"), ("cacheWrite", "Cache writes")]);
}

fn prices(ui: &mut Ui, p: &Palette, v: &mut Value, model: &mut String) {
    part(ui, p, "Prices in USD per million tokens");
    named(ui, p, "Model or deployment", |ui| {
        ui.allocate_ui_with_layout(
            Vec2::new(ui.available_width(), ui_row(CONTROL_HEIGHT)),
            Layout::right_to_left(Align::Center),
            |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let name = model.trim().to_owned();
                let button = TextButton::new(ButtonKind::Secondary, "Add price").enabled(!name.is_empty());
                let mut add = button.show(ui, p).clicked();
                let field = text_field(
                    ui,
                    p,
                    "model_price",
                    model,
                    "Model name",
                    ui.available_width(),
                    FieldStyle::default(),
                );
                if field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    add = true;
                }
                if add && !name.is_empty() {
                    if v["prices"].get(&name).is_none() {
                        v["prices"][&name] = json!({});
                    }
                    model.clear();
                }
            },
        );
    });
    if let Some(prices) = v["prices"].as_object_mut() {
        let mut first = true;
        prices.retain(|name, price| {
            if !first {
                ui.add_space(6.0);
            }
            first = false;
            let mut keep = true;
            ui.push_id(name, |ui| {
                row(ui, p, name, |ui| {
                    let tip = format!("Remove prices for {name}");
                    keep = !IconButton::new(Icon::Trash, &tip).danger().small().show(ui, p).clicked();
                });
                rates(ui, p, price);
            });
            keep
        });
    }
}

fn plan(ui: &mut Ui, p: &Palette, v: &mut Value, api: bool) {
    let plan = &mut v["plan"];
    if plan.is_null() {
        let (text, button) = if api {
            ("A budget warns you when the estimated spending gets close to it.", "Add a budget")
        } else {
            ("The card and the planning list show when the subscription renews.", "Add a renewal date")
        };
        note(ui, p, text);
        if TextButton::new(ButtonKind::Secondary, button).icon(Icon::Plus).show(ui, p).clicked() {
            *plan = if api {
                json!({"kind":"budget","usd":0,"day":1,"time":"00:00","zone":"UTC","input":0,"output":0,"cachedInput":0,"cacheWrite":0})
            } else {
                json!({"kind":"renewal","date":"","estimated":false})
            };
        }
        return;
    }
    let button = if plan["kind"] == "budget" {
        if plan["usd"].is_number() {
            plan["usd"] = json!(plan["usd"].to_string());
        }
        field(ui, p, plan, "usd", "Monthly budget in USD");
        number(ui, p, &mut plan["day"], "Day of the month it starts again", 1, 31, |n| n.to_string());
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing.x = 12.0;
            ui.columns(2, |sides| {
                hinted_field(&mut sides[0], p, plan, "time", "Time of that day", "00:00");
                hinted_field(&mut sides[1], p, plan, "zone", "Time zone", "UTC");
            });
        });
        part(ui, p, "Prices in USD per million tokens");
        rates(ui, p, plan);
        "Remove budget"
    } else {
        hinted_field(ui, p, plan, "date", "Renewal date", "2027-01-31");
        checks(ui, p, plan, &[("estimated", "The date is an estimate")]);
        "Remove renewal date"
    };
    if TextButton::new(ButtonKind::Secondary, button).icon(Icon::Trash).show(ui, p).clicked() {
        *plan = Value::Null;
    }
}
