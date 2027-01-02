//! Settings → Plugins. A single expanded card separates two fixed-height runs.

mod index;
mod preview;
mod repo;

use crate::config::{AppConfig, PluginUiMode};
use crate::display::{home_relative, plural, single_line_summary};
use crate::flow;
use crate::icons::Icon;
use crate::plugin_aot::{AotLoadStatus, AotPluginStatusView, AotPluginTheme};
use crate::plugins::{PluginCatalogEntry, PluginListItem, PluginLogEntry};
use crate::state::ActiveView;
use crate::theme::{Palette, ui_font, ui_mono, ui_row};
use crate::ui::plugins::{list_card, progress_icon, progress_label};
use crate::ui::processes::format_memory;
use crate::ui::settings::{
    PluginAction, PluginsView, STACK_ROW_WIDTH, SettingsAction, group_heading, row_rule, section_gap,
    section_heading, setting_row,
};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, busy_button, cached_no_wrap_galley, card,
    confirm_removal, copy_button, hairline, loading_row, muted, notice, paint_cached_text, paint_focus_ring,
    paint_hover, paint_icon, paint_truncated_text, pointer_in, search_field, segmented_control, titled_block,
    toggle_switch, tool_chip, tooltip, wrapped_galley,
};
use egui::{
    Align, Align2, Color32, CornerRadius, Id, Layout, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;
use index::{Filter, Index, Item, Row};
use std::path::Path;

/// The room between the edge of a card and its rows.
const ROW_PAD: f32 = 16.0;

/// Window region extended by a plugin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Place {
    /// A page, by its row in the sidebar.
    Page,
    Workspaces,
    Chat,
    Details,
    MessageBox,
    /// What drops over the chat from the top.
    Curtain,
}

impl Place {
    /// Paint order (curtain covers underlying regions).
    const ALL: [Self; 6] = [
        Self::Page,
        Self::Workspaces,
        Self::Chat,
        Self::Details,
        Self::MessageBox,
        Self::Curtain,
    ];

    /// Where the part is in a drawing of the window.
    fn within(self, window: Rect) -> Rect {
        let (x, y) = match self {
            Self::Page => (0.06..=0.25, 0.14..=0.26),
            Self::Workspaces => (0.06..=0.25, 0.38..=0.88),
            Self::Chat => (0.36..=0.69, 0.14..=0.66),
            Self::Details => (0.76..=0.94, 0.14..=0.88),
            Self::MessageBox => (0.36..=0.69, 0.75..=0.88),
            Self::Curtain => (0.32..=0.97, 0.05..=0.56),
        };
        let at = |x: f32, y: f32| (window.min + window.size() * Vec2::new(x, y)).round();
        Rect::from_min_max(at(*x.start(), *y.start()), at(*x.end(), *y.end()))
    }
}

/// The app's own UI for a plugin.
struct BuiltinUi {
    id: &'static str,
    name: &'static str,
    summary: &'static str,
    adds: &'static [(Place, &'static str)],
    page: Option<ActiveView>,
    /// Whether it also works on a daemon that does not have the plugin.
    standalone: bool,
}

const BUILTIN_UIS: &[BuiltinUi] = &[
    BuiltinUi {
        id: "subscriptions",
        name: "Subscriptions",
        summary: "Track account usage and switch accounts from the message box.",
        adds: &[
            (Place::Page, "Page with account cards"),
            (Place::MessageBox, "Account menu"),
        ],
        page: Some(ActiveView::Subscriptions),
        standalone: false,
    },
    BuiltinUi {
        id: "alias",
        name: "Aliases",
        summary: "Create slash commands and expand them into prompts.",
        adds: &[
            (Place::Page, "Page to edit aliases"),
            (Place::MessageBox, "Slash suggestions and expanded drafts"),
        ],
        page: Some(ActiveView::Aliases),
        standalone: false,
    },
    BuiltinUi {
        id: "cleanup",
        name: "Cleanup",
        summary: "End stuck subagents and archive what was quiet for a week.",
        adds: &[(Place::Page, "Page with stuck subagents and stale agents, workspaces and projects")],
        page: Some(ActiveView::Cleanup),
        standalone: false,
    },
    BuiltinUi {
        id: "daybreak",
        name: "Daybreak",
        summary: "Add the Daybreak switch and /daybreak command to Codex chats.",
        adds: &[
            (Place::MessageBox, "Switch for Codex agents"),
            (Place::MessageBox, "/daybreak command"),
        ],
        page: None,
        standalone: false,
    },
    BuiltinUi {
        id: "nested-workspaces",
        name: "Nested projects",
        summary: "Projects inside projects in the sidebar and in Resources.",
        adds: &[
            (Place::Workspaces, "Projects inside projects"),
            (Place::Page, "The same nesting in Resources"),
        ],
        page: None,
        standalone: true,
    },
    BuiltinUi {
        id: "yolo",
        name: "YOLO mode",
        summary: "Auto-approve agent permission requests in this app.",
        adds: &[
            (Place::Page, "Page with the switch and waiting requests"),
            (Place::Chat, "Approval of permission requests"),
        ],
        page: Some(ActiveView::Yolo),
        standalone: true,
    },
    #[cfg(not(target_arch = "wasm32"))]
    BuiltinUi {
        id: "hexu-ui-shared-board",
        name: "Shared Board",
        summary: "Host or join a private Tailcat board from the Board tab. Sharing requires consent.",
        adds: &[(Place::Workspaces, "Shared Board in the Board tab")],
        page: None,
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-skills",
        name: "Skills",
        summary: "Review installed skills and check for updates.",
        adds: &[(Place::Page, "Page with skills and their updates")],
        page: Some(ActiveView::Skills),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-schedules",
        name: "Schedules",
        summary: "Manage scheduled runs. Hiding this page keeps schedules running.",
        adds: &[(Place::Page, "Page to edit schedules and read their runs")],
        page: Some(ActiveView::Schedules),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-agent-graph",
        name: "Agent graph",
        summary: "Explore agents and their connections in 2D or 3D.",
        adds: &[(Place::Page, "Page with the galaxy of agents")],
        page: Some(ActiveView::AgentGraph),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-agent-arena",
        name: "Agent Arena",
        summary: "Two agents answer the same question and a third one judges them.",
        adds: &[(Place::Page, "Page with the duel, also as a tab of the workspace")],
        page: Some(ActiveView::Arena),
        standalone: true,
    },
    BuiltinUi {
        id: crate::spydr::PLUGIN_ID,
        name: "Hive",
        summary: "Split work across agents and review the combined result.",
        adds: &[(Place::Page, "Task hive, activity and run settings")],
        page: Some(ActiveView::Spydr),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-resources",
        name: "Resources",
        summary: "Inspect CPU, memory and disk use by agent.",
        adds: &[
            (Place::Page, "Page with processes, folders and disk use"),
            (Place::MessageBox, "Processor use of a busy agent"),
        ],
        page: Some(ActiveView::Processes),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-map",
        name: "Map",
        summary: "See every workspace as a tile, larger after a recent visit.",
        adds: &[(Place::Page, "Page with all workspaces as tiles")],
        page: Some(ActiveView::Map),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-sweep",
        name: "Sweep",
        summary: "Go through the workspaces that were quiet for a week, and keep or archive them.",
        adds: &[(Place::Page, "Page with one quiet workspace at a time")],
        page: Some(ActiveView::Sweep),
        standalone: true,
    },
    BuiltinUi {
        id: "hexu-ui-import-sessions",
        name: "Import sessions",
        summary: "Go on with conversations from Claude Code, Codex and other apps.",
        adds: &[
            (Place::Page, "Page to find and import sessions"),
            (Place::Page, "Button on the New workspace page"),
        ],
        page: Some(ActiveView::ImportSessions),
        standalone: true,
    },
    BuiltinUi {
        id: "quick-terminal",
        name: "Quick terminal",
        summary: "Slides the workspace shell down and back up. Outside text fields the ` key opens it.",
        adds: &[(Place::Curtain, "Shell of the workspace")],
        page: None,
        standalone: true,
    },
    BuiltinUi {
        id: "paseo-statistics",
        name: "Statistics",
        summary: "Track tokens, costs and lines written from agent transcripts.",
        adds: &[(Place::Page, "Page with tokens, cost and lines written")],
        page: Some(ActiveView::Statistics),
        standalone: true,
    },
    BuiltinUi {
        id: crate::bug_reports::PLUGIN_ID,
        name: "Bug reports",
        summary: "Keep crash logs and have an agent take a bug to a pull request.",
        adds: &[
            (Place::Page, "Page with crashes and the bugs you report"),
            (Place::Chat, "Question after a crash"),
        ],
        page: Some(ActiveView::BugReports),
        standalone: true,
    },
    BuiltinUi {
        id: crate::ui::visual_ask::model::PLUGIN_ID,
        name: "Visual Ask",
        summary: "Interactive visual prompts and widget playground.",
        adds: &[(Place::Page, "Playground and prompt queue")],
        page: Some(ActiveView::VisualAsk),
        standalone: true,
    },
];

fn builtin_ui(plugin_id: &str) -> Option<&'static BuiltinUi> {
    let canonical = crate::plugins::canonical_plugin_id(plugin_id);
    BUILTIN_UIS.iter().find(|ui| ui.id == canonical)
}

/// What clicks opened, for as long as the window is open.
#[derive(Clone, Default)]
struct Open {
    details: Option<String>,
    logs: Option<String>,
    /// The plugin whose removal waits for a second click.
    removing: Option<String>,
    preview: preview::Slide,
}

/// A daemon plugin or a built-in UI that needs no plugin.
struct Entry<'a> {
    id: &'a str,
    title: &'a str,
    plugin: Option<&'a PluginListItem>,
    builtin: Option<&'static BuiltinUi>,
    /// True if local plugin folder contains client code.
    has_code: bool,
}

impl<'a> Entry<'a> {
    fn installed(plugin: &'a PluginListItem) -> Self {
        let builtin = builtin_ui(&plugin.id);
        let name = plugin.name.as_deref().filter(|name| !name.trim().is_empty());
        Self {
            id: &plugin.id,
            title: name.or(builtin.map(|ui| ui.name)).unwrap_or(&plugin.id),
            plugin: Some(plugin),
            builtin,
            has_code: false,
        }
    }

    fn standalone(ui: &'static BuiltinUi) -> Self {
        Self { id: ui.id, title: ui.name, plugin: None, builtin: Some(ui), has_code: false }
    }

    fn matches(&self, query: &str) -> bool {
        [self.title, self.id].iter().any(|text| text.to_lowercase().contains(query))
    }

    fn runs(&self) -> bool {
        self.plugin.is_some_and(|plugin| plugin.enabled && failure(plugin).is_none())
    }

    /// One line on what it does.
    fn summary(&self, shown: &Shown<'_>) -> String {
        let own = self.plugin.and_then(|plugin| plugin.description.as_deref());
        let own = own.filter(|text| !text.trim().is_empty());
        if let Some(text) = own.or(self.builtin.map(|ui| ui.summary)) {
            return with_period(single_line_summary(text, 400));
        }
        if shown.adds.is_empty() {
            return "No description.".to_owned();
        }
        let adds: Vec<&str> = shown.adds.iter().map(|(_, text)| text.as_str()).collect();
        adds.join(", ")
    }
}

/// Some plugins end their description with a period and some do not. Those of settings all do.
fn with_period(mut text: String) -> String {
    if text.ends_with(|c: char| c.is_alphanumeric() || c == ')') {
        text.push('.');
    }
    text
}

fn is_starting(plugin: &PluginListItem) -> bool {
    plugin.status == "failed" && plugin.error.as_deref() == Some("Plugin is still starting")
}

/// Why the daemon could not run a plugin.
fn failure(plugin: &PluginListItem) -> Option<String> {
    if is_starting(plugin) {
        return None;
    }
    let error = plugin.error.as_deref().map(str::trim).filter(|error| !error.is_empty());
    let unknown = (plugin.status == "failed").then_some("The daemon gives no reason.");
    error.or(unknown).map(|error| single_line_summary(error, 600))
}

/// Why a plugin's own UI does not show.
#[derive(Debug, PartialEq, Eq)]
struct UiProblem {
    text: String,
    failed: bool,
    /// Whether compiling the plugin is the way out.
    compile: bool,
}

