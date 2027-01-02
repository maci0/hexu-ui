//! One ordered inventory for the sidebar, its preview and Settings.
use super::{Page, page_plugin_id};
use crate::config::{AppConfig, ToolCategory};
use crate::icons::Icon;
use crate::plugin_aot::{AotPluginHost, AotPluginOutput};
use crate::plugins::{PluginListItem, canonical_plugin_id};
use std::borrow::Cow;

impl ToolCategory {
    pub const ALL: [Self; 6] = [
        Self::Work, Self::Skills, Self::Views, Self::System, Self::Safety, Self::Plugins,
    ];

    pub const fn title(self) -> &'static str {
        match self {
            Self::Work => "Work & automation",
            Self::Skills => "Skills & shortcuts",
            Self::Views => "Views & insights",
            Self::System => "System & accounts",
            Self::Safety => "Safety & cleanup",
            Self::Plugins => "Plugins",
        }
    }

    pub const fn icon(self) -> Icon {
        match self {
            Self::Work => Icon::SquareKanban,
            Self::Skills => Icon::BookOpen,
            Self::Views => Icon::ChartColumn,
            Self::System => Icon::Server,
            Self::Safety => Icon::ShieldCheck,
            Self::Plugins => Icon::Puzzle,
        }
    }

    // Retain the session keys used by existing installations and Manager.
    pub const fn fold_key(self) -> &'static str {
        match self {
            Self::Work => "tools/work/closed",
            Self::Skills => "tools/setup/closed",
            Self::Views => "tools/monitor/closed",
            Self::System => "tools/system/closed",
            Self::Safety => "tools/maintenance/closed",
            Self::Plugins => "tools/plugins/closed",
        }
    }

    fn pages(self) -> &'static [Page] {
        use Page::*;
        match self {
            Self::Work => &[Tasks, Schedules, Spydr, VisualAsk, Arena],
            Self::Skills => &[Skills, Aliases],
            Self::Views => &[AgentGraph, Map, Statistics],
            Self::System => &[Processes, Subscriptions, ImportSessions, BugReports],
            Self::Safety => &[Sweep, Cleanup, Yolo],
            Self::Plugins => &[],
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Screen<'a> {
    pub plugin_id: &'a str,
    pub screen_id: &'a str,
    pub output: &'a AotPluginOutput,
    pub primary: bool,
}

pub(in crate::ui) struct Tool<'a> {
    pub key: Cow<'a, str>,
    pub category: ToolCategory,
    pub label: &'a str,
    pub icon: Icon,
    pub enabled: bool,
    pub(super) page: Option<Page>,
    pub(super) screen: Option<Screen<'a>>,
}

