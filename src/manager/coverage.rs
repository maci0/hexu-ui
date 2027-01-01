//! Checks that the Manager reaches every control of the app, or that `surfaces.json` says why it must not.
//!
//! `reachable` names the Manager action for each control. `USER_ONLY_SURFACES` has the reason for each control
//! that stays with the user. `PAGE_CONTROLS` has the enums of a single page that are not listed one by one: what
//! they ask of the daemon is in `UiCommand` and `Ask`, which are. `WIDGET_CONTROLS` maps widgets whose
//! actions are supplied outside the UI source or handled directly by a widget function.

use super::{parse_active_view, parse_explorer_tab};
use crate::state::{ActiveView, ExplorerTab};
use crate::ui::settings;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

const AGENT_TOOLS: &str = include_str!("../../bundled-plugins/manager/server/agent-tools.ts");
const SURFACE_TOOLS: &str = include_str!("../../bundled-plugins/manager/server/surface.ts");
const SURFACE: &str = include_str!("../../bundled-plugins/manager/shared/surface.ts");
const CONTRACTS: &str = include_str!("../../bundled-plugins/manager/shared/contracts.ts");
const SETTINGS_GUIDE: &str = include_str!("../../bundled-plugins/manager/server/settings-guide.ts");
const MANIFEST: &str = "src/manager/surfaces.json";

fn manifest() -> Value {
    serde_json::from_str(include_str!("surfaces.json")).expect("surfaces.json is JSON")
}

fn source_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn word(text: &str) -> &str {
    &text[..text.find(|c| !is_word(c)).unwrap_or(text.len())]
}

/// The quoted names up to the end of the list that `text` is in.
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.split(']').next().unwrap_or_default().split('"').skip(1).step_by(2)
}

/// The names in the first `field: z.enum([` of `text`, which may be on several lines.
fn enum_field<'a>(text: &'a str, field: &str) -> Option<impl Iterator<Item = &'a str>> {
    let (_, rest) = text.split_once(&format!("{field}: z"))?;
    let list = rest.trim_start().strip_prefix(".enum([")?;
    Some(quoted(list))
}

/// Every Manager tool, and `tool.action` for each action it takes.
fn routes() -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for tool in AGENT_TOOLS.split("name: \"manager_").skip(1) {
        let name = format!("manager_{}", word(tool));
        let mut actions: Vec<&str> = Vec::new();
        if tool.contains("input: scheduleInput") {
            let (_, input) = SURFACE.split_once("const scheduleInput = ").expect("schedule input");
            actions.extend(enum_field(input, "action").expect("schedule actions"));
        } else if let Some(list) = enum_field(tool, "action") {
            actions.extend(list);
        } else {
            for field in [" action: ", " kind: "] {
                let kind = tool.split_once(field).map(|(_, rest)| word(rest)).unwrap_or_default();
                if let Some((_, list)) = CONTRACTS.split_once(&format!("const {kind} = z.enum([")) {
                    actions.extend(quoted(list));
                    break;
                }
            }
        }
        found.extend(actions.iter().map(|action| format!("{name}.{action}")));
        found.insert(name);
    }
    for tool in SURFACE_TOOLS.split("\"manager_").skip(1) {
        let name = format!("manager_{}", word(tool));
        let (before, _) = tool.split_once(".input,").expect("surface tool input");
        let input = before.rsplit(|c| !is_word(c)).next().unwrap_or_default();
        let (_, schema) = SURFACE.split_once(&format!("const {input} = defineRpc(")).expect("surface schema");
        let actions = enum_field(schema, "action").expect("surface actions");
        found.extend(actions.map(|action| format!("{name}.{action}")));
        found.insert(name);
    }
    found
}

