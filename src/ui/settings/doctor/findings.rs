//! What the Doctor page lists: the findings of `hexu doctor`, and those of the app itself. The app
//! knows its own hosts best, and an older or missing `hexu` does not look for them.

use super::Snapshot;
use crate::config::{SavedHost, relay_key_fingerprint};
use crate::crash::{CrashLog, Kind};
use crate::hexu_cli::{Finding, Severity, Trouble};
use crate::ui::settings::SettingsSection;
use std::collections::BTreeMap;
use std::path::Path;

/// How long a crash counts as recent, in seconds.
const RECENT: i64 = 7 * 86400;

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Action {
    InstallService,
    /// Gives a saved host the key of this one.
    RepairRelay(SavedHost),
    Open(SettingsSection, &'static str),
}

impl Action {
    pub(super) const fn label(&self) -> &'static str {
        match self {
            Self::InstallService => "Install service",
            Self::RepairRelay(_) => "Repair relay host",
            Self::Open(_, label) => *label,
        }
    }

    const CONNECTION: Self = Self::Open(SettingsSection::Connection, "Open Connection settings");
    const BUG_REPORTS: Self = Self::Open(SettingsSection::BugReports, "Open Bug reports");

    fn named(name: &str) -> Option<Self> {
        Some(match name {
            "install_service" => Self::InstallService,
            "open_connection" => Self::CONNECTION,
            "open_bug_reports" => Self::BUG_REPORTS,
            "open_plugins" => Self::Open(SettingsSection::Plugins, "Open Plugins"),
            // The Local daemon page lists the changes and asks before it makes them.
            "migrate" => Self::Open(SettingsSection::LocalDaemon, "Open Local daemon"),
            _ => return None,
        })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub severity: Severity,
    pub message: String,
    pub fix: Option<String>,
    pub action: Option<Action>,
}

fn has_key(host: &SavedHost) -> bool {
    [Some(&host.ws_url), host.relay_url.as_ref()]
        .into_iter()
        .flatten()
        .any(|url| relay_key_fingerprint(url).is_some())
}

/// Whether `host` is behind a relay but has no key for it, so that it cannot connect.
pub(super) fn lacks_key(host: &SavedHost) -> bool {
    let is_route = host.ws_url.starts_with("ws") && host.ws_url.contains("serverId=");
    (host.is_relay || is_route) && !has_key(host)
}

/// Allocation-free check matching `list(snapshot, hosts).iter().any(|item| item.severity != Severity::Info)`.
pub(super) fn has_warning(snapshot: &Snapshot, hosts: &[SavedHost]) -> bool {
    if hosts.iter().any(lacks_key) {
        return true;
    }
    let mut knows_crashes = false;
    let report_warns = match &snapshot.report {
        Ok(report) if report.findings.is_empty() => {
            report.issues.iter().any(|issue| !is_about_skills(issue))
        }
        Ok(report) => report.findings.iter().any(|finding| {
            knows_crashes |= finding.id == "crash.recent";
            !is_skipped_cli_finding(finding) && finding.severity != Severity::Info
        }),
        Err(Trouble::Missing | Trouble::Failed(_)) => true,
    };
    if report_warns {
        return true;
    }
    if !knows_crashes && !snapshot.crashes.is_empty() {
        return true;
    }
    false
}

/// The findings of both, without those that the page shows in another way.
pub(super) fn list(snapshot: &Snapshot, hosts: &[SavedHost]) -> Vec<Item> {
    let mut items: Vec<Item> = hosts.iter().filter(|host| lacks_key(host)).map(|host| keyless(host, &snapshot.known_hosts)).collect();
    let mut knows_crashes = false;
    match &snapshot.report {
        Ok(report) if report.findings.is_empty() => {
            items.extend(report.issues.iter().filter(|issue| !is_about_skills(issue)).map(|issue| older(issue)));
        }
        Ok(report) => {
            for finding in &report.findings {
                knows_crashes |= finding.id == "crash.recent";
                items.extend(of_cli(finding));
            }
        }
        Err(Trouble::Missing) => items.push(Item {
            severity: Severity::Error,
            message: "The hexu command is not installed or does not start, so the app cannot check or update the daemon.".into(),
            fix: None,
            action: Some(Action::Open(SettingsSection::Updates, "Open Updates")),
        }),
        Err(Trouble::Failed(error)) => items.push(Item {
            severity: Severity::Error,
            message: format!("hexu doctor failed: {error}"),
            fix: None,
            action: None,
        }),
    }
    if !knows_crashes {
        items.extend(snapshot.crashes.iter().map(|(component, count)| Item {
            severity: Severity::Warning,
            message: format!(
                "{component} crashed {} in the last 7 days.",
                if *count == 1 { "once".to_owned() } else { format!("{count} times") }
            ),
            fix: None,
            action: Some(Action::BUG_REPORTS),
        }));
    }
    items
}

fn keyless(host: &SavedHost, known: &[SavedHost]) -> Item {
    let source = known.iter().find(|other| {
        has_key(other) && (other.id == host.id || host.server_id.is_some() && other.server_id == host.server_id)
    });
    let problem = format!("The relay host \"{}\" has no encryption key, so it cannot connect.", host.label);
    Item {
        severity: Severity::Error,
        message: match source {
            Some(_) => format!("{problem} A pairing link for it is on this computer."),
            None => format!("{problem} Pair the host again, or paste its pairing link."),
        },
        fix: None,
        action: Some(source.map_or(Action::CONNECTION, |source| Action::RepairRelay(source.clone()))),
    }
}

/// The page compares the skills itself, which stays right after an update of them.
fn is_about_skills(issue: &str) -> bool {
    issue.starts_with("Outdated local skill: ")
}

fn is_skipped_cli_finding(finding: &Finding) -> bool {
    // `path.missing` is about the PATH of the app, which a desktop starts without that of a shell.
    matches!(finding.id.as_str(), "relay.missing_key" | "skills.outdated" | "path.missing")
}

fn of_cli(finding: &Finding) -> Option<Item> {
    if is_skipped_cli_finding(finding) {
        return None;
    }
    Some(Item {
        severity: finding.severity,
        message: finding.message.clone(),
        fix: finding.fix.clone(),
        action: finding.action.as_deref().and_then(Action::named),
    })
}

/// An issue from a `hexu` that gives no severity.
fn older(issue: &str) -> Item {
    let missing = issue == "Paseo is not installed";
    Item {
        severity: if missing { Severity::Error } else { Severity::Warning },
        message: if missing { "hexu-server is not installed.".into() } else { issue.to_owned() },
        fix: missing.then(|| "hexu install".into()),
        action: None,
    }
}

/// Counts the recent crashes by component: those in `state` of the app, and those that other programs
/// leave in the folder above it. Only reads files, unlike [`crate::crash::load`].
pub(super) fn crashes(state: &Path, now: i64) -> Vec<(&'static str, usize)> {
    let dir = state.join(crate::crash::FOLDER);
    let mut counts = BTreeMap::new();
    let shared = state.parent().map(|home| home.join(crate::crash::FOLDER));
    let dirs = [Some(dir.clone()), Some(dir.join("hexu")), shared];
    let files = dirs.into_iter().flatten().filter_map(|dir| std::fs::read_dir(dir).ok());
    for file in files.flatten().flatten() {
        let path = file.path();
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Some(text) = std::fs::read(path).ok() else {
            continue;
        };
        let Ok(log) = serde_json::from_slice::<CrashLog>(&text) else {
            continue;
        };
        #[derive(Default, serde::Deserialize)]
        struct Named {
            #[serde(default)]
            component: String,
        }
        let named = serde_json::from_slice::<Named>(&text).unwrap_or_default();
        let count = log.times.iter().filter(|time| now - **time < RECENT).count();
        if count == 0 || log.is_test() {
            continue;
        }
        let component = match log.kind {
            _ if matches!(named.component.as_str(), "hexu-server" | "hexu-paseo" | "hexud") => "hexu-server",
            _ if named.component == "hexu-cli" => "The hexu command",
            Kind::Daemon => "hexu-server",
            Kind::Cli => "The hexu command",
            // hexu 1.1.12 and older write their panics like those of the app.
            _ if log.message.starts_with("hexu CLI:") => "The hexu command",
            _ => "hexu-ui",
        };
        *counts.entry(component).or_insert(0) += count;
    }
    counts.into_iter().collect()
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::config::AppConfig;
    use crate::hexu_cli::Report;
    use crate::theme::{Palette, ThemeKind};
    use crate::ui::settings::{SettingsAction, doctor};
    use egui::{Event, Pos2};
    use std::sync::{Arc, OnceLock};

    pub(in crate::ui::settings::doctor) fn snapshot(report: Result<Report, Trouble>) -> Snapshot {
        Snapshot {
            id: super::next_snapshot_id(),
            report,
            json: "{}".into(),
            checked: "Now".into(),
            known_hosts: Vec::new(),
            crashes: Vec::new(),
        }
    }

    pub(in crate::ui::settings::doctor) fn put(ctx: &egui::Context, snapshot: Snapshot) {
        let check: doctor::Check = Arc::new(OnceLock::from(snapshot));
        ctx.data_mut(|data| data.insert_temp(doctor::check_id(), check));
    }

    const BARE: &str = "wss://relay.example:443/ws?serverId=srv_b&role=client&v=2";
    const KEYED: &str = "relay://relay.example:443/srv_b?key=BwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwcHBwc%3D&ssl=true";

    fn host(url: &str, is_relay: bool) -> SavedHost {
        SavedHost {
            id: "srv_b".into(),
            label: "Studio".into(),
            ws_url: url.into(),
            server_id: Some("srv_b".into()),
            is_relay,
            status: "saved".into(),
            ..SavedHost::default()
        }
    }

    fn finding(id: &str, severity: &str, action: &str) -> serde_json::Value {
        serde_json::json!({"id": id, "severity": severity, "message": format!("about {id}"), "fix": null, "action": action})
    }

    fn report(findings: serde_json::Value) -> Report {
        Report { findings: serde_json::from_value(findings).unwrap(), ..Report::default() }
    }

    #[test]
    fn relay_hosts_without_a_key_are_found_even_without_the_cli() {
        for (url, is_relay, bad) in [
            (BARE, true, true),
            (BARE, false, true),
            (KEYED, true, false),
            ("ws://10.0.0.2:6767/ws", false, false),
        ] {
            assert_eq!(lacks_key(&host(url, is_relay)), bad, "{url}");
        }
        let paired = SavedHost { relay_url: Some(KEYED.into()), ..host(BARE, true) };
        assert!(!lacks_key(&paired));

        let mut found = snapshot(Err(Trouble::Missing));
        let items = list(&found, &[host(BARE, true)]);
        assert_eq!(items.len(), 2, "{items:?}");
        assert_eq!(items[0].action, Some(Action::CONNECTION));
        assert!(items[0].message.contains("\"Studio\"") && items[0].severity == Severity::Error);
        assert!(items[1].message.contains("hexu command is not installed"));

        found.known_hosts = vec![host(KEYED, true)];
        let items = list(&found, &[host(BARE, true)]);
        assert_eq!(items[0].action, Some(Action::RepairRelay(host(KEYED, true))));
        assert!(!items[0].message.contains("BwcH"), "no key in the text");
    }

    #[test]
    fn findings_of_the_cli_keep_their_severity_and_get_buttons() {
        let report = report(serde_json::json!([
            finding("service.failed", "error", ""),
            finding("service.missing", "warning", "install_service"),
            finding("plugin.missing_helper", "error", "open_plugins"),
            finding("service.legacy_program", "warning", "migrate"),
            finding("links.legacy_hexud", "info", ""),
            finding("relay.missing_key", "error", "open_connection"),
            finding("skills.outdated", "warning", "open_skills"),
            finding("path.missing", "warning", ""),
            finding("crash.recent", "later", "open_bug_reports"),
        ]));
        let mut found = snapshot(Ok(report));
        found.crashes = vec![("hexu-ui", 1)];
        let items = list(&found, &[]);
        let short: Vec<_> = items.iter().map(|i| (i.severity, i.action.as_ref().map_or("", Action::label))).collect();
        assert_eq!(
            short,
            [
                (Severity::Error, ""),
                (Severity::Warning, "Install service"),
                (Severity::Error, "Open Plugins"),
                (Severity::Warning, "Open Local daemon"),
                (Severity::Info, ""),
                (Severity::Warning, "Open Bug reports"),
            ]
        );
    }

    #[test]
    fn an_older_cli_still_gives_issues() {
        let mut found = snapshot(Ok(Report {
            issues: vec!["Paseo is not installed".into(), "Outdated local skill: x".into(), "port in use".into()],
            ..Report::default()
        }));
        found.crashes = vec![("hexu-server", 3)];
        let items = list(&found, &[]);
        let text: Vec<_> = items.iter().map(|item| item.message.as_str()).collect();
        assert_eq!(text, ["hexu-server is not installed.", "port in use", "hexu-server crashed 3 times in the last 7 days."]);
        assert_eq!(items[0].severity, Severity::Error);
        assert_eq!(items[2].action, Some(Action::BUG_REPORTS));
    }

    #[test]
    fn recent_crashes_are_counted_by_component() {
        let home = std::env::temp_dir().join(format!("hexu-ui-doctor-crashes-{}", std::process::id()));
        let state = home.join("ui");
        let now = 100 * 86400;
        let write = |name: &str, kind: Kind, message: &str, times: &[i64]| {
            let path = state.join("crashes").join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            let log = CrashLog { kind, message: message.into(), times: times.to_vec(), ..CrashLog::default() };
            std::fs::write(path, serde_json::to_vec(&log).unwrap()).unwrap();
        };
        write("hexu-ui-1.json", Kind::Panic, "index", &[now - RECENT, now - 1, now]);
        write("hexu-ui-2.json", Kind::Panic, "hexu CLI: index", &[now]);
        write("paseo-3.json", Kind::Daemon, "", &[now]);
        write("paseo-4.json", Kind::Daemon, "", &[now - RECENT]);
        write("hexu/5.json", Kind::Cli, "", &[now]);
        std::fs::write(state.join("crashes/native-1-2.log"), "{}").unwrap();
        std::fs::write(state.join("crashes/hexu-ui-6.json"), "no json").unwrap();
        let shared = serde_json::json!({"component": "hexu-server", "kind": "panic", "times": [now]});
        std::fs::create_dir_all(home.join("crashes")).unwrap();
        std::fs::write(home.join("crashes/one.json"), shared.to_string()).unwrap();
        assert_eq!(crashes(&state, now), [("The hexu command", 2), ("hexu-server", 2), ("hexu-ui", 2)]);
        std::fs::remove_dir_all(&home).unwrap();
        assert!(crashes(&state, now).is_empty());
    }

    struct Page {
        ctx: egui::Context,
        config: AppConfig,
        section: SettingsSection,
        changed: bool,
    }

    impl Page {
        fn new(snapshot: Snapshot, hosts: Vec<SavedHost>) -> Self {
            let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
            put(&ctx, snapshot);
            Self {
                ctx,
                config: AppConfig { hosts, ..AppConfig::default() },
                section: SettingsSection::Doctor,
                changed: false,
            }
        }

        /// Draws the page. Returns its texts and where they are.
        fn draw(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
            let p = Palette::for_theme(ThemeKind::PaseoDark);
            let mut action = SettingsAction::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 2000.0))),
                events,
                ..Default::default()
            };
            let out = self.ctx.clone().run_ui(input, |ui| {
                doctor::show(ui, &mut self.config, &p, &mut self.section, &mut action);
            });
            self.changed |= action.config_changed;
            let texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                _ => None,
            });
            let texts = texts.collect();
            out.drop_without_applying_deltas();
            texts
        }

        fn click(&mut self, label: &str) {
            let texts = self.draw(Vec::new());
            let pos = texts.iter().find(|(text, _)| text == label).unwrap_or_else(|| panic!("{label}: {texts:?}")).1;
            for pressed in [true, false] {
                let button = Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                };
                self.draw(vec![Event::PointerMoved(pos), button]);
            }
        }
    }

    #[test]
    fn the_page_groups_by_severity_and_repairs_a_relay_host() {
        let mut found = snapshot(Ok(report(serde_json::json!([
            finding("links.legacy_hexud", "info", ""),
            finding("service.missing", "warning", "install_service"),
        ]))));
        found.known_hosts = vec![host(KEYED, true)];
        let mut page = Page::new(found, vec![host(BARE, true)]);
        let texts: Vec<_> = page.draw(Vec::new()).into_iter().map(|(text, _)| text).collect();
        let at = |label: &str| texts.iter().position(|text| text == label).unwrap_or_else(|| panic!("{label}: {texts:?}"));
        assert!(at("2 issues found") < at("Errors"), "notes are no issues");
        assert!(at("Errors") < at("Repair relay host") && at("Repair relay host") < at("Warnings"));
        assert!(at("Warnings") < at("Install service") && at("Install service") < at("Info"));

        page.click("Repair relay host");
        assert!(page.changed && !lacks_key(&page.config.hosts[0]), "{:?}", page.config.hosts);
        assert!(page.section == SettingsSection::Doctor);
        assert!(page.draw(Vec::new()).iter().any(|(text, _)| text == "1 issue found"));
    }

    #[test]
    fn a_key_other_than_the_pinned_one_leads_to_connection_settings() {
        let mut found = snapshot(Ok(Report::default()));
        found.known_hosts = vec![host(KEYED, true)];
        let pinned = SavedHost { key_fingerprint: Some("0000000000000000".into()), ..host(BARE, true) };
        let mut page = Page::new(found, vec![pinned]);
        page.click("Repair relay host");
        assert!(page.section == SettingsSection::Connection && lacks_key(&page.config.hosts[0]));
    }

    #[test]
    fn has_warning_matches_list_severity_across_cases() {
        let info_only = snapshot(Ok(report(serde_json::json!([
            finding("links.legacy_hexud", "info", ""),
            finding("path.missing", "warning", ""),
            finding("skills.outdated", "warning", "open_skills"),
        ]))));
        let warn = snapshot(Ok(report(serde_json::json!([
            finding("links.legacy_hexud", "info", ""),
            finding("service.missing", "warning", "install_service"),
        ]))));
        let mut crash_only = snapshot(Ok(Report::default()));
        crash_only.crashes = vec![("hexu-ui", 1)];
        let mut crash_covered_by_info = snapshot(Ok(report(serde_json::json!([
            finding("crash.recent", "info", ""),
        ]))));
        crash_covered_by_info.crashes = vec![("hexu-ui", 1)];
        let legacy_skills_only = snapshot(Ok(Report {
            issues: vec!["Outdated local skill: x".into()],
            ..Report::default()
        }));
        let cases: Vec<(Snapshot, Vec<SavedHost>)> = vec![
            (snapshot(Ok(Report::default())), vec![]),
            (info_only, vec![]),
            (warn, vec![]),
            (crash_only, vec![]),
            (crash_covered_by_info, vec![]),
            (legacy_skills_only, vec![]),
            (snapshot(Err(Trouble::Missing)), vec![]),
            (snapshot(Err(Trouble::Failed("boom".into()))), vec![]),
            (snapshot(Ok(Report::default())), vec![host(BARE, true)]),
        ];
        for (snap, hosts) in &cases {
            let expected = list(snap, hosts).iter().any(|item| item.severity != Severity::Info);
            assert_eq!(has_warning(snap, hosts), expected);
        }
    }

    #[test]
    fn a_service_that_cannot_be_installed_says_why() {
        let found = snapshot(Ok(report(serde_json::json!([finding("service.missing", "warning", "install_service")]))));
        let mut page = Page::new(found, Vec::new());
        // Tests never run the real command, which then counts as missing.
        page.click("Install service");
        let job = page.ctx.data(|data| data.get_temp::<doctor::Install>(doctor::install_id())).unwrap();
        assert!(job.wait().is_err());
        assert!(page.draw(Vec::new()).iter().any(|(text, _)| text.contains("hexu CLI is not installed")));
    }

    #[test]
    fn findings_cache_hits_across_frames_invalidates_on_host_change_and_culls_offscreen() {
        let many: Vec<serde_json::Value> = (0..180)
            .map(|i| {
                serde_json::json!({
                    "id": format!("check.{i}"),
                    "severity": "warning",
                    "message": format!("Doctor finding number {i:03}"),
                    "fix": null,
                    "action": null,
                })
            })
            .collect();
        let mut page = Page::new(snapshot(Ok(report(serde_json::Value::Array(many)))), Vec::new());
        let p = Palette::for_theme(ThemeKind::PaseoDark);
        let draw_viewport = |page: &mut Page, height: f32| -> Vec<String> {
            let mut action = SettingsAction::default();
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, height))),
                ..Default::default()
            };
            let out = page.ctx.clone().run_ui(input, |ui| {
                ui.set_clip_rect(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, height)));
                doctor::show(ui, &mut page.config, &p, &mut page.section, &mut action);
            });
            let texts = out
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                })
                .collect();
            out.drop_without_applying_deltas();
            texts
        };

        let painted = draw_viewport(&mut page, 400.0);
        let shown_findings = painted.iter().filter(|t| t.starts_with("Doctor finding number")).count();
        assert!(
            shown_findings > 0 && shown_findings < 25,
            "expected only visible findings to paint out of 180, got {shown_findings}"
        );
        let first_ptr = page
            .ctx
            .data(|d| d.get_temp::<doctor::FindingsCache>(doctor::findings_cache_id()))
            .map(|c| Arc::as_ptr(&c.items))
            .expect("findings cache populated");

        // Second frame with same snapshot and hosts hits the cache (same Arc allocation).
        let _ = draw_viewport(&mut page, 400.0);
        let second_ptr = page
            .ctx
            .data(|d| d.get_temp::<doctor::FindingsCache>(doctor::findings_cache_id()))
            .map(|c| Arc::as_ptr(&c.items))
            .expect("findings cache retained");
        assert_eq!(first_ptr, second_ptr, "steady Doctor frame must reuse cached findings Arc");

        // Mutating hosts invalidates the cache immediately.
        page.config.hosts.push(host(BARE, true));
        let updated = draw_viewport(&mut page, 400.0);
        assert!(updated.iter().any(|t| t.contains("\"Studio\"")));
        let third_len = page
            .ctx
            .data(|d| d.get_temp::<doctor::FindingsCache>(doctor::findings_cache_id()))
            .map(|c| c.items.len())
            .expect("findings cache refreshed");
        assert_eq!(third_len, 181);
    }
}