pub(in crate::ui) fn catalog<'a>(
    config: &AppConfig,
    plugins: &'a [PluginListItem],
    host: &'a AotPluginHost,
) -> Vec<Tool<'a>> {
    let mut tools = Vec::with_capacity(20);
    for category in ToolCategory::ALL {
        for &page in category.pages() {
            let key = page_plugin_id(page);
            tools.push(Tool {
                key: Cow::Borrowed(key),
                category,
                label: page.label(),
                icon: page.icon(),
                enabled: page == Page::Tasks || config.builtin_plugin_uis.uses_builtin_for(key),
                page: Some(page),
                screen: None,
            });
        }
    }
    if !config.experimental_aot_plugins {
        return tools;
    }
    for (plugin_id, output) in host.loaded_outputs().filter(|(id, _)| config.uses_compiled_plugin_ui(id)) {
        let canonical = canonical_plugin_id(plugin_id);
        // Settings screens belong to plugin settings. Keep settings-only plugins reachable.
        let first = output.screens.iter().find(|s| !s.is_settings).or_else(|| output.screens.first());
        let Some(first) = first else { continue };
        for screen in &output.screens {
            let primary = std::ptr::eq(first, screen);
            if !primary && screen.is_settings {
                continue;
            }
            let target = Screen { plugin_id, screen_id: &screen.id, output, primary };
            // A replacement UI inherits the original page's category, visibility and pin.
            if primary && let Some(tool) = tools.iter_mut().find(|tool| tool.page != Some(Page::Tasks) && tool.key == canonical) {
                tool.enabled = true;
                tool.screen = Some(target);
                continue;
            }
            let title = screen.title.trim();
            let screen_id = screen.id.trim();
            let label = if primary && plugin_id == crate::cua::PLUGIN {
                "Computer Use"
            } else if !title.is_empty() {
                title
            } else if !primary && !screen_id.is_empty() {
                screen_id
            } else {
                plugins
                    .iter()
                    .find(|p| p.id == plugin_id)
                    .and_then(|p| p.name.as_deref())
                    .map(str::trim)
                    .filter(|name| !name.is_empty())
                    .unwrap_or(plugin_id)
            };
            tools.push(Tool {
                key: Cow::Owned(format!("screen:{}:{canonical}:{}", canonical.len(), screen.id)),
                category: ToolCategory::Plugins,
                label,
                icon: output.nav_icon(),
                enabled: true,
                page: None,
                screen: Some(target),
            });
        }
    }
    tools
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn every_command_page_has_exactly_one_category_and_key() {
        let host = AotPluginHost::default();
        let tools = catalog(&AppConfig::default(), &[], &host);
        let pages = Page::ordered().collect::<Vec<_>>();
        assert_eq!(pages.len(), 17);
        assert_eq!(tools.len(), pages.len());
        let mut keys = BTreeSet::new();
        for page in pages {
            let matches = tools.iter().filter(|tool| tool.page == Some(page)).collect::<Vec<_>>();
            assert_eq!(matches.len(), 1, "{page:?}");
            assert_ne!(matches[0].category, ToolCategory::Plugins);
            assert!(keys.insert(matches[0].key.as_ref()));
        }
        let mut folds = BTreeSet::new();
        for category in ToolCategory::ALL {
            assert!(folds.insert(category.fold_key()));
            assert_eq!(category.pages().is_empty(), category == ToolCategory::Plugins);
        }
    }

    #[test]
    fn compiled_screens_have_independent_pins_and_builtin_replacements_keep_their_slot() {
        let mut config = AppConfig::default();
        config.experimental_aot_plugins = true;
        config.builtin_plugin_uis.aliases = false;
        let mut host = AotPluginHost::default();
        let output = serde_json::json!({"screens": [
            {"id": "settings", "isSettings": true},
            {"id": "list", "title": "Items"},
            {"id": "more", "title": "Details"}
        ]});
        for id in ["demo", "other", "alias"] {
            host.show_output(id, output.clone());
        }
        let tools = catalog(&config, &[], &host);
        let alias = tools.iter().find(|t| t.page == Some(Page::Aliases)).unwrap();
        assert_eq!(alias.category, ToolCategory::Skills);
        assert_eq!(alias.key, "alias");
        assert_eq!(alias.screen.unwrap().screen_id, "list");
        let screens = tools.iter().filter(|t| t.category == ToolCategory::Plugins).collect::<Vec<_>>();
        assert_eq!(screens.len(), 5);
        let keys: BTreeSet<&str> = screens.iter().map(|t| t.key.as_ref()).collect();
        assert_eq!(keys.len(), 5);
        let key = screens[0].key.as_ref();
        config.sidebar.set_tool_visible(key, false);
        config.sidebar.toggle_pin(&screens[1].key);
        assert!(!config.sidebar.tool_visible(ToolCategory::Plugins, key));
        assert!(config.sidebar.pinned_tools.contains(screens[1].key.as_ref()));
        assert!(config.uses_compiled_plugin_ui("demo"));
        config.experimental_aot_plugins = false;
        assert!(catalog(&config, &[], &host).iter().all(|tool| tool.screen.is_none()));
    }

    #[test]
    fn whitespace_only_compiled_screen_title_falls_back_to_plugin_name_or_id() {
        let mut config = AppConfig::default();
        config.experimental_aot_plugins = true;
        let mut host = AotPluginHost::default();
        host.show_output(
            "demo-blank",
            serde_json::json!({
                "screens": [
                    { "id": "main", "title": "   " },
                    { "id": "detail", "title": "  " }
                ]
            }),
        );
        let plugins = [PluginListItem {
            id: "demo-blank".into(),
            name: Some("  Demo Plugin  ".into()),
            enabled: true,
            ..Default::default()
        }];
        let tools = catalog(&config, &plugins, &host);
        let labels: Vec<&str> = tools
            .iter()
            .filter(|t| t.category == ToolCategory::Plugins)
            .map(|t| t.label)
            .collect();
        assert_eq!(labels, ["Demo Plugin", "detail"]);
    }
}