/// The variants or fields of `type_name`, without attributes and comments.
fn members(source: &str, type_name: &str) -> Option<Vec<String>> {
    let body = ["enum", "struct"].into_iter().find_map(|kind| {
        source.match_indices(&format!("{kind} {type_name}")).find_map(|(at, head)| {
            let rest = &source[at + head.len()..];
            (!rest.starts_with(is_word)).then(|| rest.split_once('{').map(|(_, body)| body)).flatten()
        })
    })?;
    let body: String = body.lines().map(|line| line.split("//").next().unwrap_or_default()).collect::<Vec<_>>().join("\n");
    let (mut depth, mut item, mut items) = (0_usize, String::new(), Vec::new());
    for c in body.chars() {
        match c {
            '}' if depth == 0 => break,
            ',' if depth == 0 => items.push(std::mem::take(&mut item)),
            _ => {
                match c {
                    '(' | '[' | '{' | '<' => depth += 1,
                    ')' | ']' | '}' | '>' => depth -= 1,
                    _ => {}
                }
                item.push(c);
            }
        }
    }
    items.push(item);
    Some(items.iter().filter_map(|item| {
        let mut item = item.trim();
        while let Some(attribute) = item.strip_prefix('#') {
            let mut depth = 0;
            let end = attribute.find(|c| {
                depth += i32::from(c == '[') - i32::from(c == ']');
                depth == 0
            })?;
            item = attribute[end + 1..].trim_start();
        }
        if let Some(rest) = item.strip_prefix("pub") && !rest.starts_with(is_word) {
            item = rest.trim_start();
            if item.starts_with('(') {
                item = item.split_once(')')?.1.trim_start();
            }
        }
        Some(word(item)).filter(|name| !name.is_empty()).map(str::to_owned)
    }).collect())
}

/// What is wrong with the entries of `surface`, which has the controls `controls`.
fn problems(manifest: &Value, routes: &BTreeSet<String>, surface: &str, controls: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut listed: BTreeMap<&str, usize> = BTreeMap::new();
    for (route, names) in manifest["reachable"][surface].as_object().into_iter().flatten() {
        if !routes.contains(route) {
            found.push(format!("{surface}: the Manager has no action {route}"));
        }
        for name in names.as_str().unwrap_or_default().split_whitespace() {
            *listed.entry(name).or_default() += 1;
        }
    }
    for (name, reason) in manifest["USER_ONLY_SURFACES"][surface].as_object().into_iter().flatten() {
        *listed.entry(name).or_default() += 1;
        if reason.as_str().is_none_or(|reason| reason.trim().is_empty()) {
            found.push(format!("{surface}::{name}: USER_ONLY_SURFACES has no reason"));
        }
    }
    for control in controls {
        if !listed.contains_key(control.as_str()) {
            found.push(format!(
                "+ {surface}::{control} is out of reach of the Manager. Name its action in \"reachable\", or the reason \
                 to keep it with the user in \"USER_ONLY_SURFACES\""
            ));
        }
    }
    for (name, count) in listed {
        if !controls.iter().any(|control| control == name) {
            found.push(format!("- {surface}::{name} no longer exists"));
        } else if count > 1 {
            found.push(format!("{surface}::{name} is listed {count} times"));
        }
    }
    found
}

fn assert_none(problems: Vec<String>) {
    assert!(problems.is_empty(), "Update {MANIFEST} or bundled-plugins/manager:\n{}", problems.join("\n"));
}

/// The names that the Manager can pass as `field` of its views action, without those that open nothing.
fn view_names(field: &str) -> Vec<&'static str> {
    let (_, schema) = SURFACE.split_once("const viewsAction = defineRpc(").expect("views schema");
    enum_field(schema, field).expect("view names").collect()
}

#[test]
fn every_control_is_reachable_or_user_only() {
    let (manifest, routes) = (manifest(), routes());
    let surfaces: BTreeSet<&String> = ["reachable", "USER_ONLY_SURFACES"]
        .iter()
        .flat_map(|part| manifest[part].as_object().expect("surfaces").keys())
        .collect();
    for required in ["ask::Ask", "client/commands::UiCommand", "ui/command_center::Command", "ui/settings::SettingsAction"] {
        assert!(surfaces.iter().any(|surface| *surface == required), "{required} must be checked");
    }
    let mut found = Vec::new();
    for surface in surfaces {
        let (file, type_name) = surface.split_once("::").expect("file::Type");
        // These two are checked by opening them, below.
        if matches!(type_name, "ActiveView" | "SettingsSection") {
            continue;
        }
        let source = std::fs::read_to_string(source_root().join(format!("{file}.rs"))).unwrap_or_default();
        match members(&source, type_name) {
            Some(controls) => found.extend(problems(&manifest, &routes, surface, &controls)),
            None => found.push(format!("- {surface} no longer exists")),
        }
    }
    assert_none(found);
}