/// What keeps the compiled UI of a plugin from showing. A library that is about to load is no
/// problem.
fn compiled_ui_problem(
    compiled_on: bool,
    can_compile: bool,
    status: Option<&AotPluginStatusView>,
) -> Option<UiProblem> {
    let problem = |text: &str, compile| UiProblem { text: text.to_owned(), failed: false, compile };
    if !compiled_on {
        return Some(problem("Its UI needs compiled plugins, which are off.", false));
    }
    let status = status?;
    match &status.status {
        AotLoadStatus::Loaded => None,
        AotLoadStatus::Idle if status.so_path.is_some() => None,
        AotLoadStatus::Idle if !can_compile => Some(problem(crate::plugin_aot::NO_COMPILER, false)),
        AotLoadStatus::Idle => Some(problem("Its UI is not compiled yet.", true)),
        AotLoadStatus::Compiling => Some(problem("Compiling its UI", false)),
        AotLoadStatus::Failed(error) => Some(UiProblem {
            text: format!("Its UI failed: {}", single_line_summary(error, 600)),
            failed: true,
            compile: can_compile,
        }),
    }
}

/// Active window extensions for an entry.
#[derive(Default)]
struct Shown<'a> {
    adds: Vec<(Option<Place>, String)>,
    /// Whether the additions are there now, and not only once the plugin runs.
    live: bool,
    problem: Option<UiProblem>,
    can_compile: bool,
    loaded: Option<AotPluginStatusView>,
    theme: Option<&'a AotPluginTheme>,
}

impl<'a> Shown<'a> {
    fn of(entry: &Entry<'_>, config: &AppConfig, view: PluginsView<'a>) -> Self {
        match config.plugin_ui_mode(entry.id) {
            PluginUiMode::BuiltIn => {
                let Some(builtin) = entry.builtin else {
                    return Self::default();
                };
                let adds = builtin.adds.iter();
                Self {
                    adds: adds.map(|(place, text)| (Some(*place), (*text).to_owned())).collect(),
                    live: (builtin.standalone || entry.runs())
                        && (entry.id != "nested-workspaces" || config.effective_nested_workspaces()),
                    ..Default::default()
                }
            }
            PluginUiMode::Plugin if entry.has_code && entry.runs() => {
                let status = view.aot.status_view(entry.id);
                let can_compile = view.aot.can_compile();
                let problem =
                    compiled_ui_problem(config.experimental_aot_plugins, can_compile, status.as_ref());
                let loaded = status
                    .filter(|status| problem.is_none() && status.status == AotLoadStatus::Loaded);
                let own = || view.aot.output_for(entry.id).into_iter().flat_map(|out| &out.themes);
                let used = own().find(|theme| config.active_plugin_theme.as_ref() == Some(&theme.id));
                Self {
                    adds: loaded.as_ref().map(compiled_adds).unwrap_or_default(),
                    live: loaded.is_some(),
                    problem,
                    can_compile,
                    theme: loaded.as_ref().and_then(|_| used.or_else(|| own().next())),
                    loaded,
                }
            }
            PluginUiMode::Plugin | PluginUiMode::Off => Self::default(),
        }
    }

    fn lights(&self, place: Place) -> bool {
        self.live && self.adds.iter().any(|(at, _)| *at == Some(place))
    }
}

/// Compiled UI summary (e.g. "1 page", "2 themes").
fn compiled_adds(loaded: &AotPluginStatusView) -> Vec<(Option<Place>, String)> {
    [
        (loaded.screen_count, Some(Place::Page), "page"),
        (loaded.composer_count, Some(Place::MessageBox), "message box item"),
        (loaded.command_count, None, "command"),
        (loaded.theme_count, None, "theme"),
    ]
    .into_iter()
    .filter(|(count, ..)| *count > 0)
    .map(|(count, place, name)| (place, plural(count, name)))
    .collect()
}

#[derive(Clone, Default)]
struct Browse {
    query: String,
    filter: Filter,
    confirm: Option<String>,
    open: Open,
    index: Option<std::sync::Arc<Index>>,
}

pub(crate) fn select_plugin(ctx: &egui::Context, id: &str) {
    let browse = Browse {
        query: id.to_owned(),
        open: Open { details: Some(id.to_owned()), ..Default::default() },
        ..Default::default()
    };
    ctx.data_mut(|data| data.insert_temp(egui::Id::unique("plugin_manager"), browse));
}

impl Browse {
    fn index(&mut self, view: PluginsView<'_>) -> std::sync::Arc<Index> {
        if let Some(index) = &self.index
            && index.revision == view.gallery.revision
            && index.filter == self.filter
            && index.query == self.query
        {
            return index.clone();
        }
        let index = std::sync::Arc::new(Index::build(view, self.filter, &self.query));
        if self
            .open
            .details
            .as_ref()
            .is_some_and(|id| !index.positions.contains_key(id))
        {
            self.open = Open::default();
        }
        self.index = Some(index.clone());
        index
    }
}

const UNKNOWN: &str = "Connect to a daemon to see its plugins.";

pub(super) fn show(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    view: PluginsView<'_>,
    action: &mut SettingsAction,
) {
    let key = egui::Id::unique("plugin_manager");
    let mut browse = ui.data(|data| data.get_temp::<Browse>(key)).unwrap_or_default();
    super::ping::mark(ui, "settings.plugins", ui.max_rect());
    let gallery = view.gallery;
    let index = browse.index(view);
    let check = view.features.plugin_source_updates || view.features.plugin_registry;
    let count = format!("{} installed, {} enabled", index.installed, index.enabled);
    let count = if index.updates > 0 { format!("{count}, {}", plural(index.updates, "update")) } else { count };
    // Without a connection only the plugins of the last one are known.
    let unknown = !view.connected && index.installed == 0;
    group_heading(ui, p, Icon::Puzzle, "Plugins", if unknown { UNKNOWN } else { &count });
    if let Some(host) = view.repo_host && !cfg!(target_arch = "wasm32") {
        repo::show(ui, p, view, host, action);
    }
    show_manager_install(ui, p, view, action);
    let compiling = view.aot.compiling();
    if compiling > 0 {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            progress_label(ui, p, &format!("Compiling {}", plural(compiling, "plugin")));
        });
        ui.add_space(8.0);
    }
    let updating = !gallery.updates.is_empty();
    let update_all = if updating {
        Some(format!("Updating {} of {}", gallery.update_total - gallery.updates.len() + 1, gallery.update_total))
    } else {
        (view.features.plugin_source_updates && index.actionable > 0).then(|| format!("Update all ({})", index.actionable))
    };
    let wide = ui.available_width() >= ui_row(if update_all.is_some() { 560.0 } else { 430.0 });
    let mut search = |ui: &mut Ui, width| {
        search_field(
            ui,
            p,
            "plugin_search",
            &mut browse.query,
            "Search plugins, authors or categories",
            width,
        )
    };
    let mut buttons = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        // First and with one label, so that it and the button which a check may add keep their places.
        let checking = gallery.checking || gallery.loading;
        let label = if check { "Check for updates" } else { "Refresh" };
        let button = TextButton::new(ButtonKind::Secondary, label).icon(Icon::RefreshCw);
        if busy_button(button, checking).enabled(view.connected && !gallery.busy()).show(ui, p).clicked() {
            action.plugin_action = Some(PluginAction::CheckUpdates);
        }
        if let Some(label) = &update_all {
            let button = TextButton::new(ButtonKind::Primary, label).icon(Icon::CircleArrowUp);
            if busy_button(button, updating).enabled(!gallery.busy()).show(ui, p).clicked() {
                action.plugin_action = Some(PluginAction::UpdateAll);
            }
        }
    };
    if wide {
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                buttons(ui);
                search(ui, ui.available_width());
            });
        });
    } else {
        search(ui, ui.available_width());
        ui.add_space(6.0);
        ui.horizontal_wrapped(buttons);
    }
    ui.add_space(10.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(5.0, 6.0);
        for (filter, label, tip) in [
            (
                Filter::All,
                "All",
                "Installed plugins, built-in pages and loaded directory entries",
            ),
            (Filter::Installed, "Installed", "Installed on this daemon"),
            (Filter::Updates, "Updates", "Plugins with available updates"),
            (Filter::Discover, "Discover", "Browse the plugin directory"),
            (Filter::Builtin, "Built-in", "Interfaces included in this app"),
        ] {
            if tool_chip(ui, p, None, label, browse.filter == filter, tip).clicked() {
                browse.filter = filter;
                browse.open = Open::default();
                if filter == Filter::Updates
                    && check
                    && !gallery.busy()
                    && gallery.previews.is_empty()
                    && index.updates == 0
                {
                    action.plugin_action = Some(PluginAction::CheckUpdates);
                }
            }
        }
    });
    ui.add_space(14.0);
    if let Some(error) = &gallery.error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
        ui.add_space(10.0);
    }
    let index = browse.index(view);
    if browse.filter == Filter::Discover {
        if !view.features.plugin_registry {
            let why = if view.connected {
                "This daemon has no plugin directory. Update the daemon to browse plugins here."
            } else {
                "Connect to a daemon to browse plugins."
            };
            card(ui, p, |ui| ui.label(muted(p, why)));
        } else if gallery.listings.is_none() {
            if !gallery.busy() && gallery.error.is_none() && action.plugin_action.is_none() {
                action.plugin_action = Some(PluginAction::Browse);
            }
            if gallery.error.is_none() {
                card(ui, p, |ui| loading_row(ui, p, "Loading the plugin directory"));
            }
        } else if !view.features.plugin_source_installation {
            notice(
                ui,
                p,
                Icon::Info,
                Tone::Info,
                "This daemon cannot install plugins from the directory.",
            );
            ui.add_space(10.0);
        }
    }
    if index.rows.is_empty() {
        if browse.filter != Filter::Discover || gallery.listings.is_some() {
            if browse.filter == Filter::Updates && browse.query.is_empty() && (gallery.checking || gallery.loading) {
                card(ui, p, |ui| loading_row(ui, p, "Checking for updates"));
            } else {
                let has_query = !browse.query.trim().is_empty();
                let text = if browse.filter == Filter::Installed && !has_query {
                    if unknown { UNKNOWN } else { "This daemon has no plugins." }
                } else if browse.filter == Filter::Updates && !has_query {
                    if !view.connected {
                        "Connect to a daemon to check for updates."
                    } else if !check {
                        "This daemon does not support plugin update checks."
                    } else {
                        "No known updates. Check for updates to refresh the list."
                    }
                } else {
                    "No matching plugins."
                };
                card(ui, p, |ui| {
                    ui.label(muted(p, text));
                    if has_query {
                        ui.add_space(8.0);
                        if TextButton::new(ButtonKind::Secondary, "Clear search")
                            .show(ui, p)
                            .clicked()
                        {
                            browse.query.clear();
                            ui.ctx().request_repaint();
                        }
                    }
                });
            }
        }
    } else {
        let expanded = browse
            .open
            .details
            .as_ref()
            .and_then(|id| index.positions.get(id))
            .copied();
        let mut draw = |ui: &mut Ui, i: usize, expanded| {
            let row = &index.rows[i];
            let entry = row.entry(view);
            ui.push_id(entry.id, |ui| {
                list_card(ui, p, |ui| {
                    show_row(ui, config, p, &entry, row, view, expanded, &mut browse, action);
                    if expanded {
                        hairline(ui, p);
                        egui::Frame::new().inner_margin(16).show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            show_drawer(ui, config, p, &entry, row, view, &mut browse.open, action);
                        });
                    }
                });
            });
            ui.add_space(8.0);
        };
        let pitch = ui_row(90.0) + if p.win2k { 12.0 } else { 10.0 };
        let before = expanded.unwrap_or(index.rows.len());
        visible(ui, before, pitch, |ui, i| draw(ui, i, false));
        if let Some(i) = expanded {
            draw(ui, i, true);
            visible(ui, index.rows.len() - i - 1, pitch, |ui, j| draw(ui, i + 1 + j, false));
        }
    }
    if let Some(id) = &browse.confirm
        && let Some(item) = index.positions.get(id).and_then(|&i| index.rows[i].listing(view))
        && let Some(confirmed) = super::widgets::confirm_dialog(
            ui.ctx(),
            p,
            "install_plugin",
            ui_row(430.0),
            &format!("Install {}?", item.name),
            |ui| {
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(&item.id)
                            .font(ui_mono(12.5))
                            .color(p.foreground),
                    )
                    .wrap(),
                );
                if let Some(repository) = &item.repository {
                    ui.add(egui::Label::new(muted(p, &repository.url)).wrap());
                }
                ui.add_space(12.0);
                notice(
                    ui,
                    p,
                    Icon::TriangleAlert,
                    Tone::Warning,
                    "Plugins run code with the daemon’s permissions. Only install plugins you trust. Some plugin interfaces may be unavailable in hexu.",
                );
            },
            TextButton::new(ButtonKind::Primary, "Trust and install"),
        )
    {
        if confirmed && !gallery.busy() && view.features.plugin_source_installation {
            action.plugin_action = Some(PluginAction::Install(id.clone()));
        }
        browse.confirm = None;
    }
    ui.data_mut(|data| data.insert_temp(key, browse));
    if config.settings_level >= crate::config::SettingsLevel::Experimental {
        section_gap(ui);
        show_compiler(ui, config, p, index.with_code, view, action);
    }
}

/// Offers the Manager while the daemon lacks it.
pub(super) fn show_manager_install(ui: &mut Ui, p: &Palette, view: PluginsView<'_>, action: &mut SettingsAction) {
    if let Some(installing) = view.manager_install {
        card(ui, p, |ui| {
            let about = "Add a lasting assistant that knows your workspaces and directs agents for you.";
            setting_row(ui, p, "Manager", about, |ui| {
                let label = if installing { "Installing Manager" } else { "Install Manager" };
                let button = TextButton::new(ButtonKind::Secondary, label);
                if busy_button(button, installing).enabled(!installing).show(ui, p).clicked() {
                    action.plugin_action = Some(PluginAction::InstallManager);
                }
            });
        });
        ui.add_space(12.0);
    }
}

fn visible(ui: &mut Ui, count: usize, pitch: f32, mut draw: impl FnMut(&mut Ui, usize)) {
    let top = ui.cursor().top();
    let first = (((ui.clip_rect().top() - top) / pitch).floor() as usize).min(count);
    let end = (((ui.clip_rect().bottom() - top) / pitch).ceil() as usize).clamp(first, count);
    ui.add_space(first as f32 * pitch);
    for i in first..end {
        draw(ui, i);
    }
    ui.add_space((count - end) as f32 * pitch);
}

#[allow(clippy::too_many_arguments)]
fn show_row(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    row: &Row,
    view: PluginsView<'_>,
    expanded: bool,
    browse: &mut Browse,
    action: &mut SettingsAction,
) {
    let discover = matches!(row.item, Item::Discover(_));
    let failed = entry.plugin.and_then(failure).is_some();
    let shown = Shown::of(entry, config, view);
    let progress = if entry.plugin.is_some() && *view.aot.status(entry.id) == AotLoadStatus::Compiling {
        Some("Compiling")
    } else if discover && view.gallery.installing.as_deref() == Some(entry.id) {
        Some("Installing")
    } else if entry.plugin.is_some() && view.gallery.updates.front().is_some_and(|id| id == entry.id) {
        Some("Updating")
    } else {
        None
    };
    let (icon, status, tint) = if discover {
        (Icon::Globe, "Registry", p.foreground_muted)
    } else if failed || shown.problem.as_ref().is_some_and(|problem| problem.failed) {
        (Icon::CircleAlert, "Failed", Tone::Danger.color(p))
    } else if entry.plugin.is_some_and(is_starting) {
        (Icon::Clock, "Starting", p.foreground_muted)
    } else if entry.plugin.map_or(shown.live, |plugin| plugin.enabled) {
        (Icon::CircleCheck, "Enabled", p.status_success)
    } else {
        (Icon::CirclePause, "Disabled", p.foreground_muted)
    };
    let (status, tint) = progress.map_or((status, tint), |text| (text, p.accent_text()));
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(90.0)), Sense::click());
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    super::ping::mark(ui, &format!("settings.plugin.{}", entry.id), rect);
    if resp.clicked() {
        browse.open = Open {
            details: (!expanded).then(|| entry.id.to_owned()),
            ..Default::default()
        };
    }
    resp.widget_info(|| WidgetInfo::selected(Role::Button, true, expanded, format!("{} details", entry.title)));
    let hot = resp.hovered() || resp.has_focus();
    let corner = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        3
    } else {
        7
    };
    let corners = if expanded {
        CornerRadius { nw: corner, ne: corner, sw: 0, se: 0 }
    } else {
        CornerRadius::same(corner)
    };
    if expanded {
        ui.painter().rect_filled(rect, corners, p.accent.gamma_multiply(0.08));
        ui.painter().rect_filled(
            rect.shrink2(Vec2::new(0.0, 12.0)).with_max_x(rect.left() + 3.0),
            1,
            p.accent,
        );
    }
    paint_hover(ui, p, resp.id, rect, corners, hot);
    paint_focus_ring(ui, p, rect, &resp);
    let chevron = if expanded {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    paint_icon(
        ui,
        chevron,
        rect.right_center() - Vec2::new(16.0, 0.0),
        14.0,
        p.foreground_muted,
    );
    let wide = rect.width() >= ui_row(480.0);
    let mut controls = ui.new_child(
        UiBuilder::new()
            .max_rect(
                rect.with_max_x(rect.right() - 32.0)
                    .with_max_y(rect.center().y + ui_row(8.0)),
            )
            .layout(Layout::right_to_left(Align::Center)),
    );
    controls.spacing_mut().item_spacing.x = 8.0;
    if discover {
        if view.features.plugin_source_installation {
            controls.add_enabled_ui(!view.gallery.busy(), |ui| {
                if TextButton::new(ButtonKind::Secondary, "Install").show(ui, p).clicked() {
                    browse.confirm = Some(entry.id.to_owned());
                }
            });
        }
    } else {
        show_row_controls(&mut controls, config, p, entry, action);
        if wide && !expanded {
            if failed {
                if TextButton::new(ButtonKind::Secondary, "Restart")
                    .show(&mut controls, p)
                    .clicked()
                {
                    action.plugin_action = Some(PluginAction::Reload(entry.id.to_owned()));
                }
            }
            update_button(&mut controls, p, view, entry, row, action);
        }
    }
    let cy = rect.center().y;
    let status_at = Pos2::new(rect.right() - 32.0, cy + ui_row(21.0));
    let tint = p.status_text(tint, p.surface1);
    let label = paint_cached_text(
        ui.painter(),
        status_at,
        Align2::RIGHT_CENTER,
        status,
        ui_font(Weight::Medium, 12.0),
        tint,
    );
    let mark = label.left_center() - Vec2::new(11.0, 0.0);
    if progress.is_some() {
        progress_icon(ui, mark, tint);
    } else {
        paint_icon(ui, icon, mark, 13.0, tint);
    }
    let status_left = (mark.x - 8.0).min(status_at.x - ui_row(82.0));
    let right = controls.min_rect().left().min(status_left) - 8.0;
    let info = ui.interact(label, resp.id.with("status"), Sense::hover());
    info.widget_info(|| WidgetInfo::labeled(Role::Label, true, status));
    let size = if wide { 42.0 } else { 30.0 };
    let tile = Rect::from_center_size(Pos2::new(rect.left() + ROW_PAD + size * 0.5, cy), Vec2::splat(size));
    let tile_radius = if p.win2k || p.macos9 || p.nextstep {
        0
    } else if p.winxp {
        4
    } else {
        9
    };
    ui.painter().rect_filled(tile, tile_radius, p.surface2);
    paint_icon(ui, preview::icon(entry.id), tile.center(), size * 0.55, p.accent_bright);
    let left = tile.right() + 12.0;
    let width = (right - left).max(0.0);
    paint_truncated_text(
        ui.painter(),
        left,
        cy - ui_row(21.0),
        width,
        entry.title,
        ui_font(Weight::SemiBold, 14.0),
        p.foreground,
    );
    let summary = if discover {
        with_period(row.listing(view).unwrap().description.trim().to_owned())
    } else {
        entry.summary(&shown)
    };
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        width,
        &summary,
        ui_font(Weight::Regular, 12.5),
        p.foreground_muted,
    );
    let y = cy + ui_row(21.0);
    // The controls stand above this line.
    let (mut left, mut width) = (left, (status_left - 8.0 - left).max(0.0));
    let has_log = failed && wide && !expanded;
    if has_log {
        // The label stands under the text above it.
        let inset = if p.win2k { 0.0 } else { 8.0 };
        let mut slot = ui.new_child(
            UiBuilder::new()
                .max_rect(Rect::from_center_size(
                    Pos2::new(left - inset + width * 0.5, y),
                    Vec2::new(width, ui_row(28.0)),
                ))
                .layout(Layout::left_to_right(Align::Center)),
        );
        log_button(&mut slot, p, entry.id, &mut browse.open, action);
        if browse.open.logs.as_deref() == Some(entry.id) {
            browse.open.details = Some(entry.id.to_owned());
        }
        let taken = slot.min_rect().right() + 8.0 - left;
        (left, width) = (left + taken, (width - taken).max(0.0));
    }
    if row.update {
        let font = ui_font(Weight::Medium, 12.0);
        let badge_width = (cached_no_wrap_galley(ui.painter(), &row.version, font.clone(), p.accent_text())
            .size()
            .x
            + 30.0)
            .min(width);
        let badge = Rect::from_center_size(
            Pos2::new(left + badge_width * 0.5, y),
            Vec2::new(badge_width, ui_row(19.0)),
        );
        let badge_radius = if p.win2k || p.macos9 || p.nextstep {
            0
        } else if p.winxp {
            3
        } else {
            5
        };
        ui.painter().rect_filled(badge, badge_radius, Tone::Accent.badge_fill(p));
        if p.high_contrast || p.eink {
            ui.painter().rect_stroke(
                badge,
                badge_radius,
                Stroke::new(1.0, p.accent_text()),
                StrokeKind::Inside,
            );
        }
        paint_icon(
            ui,
            Icon::CircleArrowUp,
            Pos2::new(left + 10.0, y),
            13.0,
            p.accent_text(),
        );
        paint_truncated_text(
            ui.painter(),
            left + 21.0,
            y,
            (width - 27.0).max(0.0),
            &row.version,
            font,
            p.accent_text(),
        );
        ui.interact(badge, resp.id.with("update"), Sense::hover())
            .widget_info(|| WidgetInfo::labeled(Role::Label, true, &row.version));
    } else if !has_log {
        paint_truncated_text(
            ui.painter(),
            left,
            y,
            width,
            &row.source,
            ui_font(Weight::Regular, 12.0),
            p.foreground_muted,
        );
    }
}

fn update_button(
    ui: &mut Ui,
    p: &Palette,
    view: PluginsView<'_>,
    entry: &Entry<'_>,
    row: &Row,
    action: &mut SettingsAction,
) {
    if row.update
        && view.features.plugin_source_updates
        && entry.plugin.is_some_and(|plugin| view.gallery.proposal(plugin).is_some())
        && TextButton::new(ButtonKind::Secondary, "Update")
            .icon(Icon::CircleArrowUp)
            .enabled(!view.gallery.busy())
            .show(ui, p)
            .clicked()
    {
        action.plugin_action = Some(PluginAction::Update(entry.id.to_owned()));
    }
}