#[test]
fn every_view_and_explorer_tab_opens_from_the_manager() {
    let manifest = manifest();
    let routes = routes();
    let names = view_names("view");
    let opened: Vec<ActiveView> = names.iter().filter_map(|name| parse_active_view(name)).collect();
    assert_eq!(opened.len(), names.len(), "a view name of the Manager opens nothing");
    let others: Vec<String> = ActiveView::ALL.into_iter().filter(|view| !opened.contains(view)).map(|view| format!("{view:?}")).collect();
    let mut found = problems(&manifest, &routes, "state::ActiveView", &others);

    let names = view_names("tab");
    let opened: Vec<String> = names.iter().filter_map(|name| parse_explorer_tab(name)).map(|tab| format!("{tab:?}")).collect();
    assert_eq!(opened.len(), names.len(), "an Explorer tab name of the Manager opens nothing");
    assert!(opened.contains(&format!("{:?}", ExplorerTab::Files)));
    let source = std::fs::read_to_string(source_root().join("state/explorer.rs")).expect("state/explorer.rs");
    let tabs = members(&source, "ExplorerTab").expect("ExplorerTab");
    let others: Vec<String> = tabs.into_iter().filter(|tab| !opened.contains(tab)).collect();
    found.extend(problems(&manifest, &routes, "state/explorer::ExplorerTab", &others));
    assert_none(found);
}

#[test]
fn every_settings_page_is_in_the_settings_guide() {
    let values = |field: &str| {
        let field = format!("{field}: \"");
        SETTINGS_GUIDE.split(&field).skip(1).filter_map(|rest| rest.split('"').next()).collect::<Vec<_>>()
    };
    let sections = values("settingsSection");
    let guided: Vec<&str> = sections.iter().filter_map(|name| settings::named_page(name)).collect();
    assert_eq!(guided.len(), sections.len(), "a settingsSection of settings-guide.ts opens nothing: {sections:?}");
    let others: Vec<String> = settings::page_labels().filter(|page| !guided.contains(page)).map(str::to_owned).collect();
    assert_none(problems(&manifest(), &routes(), "ui/settings::SettingsSection", &others));
    for target in values("pingTarget").into_iter().filter(|target| target.starts_with("settings.")) {
        assert!(settings::has_target(target), "{target} of settings-guide.ts points at nothing");
    }
}

/// A new menu or page has an enum of its own, which needs an entry too.
#[test]
fn every_enum_of_controls_has_an_entry() {
    const KINDS: [&str; 7] = ["Action", "Command", "Screen", "Tab", "Page", "View", "Menu"];
    fn visit(folder: &Path, found: &mut BTreeSet<String>) {
        for entry in std::fs::read_dir(folder).expect("source folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                if !path.ends_with("tests") {
                    visit(&path, found);
                }
                continue;
            }
            if path.extension().is_none_or(|extension| extension != "rs") || path.ends_with("tests.rs") {
                continue;
            }
            let file = path.strip_prefix(source_root()).expect("source path").with_extension("");
            let file = file.to_string_lossy().replace('\\', "/");
            for line in std::fs::read_to_string(&path).expect("source file").lines() {
                let line = line.trim_start();
                let line = if line.starts_with("pub") { line.split_once(' ').map_or("", |(_, rest)| rest) } else { line };
                // `pub(in crate::ui) enum` has a space of its own.
                let line = line.split_once(") enum ").map_or_else(|| line.strip_prefix("enum "), |(_, rest)| Some(rest));
                let name = line.map(word).unwrap_or_default();
                if KINDS.iter().any(|kind| name.ends_with(kind)) {
                    found.insert(format!("{file}::{name}"));
                }
            }
        }
    }
    let mut found = BTreeSet::new();
    visit(&source_root().join("ui"), &mut found);
    assert!(found.contains("ui/tabs::Action"));

    let (manifest, routes) = (manifest(), routes());
    let pages = manifest["PAGE_CONTROLS"].as_object().expect("PAGE_CONTROLS");
    let mut wrong = Vec::new();
    for name in &found {
        let listed = ["reachable", "USER_ONLY_SURFACES"].iter().any(|part| manifest[part].get(name).is_some());
        if !listed && !pages.contains_key(name) {
            wrong.push(format!("+ {name} is a new set of controls. List them, or say in \"PAGE_CONTROLS\" how the Manager does the same"));
        }
    }
    for (name, reason) in pages {
        if !found.contains(name) {
            wrong.push(format!("- {name} no longer exists"));
        }
        let reason = reason.as_str().unwrap_or_default();
        if reason.trim().is_empty() {
            wrong.push(format!("{name}: PAGE_CONTROLS has no reason"));
        }
        for tool in reason.split(|c| !is_word(c)).filter(|word| word.starts_with("manager_")) {
            if !routes.contains(tool) {
                wrong.push(format!("{name}: the Manager has no tool {tool}"));
            }
        }
    }
    assert_none(wrong);
}