#[allow(clippy::too_many_arguments)]
fn show_drawer(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    row: &Row,
    view: PluginsView<'_>,
    open: &mut Open,
    action: &mut SettingsAction,
) {
    let local = view.gallery.files.entries.get(entry.id);
    let listing = row.listing(view);
    let discover = matches!(row.item, Item::Discover(_));
    let shown = Shown::of(entry, config, view);
    ui.spacing_mut().item_spacing.y = 4.0;
    let description = entry
        .plugin
        .and_then(|plugin| plugin.description.as_deref())
        .filter(|d| !d.trim().is_empty())
        .or_else(|| listing.map(|item| item.description.as_str()))
        .or_else(|| entry.builtin.map(|b| b.summary));
    if let Some(text) = description {
        ui.label(wrapped_galley(
            ui,
            &with_period(text.trim().to_owned()),
            ui_font(Weight::Regular, 13.0),
            p.foreground,
            ui.available_width(),
        ));
        ui.add_space(6.0);
    }
    ui.add(egui::Label::new(muted(p, &row.source)).wrap());
    if !row.version.is_empty() {
        if row.update {
            ui.add_space(4.0);
            notice(ui, p, Icon::CircleArrowUp, Tone::Info, &row.version);
            ui.add_space(2.0);
            update_button(ui, p, view, entry, row, action);
        } else {
            ui.add(egui::Label::new(muted(p, &row.version)).wrap());
        }
    }
    if let Some(error) = view.gallery.previews.get(entry.id).and_then(|v| v["error"].as_str()) {
        ui.add_space(4.0);
        notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
    }
    if discover && let Some(listing) = listing {
        let mut tags = listing.categories.clone();
        if let Some(author) = &listing.author {
            tags.insert(0, author.name.as_ref().unwrap_or(&author.github).clone());
        }
        if !tags.is_empty() {
            ui.add(egui::Label::new(muted(p, tags.join(" · "))).wrap());
        }
    }
    let metadata = [
        entry.plugin.map(|plugin| &plugin.metadata),
        row.catalog.map(|i| &view.catalog[i].metadata),
        local.map(|local| &local.manifest),
        listing.map(|l| &l.metadata),
    ];
    let mut images = Vec::new();
    for data in metadata.into_iter().flatten() {
        let path = entry.plugin.filter(|_| local.is_some()).map(|p| Path::new(&p.path));
        data.add_images(&mut images, path);
    }
    if let Some(local) = local {
        for image in &local.images {
            if images.len() < 16 && !images.contains(image) {
                images.push(image.clone());
            }
        }
    }
    ui.add_space(12.0);
    preview::show(ui, p, entry, view.gallery, &images, &mut open.preview);
    ui.add_space(14.0);
    let mut showed_meta = false;
    let mut showed_screens = false;
    for (key, label) in [(0, "Tools"), (1, "Providers"), (2, "Screens")] {
        let values = metadata.into_iter().flatten().find_map(|data| {
            let raw = match key {
                0 => &data.tools,
                1 => &data.providers,
                _ => &data.screens,
            };
            let names: Vec<_> = raw
                .as_array()?
                .iter()
                .filter_map(|value| value.as_str().or(value["name"].as_str()).or(value["id"].as_str()))
                .collect();
            (!names.is_empty()).then(|| names.join(", "))
        });
        if let Some(values) = values {
            ui.add(egui::Label::new(muted(p, format!("{label} · {values}"))).wrap());
            showed_meta = true;
            showed_screens |= key == 2;
        }
    }
    if discover {
        return;
    }
    if !showed_screens
        && let Some(output) = view.aot.output_for(entry.id)
        && !output.screens.is_empty()
    {
        let screens = output
            .screens
            .iter()
            .map(|screen| screen.title.as_str())
            .collect::<Vec<_>>();
        ui.add(egui::Label::new(muted(p, format!("Screens · {}", screens.join(", ")))).wrap());
        showed_meta = true;
    }
    if showed_meta {
        ui.add_space(10.0);
    }
    let error = entry.plugin.and_then(failure);
    if let Some(error) = &error {
        show_error(ui, p, error, |ui| {
            if TextButton::new(ButtonKind::Secondary, "Restart")
                .icon(Icon::RotateCcw)
                .show(ui, p)
                .clicked()
            {
                action.plugin_action = Some(PluginAction::Reload(entry.id.to_owned()));
            }
            log_button(ui, p, entry.id, open, action);
        });
        ui.add_space(12.0);
    }
    if entry.plugin.is_some() && *view.aot.status(entry.id) == AotLoadStatus::Compiling {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            progress_label(ui, p, "Compiling the plugin’s UI");
        });
        ui.add_space(10.0);
    } else if let Some(problem) = &shown.problem {
        let (icon, tone) = if problem.failed {
            (Icon::CircleAlert, Tone::Danger)
        } else {
            (Icon::Info, Tone::Info)
        };
        notice(ui, p, icon, tone, &problem.text);
        if problem.compile {
            ui.add_space(8.0);
            if TextButton::new(ButtonKind::Secondary, "Compile").show(ui, p).clicked() {
                action.plugin_action = Some(PluginAction::CompileAot(entry.id.to_owned()));
            }
        } else if !config.experimental_aot_plugins {
            ui.add_space(8.0);
            if TextButton::new(ButtonKind::Secondary, "Turn on").show(ui, p).clicked() {
                config.experimental_aot_plugins = true;
                action.config_changed = true;
            }
        }
        ui.add_space(10.0);
    } else if shown.loaded.is_some() {
        ui.label(muted(p, "Compiled UI loaded"));
        ui.add_space(8.0);
    }
    show_details(ui, config, p, entry, &shown, error.is_some(), open, action);
    if open.logs.as_deref() == Some(entry.id) {
        ui.add_space(16.0);
        show_log(
            ui,
            p,
            entry.id,
            view.logs.get(entry.id).map(Vec::as_slice),
            open,
            action,
        );
    }
}

fn show_row_controls(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    action: &mut SettingsAction,
) {
    match entry.plugin {
        None => {
            let mut on = config.plugin_ui_mode(entry.id) == PluginUiMode::BuiltIn;
            if toggle_switch(ui, p, &mut on, entry.title) {
                let mode = if on { PluginUiMode::BuiltIn } else { PluginUiMode::Off };
                config.set_plugin_ui_mode(entry.id, mode);
                #[cfg(not(target_arch = "wasm32"))]
                if entry.id == "hexu-ui-shared-board" && !on {
                    super::explorer::shared_board::close(ui.ctx());
                }
                action.config_changed = true;
            }
        }
        // Required daemon plugins can't be disabled or removed.
        Some(plugin) if plugin.required == Some(true) => {
            let font = ui_font(Weight::Regular, 12.0);
            let text = cached_no_wrap_galley(ui.painter(), "Required", font.clone(), p.foreground_muted);
            let size = Vec2::new(text.size().x + 18.0, ui_row(20.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
            resp.widget_info(|| WidgetInfo::labeled(Role::Label, true, "Required"));
            let at = Pos2::new(rect.left() + 6.0, rect.center().y);
            paint_icon(ui, Icon::Lock, at, 12.0, p.foreground_muted);
            let at = rect.right_center();
            let color = p.foreground_muted;
            paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, "Required", font, color);
            tooltip(resp, p, "The daemon does not run without it", None);
        }
        Some(plugin) => {
            let mut enabled = plugin.enabled;
            if toggle_switch(ui, p, &mut enabled, entry.title) {
                let id = entry.id.to_owned();
                action.plugin_action = Some(PluginAction::SetEnabled(id, enabled));
            }
        }
    }
}

/// What went wrong, with ways out of it.
fn show_error(ui: &mut Ui, p: &Palette, text: &str, buttons: impl FnOnce(&mut Ui)) {
    let tint = Tone::Danger.fill(p);
    let (fill, border) = if p.high_contrast {
        (p.surface0, Tone::Danger.color(p))
    } else {
        (tint.gamma_multiply(0.08), tint.gamma_multiply(0.25))
    };
    let radius = if p.win2k || p.macos9 || p.nextstep {
        CornerRadius::ZERO
    } else if p.winxp {
        CornerRadius::same(4)
    } else {
        CornerRadius::same(6)
    };
    egui::Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(radius)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let width = ui.available_width();
            ui.label(wrapped_galley(ui, text, ui_mono(12.0), p.foreground, width));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                buttons(ui);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    copy_button(ui, p, "Copy the error", text);
                });
            });
        });
}

fn log_button(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    open: &mut Open,
    action: &mut SettingsAction,
) {
    let shown = open.logs.as_deref() == Some(id);
    let label = if shown { "Hide the log" } else { "Show the log" };
    let button = TextButton::new(ButtonKind::Ghost, label).icon(Icon::SquareTerminal);
    if button.show(ui, p).clicked() {
        open.logs = (!shown).then(|| id.to_owned());
        if !shown {
            action.plugin_action = Some(PluginAction::FetchLogs(id.to_owned()));
        }
    }
}

/// The large drawing beside what is lit in it, the choice of UI, and what can be done with the
/// plugin.
#[allow(clippy::too_many_arguments)]
fn show_details(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    shown: &Shown<'_>,
    failed: bool,
    open: &mut Open,
    action: &mut SettingsAction,
) {
    let mode = config.plugin_ui_mode(entry.id);
    if entry.id == crate::cua::PLUGIN {
        ui.label(muted(p, "Explorer · Computer Use settings and desktop preview"));
    } else if entry.builtin.is_some() || entry.has_code {
        let size = Vec2::new(ui_row(216.0), ui_row(136.0));
        let wide = ui.available_width() >= STACK_ROW_WIDTH;
        let (drawing, list) = if wide {
            let width = ui.available_width();
            let top = ui.cursor().min;
            let drawing = Rect::from_min_size(top, size);
            let list = Rect::from_min_max(
                Pos2::new(drawing.right() + 20.0, top.y),
                Pos2::new(top.x + width, f32::INFINITY),
            );
            (drawing, list)
        } else {
            let size = Vec2::new(size.x.min(ui.available_width()), size.y);
            let (drawing, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.add_space(12.0);
            (drawing, ui.available_rect_before_wrap())
        };
        let mut column = ui.new_child(UiBuilder::new().max_rect(list));
        column.spacing_mut().item_spacing.y = 0.0;
        if entry.plugin.is_some() {
            show_ui_choice(&mut column, config, p, entry, mode, action);
        }
        let focus = show_additions(&mut column, p, entry, shown, mode, drawing);
        paint_large_window(ui, p, drawing, shown, focus);
        let used = if wide { drawing.union(column.min_rect()) } else { column.min_rect() };
        ui.allocate_rect(used, Sense::hover());
    } else {
        let text = if entry.id == "sortie" {
            "Explorer · Sortie sessions and logs require a compiled plugin UI."
        } else {
            "No local client interface detected."
        };
        ui.label(muted(p, text));
    }
    let page = entry.builtin.and_then(|ui| ui.page);
    let page = page.filter(|_| mode == PluginUiMode::BuiltIn && shown.live);
    if let Some(plugin) = entry.plugin {
        ui.add_space(12.0);
        fact(ui, p, "ID", &plugin.id, &plugin.id);
        if !plugin.path.is_empty() {
            fact(ui, p, "Folder", &home_relative(Path::new(&plugin.path)), &plugin.path);
        }
    }
    if entry.plugin.is_some() || page.is_some() {
        ui.add_space(12.0);
        show_buttons(ui, config, p, entry, shown, page, failed, open, action);
    }
}

/// Plugin UI mode selector.
fn show_ui_choice(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    mode: PluginUiMode,
    action: &mut SettingsAction,
) {
    let choices = [
        (PluginUiMode::BuiltIn, entry.builtin.is_some()),
        (PluginUiMode::Plugin, entry.has_code || mode == PluginUiMode::Plugin),
        (PluginUiMode::Off, true),
    ];
    let choices: Vec<(PluginUiMode, &str)> = choices
        .into_iter()
        .filter_map(|(choice, offered)| offered.then_some((choice, choice.label())))
        .collect();
    if let Some(picked) = segmented_control(ui, p, &choices, mode) {
        config.set_plugin_ui_mode(entry.id, picked);
        action.config_changed = true;
    }
    ui.add_space(10.0);
}

/// Lists what a plugin adds. Returns the part of the window that the pointer is on, in the list or
/// in the drawing.
fn show_additions(
    ui: &mut Ui,
    p: &Palette,
    entry: &Entry<'_>,
    shown: &Shown<'_>,
    mode: PluginUiMode,
    drawing: Rect,
) -> Option<Place> {
    let row = Vec2::new(ui.available_width(), ui_row(24.0));
    let rows: Vec<Rect> =
        shown.adds.iter().map(|_| ui.allocate_exact_size(row, Sense::hover()).0).collect();
    let listed = shown.adds.iter().zip(&rows).find(|(_, row)| pointer_in(ui, **row));
    let drawn = || {
        let mut lit = Place::ALL.into_iter().filter(|place| shown.lights(*place));
        lit.find(|place| pointer_in(ui, place.within(drawing)))
    };
    let focus = listed.and_then(|((place, _), _)| *place).filter(|_| shown.live).or_else(drawn);
    for ((place, text), rect) in shown.adds.iter().zip(rows) {
        let lit = shown.live && (focus.is_none() || focus == *place);
        let mark = if lit { p.accent_bright } else { p.foreground_extra_muted };
        let at = Pos2::new(rect.left() + 4.0, rect.center().y);
        let mark_at = Rect::from_center_size(at, Vec2::splat(8.0));
        ui.painter().rect_filled(mark_at, CornerRadius::same(2), mark);
        let color = if lit { p.foreground } else { p.foreground_muted };
        let (left, font) = (rect.left() + 18.0, ui_font(Weight::Regular, 13.0));
        let room = (rect.right() - left).max(0.0);
        let used = paint_truncated_text(ui.painter(), left, rect.center().y, room, text, font, color);
        if used >= room - 2.0 && pointer_in(ui, rect) {
            let hover = ui.interact(rect, ui.make_persistent_id(("plugin_add", text)), Sense::hover());
            tooltip(hover, p, text, None);
        }
    }
    let hint = if mode == PluginUiMode::Off {
        if entry.plugin.is_some() {
            "The interface is hidden. The plugin keeps its current state."
        } else {
            "The interface is hidden."
        }
    } else if shown.live || shown.problem.is_some() && !shown.adds.is_empty() {
        ""
    } else if entry.id == "nested-workspaces" && mode == PluginUiMode::Plugin {
        "This plugin only rearranges the Paseo web interface. Once its interface is loaded, hexu nests projects in its sidebar."
    } else if entry.id == "nested-workspaces" && mode == PluginUiMode::BuiltIn {
        "Turned off in Settings → Sidebar."
    } else if !entry.runs() {
        "Start the plugin to show its interface."
    } else {
        "Features appear here when the interface loads."
    };
    if !hint.is_empty() {
        ui.add_space(4.0);
        let (font, width) = (ui_font(Weight::Regular, 12.0), ui.available_width());
        ui.label(wrapped_galley(ui, hint, font, p.foreground_muted, width));
    }
    focus
}

fn paint_large_window(ui: &Ui, p: &Palette, at: Rect, shown: &Shown<'_>, focus: Option<Place>) {
    let id = ui.scope_id().with("window");
    let colors = shown.theme.map(Palette::from_plugin_theme);
    paint_window(ui.painter(), at, colors.as_ref().unwrap_or(p), p.accent_bright, |place| {
        let on = flow::presence(id.with(place), shown.lights(place));
        let near = focus.is_none_or(|focus| focus == place);
        on * flow::toward(id.with((place, "near")), if near { 1.0 } else { 0.25 }, 0.01)
    });
}

/// Draws the window in the colours `t`. `glow` says how strongly each part is lit, from 0 to 1.
/// A small drawing leaves out what is inside the parts.
fn paint_window(
    painter: &egui::Painter,
    window: Rect,
    t: &Palette,
    lit: Color32,
    glow: impl Fn(Place) -> f32,
) {
    const SMALL: f32 = 120.0;
    let small = window.width() < SMALL * ui_row(100.0) / 100.0;
    let radius = if small { 5 } else { 8 };
    painter.rect_filled(window, CornerRadius::same(radius), t.surface0);
    let edge = (window.left() + window.width() * 0.3).round();
    let left = CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 };
    painter.rect_filled(window.with_max_x(edge), left, t.surface_sidebar);
    painter.vline(edge + 0.5, window.y_range(), Stroke::new(1.0, t.border));
    let idle = t.foreground.gamma_multiply(if t.dark { 0.13 } else { 0.15 });
    for place in Place::ALL {
        let part = place.within(window);
        let glow = glow(place);
        if place == Place::Curtain {
            if glow <= 0.01 {
                continue;
            }
            painter.rect_filled(part, CornerRadius::same(2), t.surface0.gamma_multiply(glow));
        }
        let color = idle.lerp_to_gamma(lit, glow);
        if small {
            painter.rect_filled(part, CornerRadius::same(1), color);
            continue;
        }
        let framed = matches!(place, Place::Details | Place::MessageBox | Place::Curtain);
        let base = if framed { idle } else { Color32::TRANSPARENT };
        let radius = CornerRadius::same(4);
        painter.rect_filled(part, radius, lit.gamma_multiply(0.14 * glow));
        let frame = Stroke::new(1.0, base.lerp_to_gamma(lit, glow));
        painter.rect_stroke(part, radius, frame, StrokeKind::Inside);
        paint_lines(painter, place, part, color);
    }
    painter.rect_stroke(
        window,
        CornerRadius::same(radius),
        Stroke::new(1.0, t.border_accent),
        StrokeKind::Inside,
    );
}

/// Bars in place of the text of a part. Each has where it starts and ends across the part.
fn paint_lines(painter: &egui::Painter, place: Place, part: Rect, color: Color32) {
    const PITCH: f32 = 11.0;
    let lines: &[(f32, f32)] = match place {
        Place::Page => &[(0.0, 0.7)],
        Place::Workspaces => &[(0.0, 0.6), (0.2, 0.9), (0.2, 0.75), (0.0, 0.5), (0.2, 0.8)],
        Place::Chat => &[(0.45, 1.0), (0.0, 0.9), (0.0, 0.65), (0.0, 0.8), (0.0, 0.4)],
        Place::Details => &[(0.0, 0.8), (0.0, 1.0), (0.0, 0.6), (0.0, 0.9), (0.0, 0.5), (0.0, 0.7)],
        Place::MessageBox => &[(0.0, 0.55)],
        Place::Curtain => &[(0.0, 0.3), (0.0, 0.55), (0.0, 0.2)],
    };
    let inner = part.shrink2(Vec2::new(7.0, 0.0));
    let single = lines.len() == 1;
    for (i, (from, to)) in lines.iter().enumerate() {
        let y = if single { part.center().y - 1.5 } else { part.top() + 8.0 + i as f32 * PITCH };
        if y + 3.0 > part.bottom() - 4.0 && !single {
            break;
        }
        let x = |at: f32| inner.left() + inner.width() * at;
        let bar = Rect::from_min_max(Pos2::new(x(*from), y), Pos2::new(x(*to), y + 3.0));
        painter.rect_filled(bar, CornerRadius::same(1), color);
    }
}

/// A label with a value to copy.
fn fact(ui: &mut Ui, p: &Palette, label: &str, shown: &str, value: &str) {
    let size = Vec2::new(ui.available_width(), ui_row(26.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;
    let font = ui_font(Weight::Regular, 12.0);
    let at = rect.left_center();
    paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, label, font, p.foreground_muted);
    let left = rect.left() + ui_row(52.0);
    let room = (rect.right() - 32.0 - left).max(0.0);
    let used = paint_truncated_text(ui.painter(), left, cy, room, shown, ui_mono(12.0), p.foreground);
    if used >= room - 2.0 && room > 0.0 {
        let value_rect = Rect::from_min_size(Pos2::new(left, rect.top()), Vec2::new(room, rect.height()));
        if pointer_in(ui, value_rect) {
            let hover = ui.interact(value_rect, ui.make_persistent_id(("plugin_fact", label)), Sense::hover());
            tooltip(hover, p, shown, None);
        }
    }
    let btn_x = (left + used + 18.0).min(rect.right() - 12.0);
    let button = Rect::from_center_size(Pos2::new(btn_x, cy), Vec2::splat(24.0));
    let mut slot = ui.new_child(UiBuilder::new().id_salt(label).max_rect(button));
    copy_button(&mut slot, p, &format!("Copy {label}"), value);
}

#[allow(clippy::too_many_arguments)]
fn show_buttons(
    ui: &mut Ui,
    config: &AppConfig,
    p: &Palette,
    entry: &Entry<'_>,
    shown: &Shown<'_>,
    page: Option<ActiveView>,
    failed: bool,
    open: &mut Open,
    action: &mut SettingsAction,
) {
    if open.removing.as_deref() == Some(entry.id) && entry.plugin.is_some_and(|plugin| plugin.required != Some(true)) {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::splat(6.0);
            ui.set_min_height(ui_row(CONTROL_HEIGHT));
            ui.label(muted(p, format!("Remove {} from the daemon?", entry.title)));
            if let Some(remove) = confirm_removal(ui, p, "Remove") {
                open.removing = None;
                action.plugin_action = remove.then(|| PluginAction::Remove(entry.id.to_owned()));
            }
        });
        return;
    }
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::splat(6.0);
        // First item outlined to align row with content above.
        let mut kinds = std::iter::once(ButtonKind::Secondary).chain(std::iter::repeat(ButtonKind::Ghost));
        let mut kind = || kinds.next().unwrap_or(ButtonKind::Ghost);
        let mut button = |ui: &mut Ui, kind, icon, label: &str, then: PluginAction| {
            if TextButton::new(kind, label).icon(icon).show(ui, p).clicked() {
                picked = Some(then);
            }
        };
        if entry.id == crate::cua::PLUGIN && entry.runs() {
            button(ui, kind(), Icon::Settings, "Configure", PluginAction::ConfigureComputerUse);
        }
        if let Some(page) = page {
            let open = PluginAction::OpenPage(page);
            button(ui, kind(), Icon::ExternalLink, "Open", open);
        }
        if let Some(loaded) = &shown.loaded {
            let first = loaded.first_screen_id.as_ref();
            let screen = |id: &String| PluginAction::OpenAotScreen(entry.id.to_owned(), id.clone());
            if let Some(id) = first {
                button(ui, kind(), Icon::ExternalLink, "Open", screen(id));
            }
            if let Some(id) = loaded.settings_screen_id.as_ref().filter(|id| Some(*id) != first) {
                button(ui, kind(), Icon::Settings, "Configure", screen(id));
            }
            let in_use = |theme: &AotPluginTheme| config.active_plugin_theme.as_ref() == Some(&theme.id);
            if let Some(theme) = shown.theme.filter(|theme| !in_use(theme)) {
                let label = format!("Use {}", theme.name);
                let apply = PluginAction::ApplyPluginTheme(theme.clone());
                button(ui, kind(), Icon::Palette, &label, apply);
            }
        }
        let Some(plugin) = entry.plugin else {
            return;
        };
        // A failed plugin has its restart action beside the error.
        if !failed && !is_starting(plugin) {
            let restart = PluginAction::Reload(entry.id.to_owned());
            button(ui, kind(), Icon::RotateCcw, "Restart", restart);
        }
        if shown.loaded.is_some() && shown.can_compile {
            let compile = PluginAction::CompileAot(entry.id.to_owned());
            button(ui, kind(), Icon::Wrench, "Recompile", compile);
        }
        if !failed {
            log_button(ui, p, entry.id, open, action);
        }
        if plugin.required != Some(true) {
            let label = if plugin.enabled { "Disable" } else { "Enable" };
            let toggle = TextButton::new(ButtonKind::Ghost, label);
            if toggle.show(ui, p).clicked() {
                picked = Some(PluginAction::SetEnabled(entry.id.to_owned(), !plugin.enabled));
            }
            let remove = TextButton::new(kind(), "Remove").icon(Icon::Trash);
            if remove.show(ui, p).clicked() {
                open.removing = Some(entry.id.to_owned());
            }
        }
    });
    if picked.is_some() {
        action.plugin_action = picked;
    }
}

#[derive(Clone, PartialEq, Eq)]
struct LogLayoutKey {
    entries_hash: u64,
    len: usize,
    width_q: u32,
    font_size_bits: u32,
    ppp_bits: u32,
    atlas_generation: u32,
    ctx_uid: u64,
}

#[derive(Clone, Copy)]
struct LogRowSpan {
    y: f32,
    height: f32,
}

struct LogLayout {
    rows: Vec<LogRowSpan>,
    total_height: f32,
}

const LOG_LAYOUT_CACHE_MAX: usize = 4;