/// Terminal widgets use controls supplied by Core and have no UI action enum.
#[test]
fn terminal_widgets_have_current_manager_coverage() {
    let expected = [
        ("ui/terminal/key_bar::show", Some("manager_terminal_action.send")),
        ("ui/terminal/key_bar::floating_copy", None),
    ];
    let manifest = manifest();
    let widgets = manifest["WIDGET_CONTROLS"].as_object().expect("WIDGET_CONTROLS");
    let routes = routes();
    let mut wrong = Vec::new();
    for (widget, expected_route) in expected {
        let (file, function) = widget.split_once("::").expect("file::function");
        let source = std::fs::read_to_string(source_root().join(format!("{file}.rs"))).unwrap_or_default();
        if !source.contains(&format!("fn {function}(")) {
            wrong.push(format!("- {widget} no longer exists"));
        }
        let entry = &manifest["WIDGET_CONTROLS"][widget];
        let route = entry["manager_action"].as_str();
        if route != expected_route || route.is_some_and(|route| !routes.contains(route)) {
            wrong.push(format!("{widget}: invalid Manager action {route:?}, expected {expected_route:?}"));
        }
        if entry["user_only"].as_str().is_none_or(|reason| reason.trim().is_empty()) {
            wrong.push(format!("{widget}: WIDGET_CONTROLS has no user-only reason"));
        }
    }
    for widget in widgets.keys() {
        if !expected.iter().any(|&(name, _)| name == widget) {
            wrong.push(format!("- {widget} is not a registered widget"));
        }
    }
    assert_none(wrong);
}

/// The window refuses an action that only the plugin knows.
#[test]
fn every_window_action_of_the_plugin_has_a_handler() {
    let code = |source: &str| source.split("#[cfg(test)]\nmod tests").next().unwrap_or_default().to_owned();
    let mut handlers = code(include_str!("surface.rs")) + &code(include_str!("surface/builtin.rs"));
    for source in [include_str!("plugin_actions.rs"), include_str!("organization.rs"), include_str!("microvm.rs"), include_str!("resources.rs")] {
        handlers += &code(source);
    }
    let missing: Vec<String> = routes()
        .into_iter()
        .filter(|route| {
            ["builtin_action.", "views_action.", "layout_action.", "browser_action.", "subscriptions_action.", "plugin_actions.",
                "microvm_action.", "resource_action."].iter().any(|tool| route["manager_".len()..].starts_with(tool))
        })
        .filter(|route| route.split_once('.').is_some_and(|(_, action)| !handlers.contains(&format!("\"{action}\""))))
        .map(|route| format!("{route} has no handler in src/manager"))
        .collect();
    assert_none(missing);
}

#[test]
fn a_control_without_an_entry_is_reported() {
    let source = "pub(crate) enum Demo {\n    /// Opens, and closes.\n    Open { id: String, at: Option<(u8, u8)> },\n    \
        #[cfg(any(unix, windows))]\n    Secret(HashMap<String, u8>),\n    UnreachableSurface,\n}\nenum Other { One }";
    let controls = members(source, "Demo").unwrap();
    assert_eq!(controls, ["Open", "Secret", "UnreachableSurface"]);
    assert_eq!(members(source, "Other").unwrap(), ["One"]);
    assert_eq!(members(source, "Dem"), None);

    let routes = BTreeSet::from(["manager_views_action.open_view".to_owned()]);
    let mut manifest = serde_json::json!({
        "reachable": {"demo::Demo": {"manager_views_action.open_view": "Open"}},
        "USER_ONLY_SURFACES": {"demo::Demo": {"Secret": "Holds a password."}},
    });
    let found = problems(&manifest, &routes, "demo::Demo", &controls);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].starts_with("+ demo::Demo::UnreachableSurface is out of reach of the Manager."));
    assert!(problems(&manifest, &routes, "demo::Demo", &controls[..2]).is_empty());

    manifest["USER_ONLY_SURFACES"]["demo::Demo"]["Secret"] = "".into();
    manifest["reachable"]["demo::Demo"]["manager_views_action.gone"] = "Removed".into();
    let found = problems(&manifest, &routes, "demo::Demo", &controls[..2]).join("\n");
    assert!(found.contains("Secret: USER_ONLY_SURFACES has no reason"), "{found}");
    assert!(found.contains("the Manager has no action manager_views_action.gone"), "{found}");
    assert!(found.contains("- demo::Demo::Removed no longer exists"), "{found}");

    let routes = self::routes();
    for route in ["manager_set_setting", "manager_ui_action.open_view", "manager_schedule_action.run_once",
        "manager_inbox_action.mark_read", "manager_views_action.open_view", "manager_plugin_actions.compile"] {
        assert!(routes.contains(route), "{route} was not read from the plugin");
    }
}