thread_local! {
    static LOG_LAYOUT_CACHE: std::cell::RefCell<Vec<(LogLayoutKey, std::sync::Arc<LogLayout>)>> =
        const { std::cell::RefCell::new(Vec::new()) };
    #[cfg(test)]
    static LOG_LAYOUT_BUILDS: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
    #[cfg(test)]
    static LOG_VISIBLE_ROWS_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn log_layout(
    ui: &Ui,
    p: &Palette,
    entries: &[PluginLogEntry],
    width: f32,
) -> std::sync::Arc<LogLayout> {
    use std::hash::{Hash as _, Hasher as _};
    let mut hasher = crate::ui::widgets::FxHasher::default();
    for entry in entries {
        entry.stream.hash(&mut hasher);
        entry.message.hash(&mut hasher);
    }
    let font = ui_mono(12.0);
    let (ppp_bits, atlas_generation) = crate::ui::widgets::frame_render_metrics(ui.ctx());
    let key = LogLayoutKey {
        entries_hash: hasher.finish(),
        len: entries.len(),
        width_q: (width.max(0.0) * 2.0).round() as u32,
        font_size_bits: font.size.to_bits(),
        ppp_bits,
        atlas_generation,
        ctx_uid: crate::ui::widgets::frame_ctx_uid(),
    };
    if let Some(hit) = LOG_LAYOUT_CACHE.with_borrow(|cache| {
        cache.iter().find(|(k, _)| *k == key).map(|(_, layout)| std::sync::Arc::clone(layout))
    }) {
        return hit;
    }
    #[cfg(test)]
    LOG_LAYOUT_BUILDS.set(LOG_LAYOUT_BUILDS.get() + 1);

    let mut rows = Vec::with_capacity(entries.len());
    let mut y = 0.0_f32;
    for (i, entry) in entries.iter().enumerate() {
        if i > 0 {
            y += 2.0;
        }
        let text = entry.message.trim_end();
        let height = wrapped_galley(ui, text, font.clone(), p.foreground_muted, width).size().y;
        rows.push(LogRowSpan { y, height });
        y += height;
    }
    let layout = std::sync::Arc::new(LogLayout { rows, total_height: y });
    LOG_LAYOUT_CACHE.with_borrow_mut(|cache| {
        if cache.len() >= LOG_LAYOUT_CACHE_MAX {
            cache.remove(0);
        }
        cache.push((key, std::sync::Arc::clone(&layout)));
    });
    layout
}

/// The last lines a plugin wrote. `entries` is `None` before they arrived.
fn show_log(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    entries: Option<&[PluginLogEntry]>,
    open: &mut Open,
    action: &mut SettingsAction,
) {
    const LINES: usize = 200;
    let entries = entries.map(|entries| &entries[entries.len().saturating_sub(LINES)..]);
    let buttons = |ui: &mut Ui| {
        if IconButton::new(Icon::X, "Close the log").small().show(ui, p).clicked() {
            open.logs = None;
        }
        if IconButton::new(Icon::RefreshCw, "Read the log again").small().show(ui, p).clicked() {
            action.plugin_action = Some(PluginAction::FetchLogs(id.to_owned()));
        }
        if let Some(entries) = entries.filter(|entries| !entries.is_empty()) {
            let lines: Vec<&str> = entries.iter().map(|entry| entry.message.trim_end()).collect();
            copy_button(ui, p, "Copy the log", &lines.join("\n"));
        }
    };
    titled_block(ui, p, "Log", buttons, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(12, 10)).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let entries = match entries {
                Some([]) => {
                    ui.label(muted(p, "Nothing logged yet."));
                    return;
                }
                Some(entries) => entries,
                None => {
                    loading_row(ui, p, "Reading the log");
                    return;
                }
            };
            let area = egui::ScrollArea::vertical()
                .id_salt("plugin_log")
                .max_height(ui_row(200.0))
                .stick_to_bottom(true);
            area.show_viewport(ui, |ui, viewport| {
                let width = ui.available_width();
                let layout = log_layout(ui, p, entries, width);
                let (canvas, _) = ui.allocate_exact_size(Vec2::new(width, layout.total_height), Sense::hover());
                let first = layout.rows.partition_point(|r| r.y + r.height < viewport.min.y);
                let error_color = p.status_text(Tone::Danger.color(p), p.block_fill());
                let font = ui_mono(12.0);
                #[cfg(test)]
                let mut drawn = 0usize;
                for (entry, span) in entries[first..].iter().zip(&layout.rows[first..]) {
                    if span.y > viewport.max.y {
                        break;
                    }
                    let color = if entry.stream == "stderr" { error_color } else { p.foreground_muted };
                    let text = entry.message.trim_end();
                    let galley = wrapped_galley(ui, text, font.clone(), color, width);
                    ui.painter().galley(Pos2::new(canvas.left(), canvas.top() + span.y), galley, color);
                    #[cfg(test)]
                    {
                        drawn += 1;
                    }
                }
                #[cfg(test)]
                LOG_VISIBLE_ROWS_DRAWN.set(drawn);
            });
        });
    });
}

fn show_compiler(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    with_code: usize,
    view: PluginsView<'_>,
    action: &mut SettingsAction,
) {
    section_heading(
        ui,
        p,
        "Compiled plugins",
        "Porffor builds the client code of a plugin into a library that the app loads.",
    );
    card(ui, p, |ui| {
        let on = config.experimental_aot_plugins;
        let can_compile = view.aot.can_compile();
        let folder = home_relative(&AppConfig::aot_cache_dir());
        let summary = match (on, with_code) {
            (false, _) => "Off. Turn on Compiled plugins in Experimental to build and load them.".to_owned(),
            (true, _) if !can_compile => crate::plugin_aot::NO_COMPILER.to_owned(),
            (true, 0) => "No enabled plugin has client code.".to_owned(),
            (true, _) => format!("{} with client code. Local builds are in {folder}.", plural(with_code, "plugin")),
        };
        setting_row(ui, p, "Build from source", &summary, |ui| {
            ui.add_enabled_ui(on && can_compile && with_code > 0 && view.aot.compiling() == 0, |ui| {
                if TextButton::new(ButtonKind::Secondary, "Compile all").show(ui, p).clicked() {
                    action.plugin_action = Some(PluginAction::CompileAllAot);
                }
            });
        });
        if config.experimental_plugin_catalog {
            row_rule(ui, p);
            show_plugin_catalog(ui, p, view.catalog, action);
        }
        row_rule(ui, p);
        setting_row(
            ui,
            p,
            "Experimental settings",
            "Compiled plugins and the plugin catalog are turned on there.",
            |ui| {
                if TextButton::new(ButtonKind::Secondary, "Manage in Experimental")
                    .icon(Icon::Sparkles)
                    .show(ui, p)
                    .clicked()
                {
                    action.open_experimental = true;
                }
            },
        );
    });
}

/// Daemon-reported client bundles for plugin inspection.
fn show_plugin_catalog(ui: &mut Ui, p: &Palette, catalog: &[PluginCatalogEntry], action: &mut SettingsAction) {
    let subtitle = match catalog.len() {
        0 => "The daemon reported no client bundles yet.".to_owned(),
        count => format!("The daemon reports client bundles for {}.", plural(count, "plugin")),
    };
    setting_row(ui, p, "Plugin catalog", &subtitle, |ui| {
        if IconButton::new(Icon::RefreshCw, "Read the catalog again").small().show(ui, p).clicked() {
            action.plugin_action = Some(PluginAction::FetchCatalog);
        }
    });
    if catalog.is_empty() {
        return;
    }
    ui.add_space(8.0);
    visible(ui, catalog.len(), ui_row(24.0), |ui, i| {
        let entry = &catalog[i];
        let size = Vec2::new(ui.available_width(), ui_row(24.0));
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let cy = rect.center().y;
        let figure = match &entry.client_bundle {
            Some(code) => format_memory(code.len() as u64),
            None => "No client code".to_owned(),
        };
        let font = ui_font(Weight::Regular, 12.0);
        let at = Pos2::new(rect.right(), cy);
        let align = Align2::RIGHT_CENTER;
        let taken =
            paint_cached_text(ui.painter(), at, align, figure, font.clone(), p.foreground_muted);
        let room = (rect.width() - taken.width() - 16.0).max(0.0);
        paint_truncated_text(ui.painter(), rect.left(), cy, room, &entry.id, font, p.foreground);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::BuiltinPluginUisConfig;
    use std::collections::HashMap;

    fn status(status: AotLoadStatus, built: bool) -> AotPluginStatusView {
        AotPluginStatusView {
            plugin_id: "a".into(),
            status,
            so_path: built.then(|| "a.so".into()),
            screen_count: 0,
            composer_count: 0,
            command_count: 0,
            theme_count: 0,
            first_screen_id: None,
            settings_screen_id: None,
        }
    }

    #[test]
    fn every_built_in_ui_says_what_it_covers() {
        for id in [
            "paseo-subscriptions",
            "paseo-alias",
            "paseo-cleanup",
            "paseo-yolo",
            "paseo-daybreak",
            "nested-workspaces",
            "hive",
            "quick-terminal",
            "paseo-statistics",
            #[cfg(not(target_arch = "wasm32"))]
            "hexu-ui-shared-board",
            "hexu-ui-skills",
            "hexu-ui-schedules",
            "hexu-ui-agent-graph",
            "hexu-ui-agent-arena",
            "hexu-ui-resources",
            "hexu-ui-map",
            "hexu-ui-sweep",
            "hexu-ui-import-sessions",
            "hexu-ui-bug-reports",
            "windows-2000-theme",
        ] {
            let builtin = BuiltinPluginUisConfig::has_builtin(id);
            assert_eq!(builtin_ui(id).is_some(), builtin, "{id}");
        }
        for ui in BUILTIN_UIS {
            assert!(BuiltinPluginUisConfig::has_builtin(ui.id), "{}", ui.id);
            assert!(!ui.adds.is_empty() && !ui.summary.is_empty(), "{}", ui.id);
        }
    }

    #[test]
    fn the_parts_of_a_drawn_window_stay_apart_at_both_sizes() {
        for size in [Vec2::new(50.0, 34.0), Vec2::new(216.0, 136.0)] {
            let window = Rect::from_min_size(Pos2::new(16.0, 12.0), size);
            let parts = Place::ALL.map(|place| (place, place.within(window)));
            for (i, (place, part)) in parts.iter().enumerate() {
                assert!(window.shrink(1.0).contains_rect(*part), "{place:?} leaves {size}");
                assert!(part.width() >= 3.0 && part.height() >= 3.0, "{place:?} at {size}");
                // The curtain hangs over the chat, as it does in the app.
                for (other, there) in &parts[..i] {
                    let apart = part.intersect(*there).is_negative();
                    assert!(apart || *place == Place::Curtain, "{place:?} over {other:?} at {size}");
                }
            }
        }
    }

    #[test]
    fn a_plugin_row_offers_to_compile_only_where_that_helps() {
        let problem = |on, status: Option<AotPluginStatusView>| {
            compiled_ui_problem(on, true, status.as_ref()).map(|p| (p.failed, p.compile))
        };
        assert_eq!(problem(false, None), Some((false, false)));
        assert_eq!(problem(true, None), None, "the app has not looked for a library yet");
        assert_eq!(problem(true, Some(status(AotLoadStatus::Loaded, true))), None);
        assert_eq!(problem(true, Some(status(AotLoadStatus::Idle, true))), None, "about to load");
        assert_eq!(problem(true, Some(status(AotLoadStatus::Idle, false))), Some((false, true)));
        assert_eq!(problem(true, Some(status(AotLoadStatus::Compiling, false))), Some((false, false)));
        let failed = AotLoadStatus::Failed("no such file".into());
        assert_eq!(problem(true, Some(status(failed.clone(), true))), Some((true, true)));
        let without = |status| compiled_ui_problem(true, false, Some(&status)).unwrap();
        let idle = without(status(AotLoadStatus::Idle, false));
        assert_eq!((idle.text.as_str(), idle.compile), (crate::plugin_aot::NO_COMPILER, false));
        assert!(!without(status(failed, true)).compile, "no compiler is installed");
    }

    #[test]
    fn a_part_is_lit_only_while_the_plugin_adds_to_it() {
        let logs = HashMap::new();
        let none = PluginsView { connected: true, manager_install: None, repo_host: None, workspace_folder: None, gallery: &Default::default(), features: Default::default(), plugins: &[], catalog: &[], logs: &logs, aot: &Default::default() };
        let mut config = AppConfig::default();
        let mut plugin = alias();
        let lit = |config: &AppConfig, plugin: &PluginListItem| {
            let entry = Entry::installed(plugin);
            let shown = Shown::of(&entry, config, none);
            Place::ALL.into_iter().filter(|place| shown.lights(*place)).collect::<Vec<_>>()
        };
        assert_eq!(lit(&config, &plugin), [Place::Page, Place::MessageBox]);
        plugin.enabled = false;
        assert!(lit(&config, &plugin).is_empty(), "its page needs the plugin");
        plugin.id = "nested-workspaces".into();
        assert_eq!(lit(&config, &plugin).len(), 2, "the built-in UI works without the plugin");
        config.set_plugin_ui_mode("nested-workspaces", PluginUiMode::Off);
        assert!(lit(&config, &plugin).is_empty());
    }

    fn alias() -> PluginListItem {
        PluginListItem {
            id: "paseo-alias".into(),
            name: Some("Alias".into()),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        }
    }

    /// The Plugins section, clicked by the names of its controls.
    struct Section {
        ctx: egui::Context,
        aot: crate::plugin_aot::AotPluginHost,
        gallery: crate::plugins::Gallery,
        plugins: Vec<PluginListItem>,
        config: AppConfig,
        width: f32,
        /// How far to the right the section reached.
        right: f32,
        controls: Vec<(String, Pos2)>,
        actions: Vec<PluginAction>,
        changed: bool,
        time: f64,
        updates: bool,
        connected: bool,
        theme: crate::theme::ThemeKind,
    }

    #[test]
    fn only_visible_cards_register_controls() {
        let plugins = (0..512)
            .map(|n| PluginListItem {
                id: format!("plugin-{n:03}"),
                name: None,
                ..alias()
            })
            .collect();
        let section = Section::with_settings(AppConfig::default(), plugins, 660.0);
        let visible = section
            .controls
            .iter()
            .filter(|(name, _)| name.ends_with(" details"))
            .count();
        assert!((20..=27).contains(&visible), "{visible}");
        assert!(section.has("plugin-000 details"));
        assert!(!section.has("plugin-511 details"));
    }

    #[test]
    fn clicking_update_requires_a_supported_daemon_and_an_exact_proposal() {
        let mut section = Section::new();
        let id = "paseo-alias";
        let target = serde_json::json!({"kind":"npm","version":"2.0.0"});
        let item = serde_json::json!({
            "id":id, "outcome":"update","target":target,
            "proposal":{"id":id,"expected":{"revision":"1.2.0"},"target":target}
        });
        section.gallery.previews.insert(id.into(), item);
        section.updates = false;
        section.pass(vec![]);
        assert!(!section.has("Update"));
        assert!(!section.has("Update all (1)"));
        section.updates = true;
        section.pass(vec![]);
        assert!(section.has("Update all (1)"));
        assert!(section.has("Update available (v1.2.0 → v2.0.0)"));
        section.click("Updates");
        section.click("Update");
        assert!(matches!(section.actions.as_slice(), [PluginAction::Update(name)] if name == id));
        section.gallery.previews.get_mut(id).unwrap()["proposal"]["id"] = serde_json::json!("other");
        section.pass(vec![]);
        assert!(!section.has("Update"));
        assert!(!section.has("Update all (1)"));
    }

    #[test]
    fn an_update_leaves_the_check_in_place_and_is_offered_for_a_failed_plugin() {
        let failed = PluginListItem { error: Some("Cannot find module".into()), ..alias() };
        let mut section = Section::with_settings(AppConfig::default(), vec![failed], 700.0);
        let place = |section: &Section, name: &str| section.controls.iter().find(|(n, _)| n == name).map(|(_, rect)| *rect);
        section.pass(vec![]);
        let check = place(&section, "Check for updates").unwrap();
        let target = serde_json::json!({"kind":"npm","version":"2.0.0"});
        section.gallery.previews.insert("paseo-alias".into(), serde_json::json!({
            "id":"paseo-alias","outcome":"update","target":target,
            "proposal":{"id":"paseo-alias","expected":{"revision":"1.2.0"},"target":target}
        }));
        section.pass(vec![]);
        assert!(section.has("Update all (1)"));
        assert_eq!(place(&section, "Check for updates"), Some(check));
        assert!(section.has("Restart") && section.has("Update") && section.has("Show the log"));
        assert!(section.has("Update available (v1.2.0 → v2.0.0)"));
    }

    #[test]
    fn update_all_counts_installed_proposals_across_filters_and_blocks_repeat_clicks() {
        use serde_json::json;
        let second = PluginListItem { id: "other".into(), name: None, ..alias() };
        let mut section = Section::with_settings(AppConfig::default(), vec![alias(), second], 330.0);
        assert!(!section.controls.iter().any(|(name, _)| name.starts_with("Update all")));
        for id in ["paseo-alias", "other", "removed"] {
            let target = json!({"kind":"npm","version":"2.0.0"});
            section.gallery.previews.insert(id.into(), json!({
                "id":id,"outcome":"update","target":target,
                "proposal":{"id":id,"expected":{"revision":"1.0.0"},"target":target}
            }));
        }
        section.pass(vec![]);
        section.click("Built-in");
        assert!(section.has("Update all (2)"));
        assert!(!section.has("other details"));
        section.gallery.checking = true;
        section.click("Update all (2)");
        assert!(section.actions.is_empty());
        section.gallery.checking = false;
        section.click("Update all (2)");
        assert!(matches!(section.actions.as_slice(), [PluginAction::UpdateAll]));
        section.gallery.updates = ["paseo-alias".into(), "other".into()].into();
        section.gallery.update_total = 2;
        section.pass(vec![]);
        assert!(section.has("Updating 1 of 2"));
        assert!(section.has("Updating"));
        assert!(!section.has("Update all (2)"));
        section.gallery.updates.pop_front();
        section.pass(vec![]);
        assert!(section.has("Updating 2 of 2"));
        assert!(!section.has("Updating"));
        assert!(section.right <= 330.5);
    }

    #[test]
    fn compiling_plugin_respects_motion_and_stops_animating_on_completion() {
        use crate::{motion, ui::widgets::take_animated};
        let mut section = Section::with_settings(AppConfig::default(), vec![alias()], 330.0);
        let id = "paseo-alias";
        let missing = Path::new(file!()).join("no-client");
        section.aot.start_compile(id.into(), missing.clone(), section.ctx.clone()).unwrap();
        assert!(section.aot.start_compile(id.into(), missing, section.ctx.clone()).is_err());
        assert_eq!(section.aot.compiling(), 1);
        section.click("Alias details");
        for on in [true, false, true] {
            motion::tick(section.time, on);
            take_animated();
            section.pass(vec![]);
            assert!(section.has("Compiling"));
            assert!(section.has("Compiling 1 plugin"));
            assert!(section.has("Compiling the plugin’s UI"));
            assert_eq!(take_animated(), on);
            assert!(section.right <= 330.5, "{}", section.right);
        }
        let start = crate::time::Instant::now();
        while section.aot.poll_compiles(true).is_empty() {
            assert!(start.elapsed().as_secs() < 5, "missing client check did not finish");
            std::thread::yield_now();
        }
        assert_eq!(section.aot.compiling(), 0);
        assert!(matches!(section.aot.status(id), AotLoadStatus::Failed(_)));
        section.pass(vec![]);
        assert!(!section.controls.iter().any(|(name, _)| name.starts_with("Compiling")));
        assert!(!take_animated());
    }

    #[test]
    fn filters_and_details_fit_all_six_palettes() {
        use crate::theme::ThemeKind::*;
        for theme in [Light, PaseoDark, VistaAero, LiquidGlass, Windows2000, WinXp] {
            let mut section = Section::with_settings(AppConfig::default(), vec![alias()], 330.);
            section.theme = theme;
            section.pass(vec![]);
            section.click("Installed");
            assert!(!section.has("YOLO mode"));
            section.click("Alias details");
            assert!(section.has("Disable"));
            assert!(section.right <= 330.5, "{theme:?} {}", section.right);
            section.click("Built-in");
            assert!(section.has("YOLO mode"));
        }
    }

    #[test]
    fn drawer_opens_and_closes_the_preview() {
        let mut section = Section::new();
        section.click("Alias details");
        section.click("Enlarge Alias preview");
        assert!(section.has("Close preview"));
        section.click("Close preview");
        assert!(!section.has("Close preview"));
        assert!(section.has("No UI"));
    }

    #[test]
    fn repository_form_selects_the_active_workspace_without_installing() {
        let mut section = Section::new();
        section.click("Add from repo / folder");
        section.click("Active workspace");
        assert!(section.has("/work/gust"));
        assert!(section.actions.is_empty());
        section.click("Close repository");
        assert!(!section.has("/work/gust"));
        section.connected = false;
        section.pass(vec![]);
        assert!(!section.has("Add from repo / folder"));
    }

    #[test]
    fn plugin_registry_install_requires_confirmation() {
        let mut section = Section::new();
        section.gallery.listings = Some(serde_json::from_value(serde_json::json!([{
            "id": "studio/tool", "name": "Build tool", "categories": ["automation"],
            "author": {"github":"studio", "name":"Pat"}
        }])).unwrap());
        section.click("Discover");
        section.click("Install");
        assert!(section.actions.is_empty());
        section.click("Cancel");
        assert!(section.actions.is_empty());
        section.click("Install");
        section.click("Trust and install");
        assert!(matches!(section.actions.as_slice(), [PluginAction::Install(id)] if id == "studio/tool"));
        section.gallery.installing = Some("studio/tool".into());
        section.pass(vec![]);
        assert!(section.has("Installing"));
        assert!(!section.has("Compiling"));
    }

    impl Section {
        fn new() -> Self {
            Self::with_settings(AppConfig::default(), vec![alias()], 660.0)
        }

        fn with_settings(config: AppConfig, plugins: Vec<PluginListItem>, width: f32) -> Self {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut section = Self {
                ctx,
                aot: Default::default(),
                gallery: Default::default(),
                plugins,
                config,
                width,
                right: 0.0,
                controls: Vec::new(),
                actions: Vec::new(),
                changed: false,
                time: 0.0,
                updates: true,
                connected: true,
                theme: crate::theme::ThemeKind::Light,
            };
            section.pass(Vec::new());
            section
        }

        fn pass(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(700.0, 2600.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let logs = HashMap::new();
            for plugin in self.plugins.iter().filter(|p| !p.path.is_empty()) {
                self.gallery.files.entries.entry(plugin.id.clone()).or_insert_with(||
                    crate::plugins::inspection::Local::read(&plugin.id, Path::new(&plugin.path), None));
            }
            self.gallery.revision = Default::default();
            let view = PluginsView {
                connected: self.connected,
                manager_install: None,
                repo_host: self.connected.then_some("local"),
                workspace_folder: Some("/work/gust"),
                gallery: &self.gallery,
                features: crate::protocol::ServerFeatures {
                    plugin_registry: true,
                    plugin_source_installation: true,
                    plugin_source_updates: self.updates,
                    ..Default::default()
                },
                plugins: &self.plugins,
                catalog: &[],
                logs: &logs,
                aot: &self.aot,
            };
            let mut action = SettingsAction::default();
            let mut output = self.ctx.run_ui(input, |ui| {
                ui.set_width(self.width);
                ui.spacing_mut().item_spacing.y = 0.0;
                let p = Palette::for_theme(self.theme);
                show(ui, &mut self.config, &p, view, &mut action);
                self.right = ui.min_rect().width();
            });
            let update = output.platform_output.accesskit_update.take().expect("accessible names");
            output.drop_without_applying_deltas();
            let named = |(_, node): &(_, egui::accesskit::Node)| {
                let at = node.bounds()?;
                let center = Pos2::new((at.x0 + at.x1) as f32, (at.y0 + at.y1) as f32) * 0.5;
                Some((node.label().or(node.value())?.to_owned(), center))
            };
            self.controls = update.nodes.iter().filter_map(named).collect();
            self.actions.extend(action.plugin_action);
            self.changed |= action.config_changed;
        }

        /// What the switch on the Experimental page does.
        fn switch_compiled_plugins(&mut self) {
            self.config.experimental_aot_plugins ^= true;
            self.pass(Vec::new());
        }

        fn has(&self, name: &str) -> bool {
            self.controls.iter().any(|(control, _)| control == name)
        }

        fn top(&self, name: &str) -> f32 {
            self.controls.iter().find(|(control, _)| control == name).expect(name).1.y
        }

        fn click(&mut self, name: &str) {
            // The topmost one is in the plugin row.
            let named = self.controls.iter().filter(|(control, _)| control == name);
            let pos = named.map(|(_, at)| *at).min_by(|a, b| a.y.total_cmp(&b.y));
            let pos = pos.unwrap_or_else(|| panic!("no {name} in {:?}", self.controls));
            // Long enough after the last click that the two are no double click.
            self.time += 1.0;
            self.pass(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.pass(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            for _ in 0..2 {
                self.pass(Vec::new());
            }
        }
    }

    #[test]
    fn plugins_are_not_counted_as_none_without_a_connection() {
        let mut section = Section::with_settings(AppConfig::default(), Vec::new(), 660.0);
        assert!(section.has("0 installed, 0 enabled"));
        section.click("Installed");
        assert!(section.has("This daemon has no plugins."));
        section.connected = false;
        section.pass(Vec::new());
        assert!(section.has(UNKNOWN));
        assert!(!section.has("0 installed, 0 enabled") && !section.has("This daemon has no plugins."));
        section.plugins = vec![alias()];
        section.pass(Vec::new());
        assert!(!section.has(UNKNOWN), "the plugins of the last connection stay listed");
    }

    #[test]
    fn a_plugin_is_listed_once_and_its_details_pick_its_ui() {
        let mut section = Section::new();
        let switches = section.controls.iter().filter(|(name, _)| name == "Alias").count();
        assert_eq!(switches, 1);
        section.click("Alias details");
        section.click("No UI");
        assert_eq!(section.config.plugin_ui_mode("paseo-alias"), PluginUiMode::Off);
        assert!(section.changed && section.actions.is_empty());
        section.click("Alias details");
        assert!(!section.has("No UI"), "a second click closes the details");
    }

    #[test]
    fn the_pages_of_the_app_are_listed_with_a_switch() {
        let mut section = Section::new();
        for (id, name) in [
            ("hexu-ui-skills", "Skills"),
            ("hexu-ui-schedules", "Schedules"),
            ("hexu-ui-agent-graph", "Agent graph"),
            ("hexu-ui-agent-arena", "Agent Arena"),
            ("hive", "Hive"),
            ("hexu-ui-resources", "Resources"),
            ("hexu-ui-map", "Map"),
            ("hexu-ui-sweep", "Sweep"),
            ("hexu-ui-import-sessions", "Import sessions"),
            ("hexu-ui-bug-reports", "Bug reports"),
            ("paseo-statistics", "Statistics"),
        ] {
            section.changed = false;
            section.click(name);
            assert!(section.changed && !section.config.builtin_plugin_uis.uses_builtin_for(id), "{id}");
            let json = serde_json::to_string(&section.config).unwrap();
            let saved: AppConfig = serde_json::from_str(&json).unwrap();
            assert!(!saved.builtin_plugin_uis.uses_builtin_for(id), "{id} is on after a restart");
            section.click(name);
            assert!(section.config.builtin_plugin_uis.uses_builtin_for(id), "{id}");
        }
    }

    #[test]
    fn plugin_controls_stay_independent_after_settings_reload() {
        let id = "paseo-alias";
        // Plugin details collapse after restart.
        let reload = |section: &Section| {
            let json = serde_json::to_string(&section.config).unwrap();
            let config = serde_json::from_str(&json).unwrap();
            let mut section = Section::with_settings(config, section.plugins.clone(), 660.0);
            section.click("Alias details");
            section
        };

        let mut section = Section::new();
        section.config.settings_level = crate::config::SettingsLevel::Experimental;
        let plugin_dir =
            std::env::temp_dir().join(format!("hexu-ui-settings-plugin-{}", std::process::id()));
        std::fs::create_dir_all(&plugin_dir).unwrap();
        std::fs::write(plugin_dir.join("index.client.ts"), "").unwrap();
        section.plugins[0].path = plugin_dir.to_str().unwrap().into();
        section.pass(Vec::new());

        section.switch_compiled_plugins();
        let mut section = reload(&section);
        assert!(section.config.experimental_aot_plugins);
        assert!(section.config.builtin_plugin_uis.uses_builtin_for(id));

        section.click("Plugin UI");
        let mut section = reload(&section);
        assert!(section.config.uses_compiled_plugin_ui(id));

        section.switch_compiled_plugins();
        let mut section = reload(&section);
        assert!(!section.config.experimental_aot_plugins);
        assert!(!section.config.uses_compiled_plugin_ui(id));
        assert!(!section.config.builtin_plugin_uis.uses_builtin_for(id));

        section.click("Turn on");
        assert!(!section.has("Turn on"));
        section.click("No UI");
        let mut section = reload(&section);
        assert!(section.config.experimental_aot_plugins);
        assert!(!section.config.uses_compiled_plugin_ui(id));
        assert!(!section.config.builtin_plugin_uis.uses_builtin_for(id));

        section.click("Alias");
        assert!(matches!(
            &section.actions[..],
            [PluginAction::SetEnabled(plugin_id, false)] if plugin_id == id
        ));
        assert!(!section.changed);
        section.plugins[0].enabled = false;
        section.plugins[0].status = "disabled".into();
        let mut section = reload(&section);
        section.click("Alias");
        assert!(matches!(
            &section.actions[..],
            [PluginAction::SetEnabled(plugin_id, true)] if plugin_id == id
        ));
        assert!(!section.changed);

        section.click("Built-in UI");
        section.switch_compiled_plugins();
        let section = reload(&section);
        std::fs::remove_file(plugin_dir.join("index.client.ts")).unwrap();
        std::fs::remove_dir(plugin_dir).unwrap();
        assert!(!section.config.experimental_aot_plugins);
        assert!(section.config.builtin_plugin_uis.uses_builtin_for(id));
    }

    #[test]
    fn a_plugin_is_removed_only_after_a_question() {
        let mut section = Section::new();
        section.click("Alias details");
        section.click("Remove");
        assert!(section.actions.is_empty(), "{:?}", section.actions);
        section.click("Keep");
        assert!(section.actions.is_empty(), "{:?}", section.actions);
        section.click("Remove");
        section.click("Remove");
        assert!(matches!(&section.actions[..], [PluginAction::Remove(id)] if id == "paseo-alias"));
    }

    #[test]
    fn a_required_plugin_has_neither_a_switch_nor_a_remove_button() {
        let plugin = PluginListItem { required: Some(true), ..alias() };
        let mut section = Section::with_settings(AppConfig::default(), vec![plugin], 660.0);
        section.click("Alias details");
        assert!(section.has("Restart"));
        assert!(!section.has("Alias") && !section.has("Remove"));
    }

    #[test]
    fn a_starting_plugin_has_no_failure_or_restart_prompt() {
        let starting = PluginListItem {
            status: "failed".into(),
            error: Some("Plugin is still starting".into()),
            ..alias()
        };
        assert!(is_starting(&starting));
        assert!(failure(&starting).is_none());
        let mut section = Section::with_settings(AppConfig::default(), vec![starting], 660.0);
        assert!(!section.has("Restart"));
        assert!(!section.has("Show the log"));
        section.click("Alias details");
        assert!(!section.has("Restart"));
        assert!(section.has("Show the log"));
    }

    #[test]
    fn a_failed_plugin_comes_first_with_its_way_out() {
        let failed = PluginListItem {
            id: "team-board".into(),
            enabled: true,
            status: "failed".into(),
            error: Some("Cannot find module".into()),
            ..Default::default()
        };
        let mut section = Section::with_settings(AppConfig::default(), vec![alias(), failed], 660.0);
        assert!(section.top("team-board details") < section.top("Alias details"));
        section.click("Restart");
        section.click("Show the log");
        assert!(matches!(
            &section.actions[..],
            [PluginAction::Reload(a), PluginAction::FetchLogs(b)] if a == "team-board" && a == b
        ));
        assert!(section.has("Close the log"));
    }

    #[test]
    fn a_page_opens_from_its_plugin_while_that_runs() {
        let mut section = Section::new();
        section.click("Alias details");
        section.click("Open");
        assert!(matches!(&section.actions[..], [PluginAction::OpenPage(ActiveView::Aliases)]));
        section.plugins[0].enabled = false;
        section.pass(Vec::new());
        assert!(!section.has("Open"));
    }

    #[test]
    fn a_ui_without_a_plugin_has_a_switch_in_the_app() {
        let mut section = Section::new();
        section.click("YOLO mode");
        assert_eq!(section.config.plugin_ui_mode("paseo-yolo"), PluginUiMode::Off);
        section.click("YOLO mode");
        assert_eq!(section.config.plugin_ui_mode("paseo-yolo"), PluginUiMode::BuiltIn);
        assert!(section.changed && section.actions.is_empty());
    }

    #[test]
    fn an_unnamed_plugin_goes_by_the_name_of_its_built_in_ui() {
        let plugin = PluginListItem { name: None, ..alias() };
        let section = Section::with_settings(AppConfig::default(), vec![plugin], 660.0);
        assert!(section.has("Aliases details"), "{:?}", section.controls);
    }

    #[test]
    fn the_descriptions_of_all_plugins_end_alike() {
        for (given, shown) in [
            ("Dark schemes and 3D controls", "Dark schemes and 3D controls."),
            ("Ends stuck subagents.", "Ends stuck subagents."),
            ("Cloud agents (beta)", "Cloud agents (beta)."),
            ("Ready?", "Ready?"),
        ] {
            let plugin = PluginListItem { description: Some(given.into()), ..alias() };
            assert_eq!(Entry::installed(&plugin).summary(&Shown::default()), shown);
        }
        assert_eq!(with_period(String::new()), "");
    }

    #[test]
    fn a_plugin_without_a_description_says_so() {
        let plugin = PluginListItem { id: "dark".into(), path: "/srv/plugins/dark".into(), ..alias() };
        let mut shown = Shown::default();
        assert_eq!(Entry::installed(&plugin).summary(&shown), "No description.");
        shown.adds = vec![(Some(Place::Page), "1 page".into()), (None, "2 themes".into())];
        assert_eq!(Entry::installed(&plugin).summary(&shown), "1 page, 2 themes");
    }

    #[test]
    fn open_details_stay_inside_a_narrow_column() {
        let failed = PluginListItem {
            path: "/srv/plugins/a-folder-with-a-long-name/another-one-with-a-long-name/checkout".into(),
            status: "failed".into(),
            error: Some("/srv/plugins/a-folder-with-a-long-name/".repeat(6)),
            ..alias()
        };
        for width in [330.0, 460.0, 660.0] {
            let plugins = vec![failed.clone()];
            let mut section = Section::with_settings(AppConfig::default(), plugins, width);
            section.click("Alias details");
            section.click("Show the log");
            section.click("Remove");
            assert!(section.right <= width + 0.5, "{} in {width}", section.right);
        }
    }

    #[test]
    fn plugin_log_viewer_caches_layout_and_virtualizes_visible_lines() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::Light);
        let entries: Vec<PluginLogEntry> = (0..200)
            .map(|i| PluginLogEntry {
                stream: if i % 10 == 0 { "stderr" } else { "stdout" }.into(),
                message: format!("Log line {i:03}: plugin event processed"),
            })
            .collect();
        let mut open = Open { logs: Some("demo".into()), ..Default::default() };
        let mut action = SettingsAction::default();
        LOG_LAYOUT_BUILDS.set(0);
        for _ in 0..2 {
            let output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(660.0, 400.0))),
                    ..Default::default()
                },
                |ui| {
                    ui.set_width(600.0);
                    show_log(ui, &p, "demo", Some(&entries), &mut open, &mut action);
                },
            );
            output.drop_without_applying_deltas();
        }
        assert_eq!(LOG_LAYOUT_BUILDS.get(), 1, "unchanged log entries must hit cache");
        let drawn = LOG_VISIBLE_ROWS_DRAWN.get();
        assert!(drawn > 0 && drawn < 40, "expected bounded visible log lines, got {drawn}");
    }
}
