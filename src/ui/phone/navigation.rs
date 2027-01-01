use crate::icons::Icon;
use crate::state::{ActiveView, AppState, ConnectionState, ExplorerTab};
use egui::Context;
pub(in crate::ui) use hexu_navigation_api::{Action, DestinationId, View};
use hexu_navigation_api::{Availability, Explorer, NavigationCatalog, NavigationScope};

use super::{super::command_center, tools};

fn active_view(view: View) -> ActiveView {
    match view {
        View::Conversation => ActiveView::Conversation,
        View::NewWorkspace => ActiveView::NewWorkspace,
        View::Tasks => ActiveView::Tasks,
        View::Schedules => ActiveView::Schedules,
        View::Processes => ActiveView::Processes,
        View::Skills => ActiveView::Skills,
        View::Subscriptions => ActiveView::Subscriptions,
        View::Aliases => ActiveView::Aliases,
        View::Cleanup => ActiveView::Cleanup,
        View::Yolo => ActiveView::Yolo,
        View::AotPlugin => ActiveView::AotPlugin,
        View::Settings => ActiveView::Settings,
        View::AgentGraph => ActiveView::AgentGraph,
        View::Arena => ActiveView::Arena,
        View::Spydr => ActiveView::Spydr,
        View::Terminal => ActiveView::Terminal,
        View::Browser => ActiveView::Browser,
        View::Cua => ActiveView::Cua,
        View::Statistics => ActiveView::Statistics,
        View::Map => ActiveView::Map,
        View::Sweep => ActiveView::Sweep,
        View::ImportSessions => ActiveView::ImportSessions,
        View::BugReports => ActiveView::BugReports,
        View::VisualAsk => ActiveView::VisualAsk,
    }
}

fn explorer_tab(tab: Explorer) -> ExplorerTab {
    match tab {
        Explorer::Files => ExplorerTab::Files,
        Explorer::Changes => ExplorerTab::Changes,
        Explorer::Tasks => ExplorerTab::Tasks,
        Explorer::Disk => ExplorerTab::Disk,
        Explorer::Processes => ExplorerTab::Processes,
        Explorer::Subagents => ExplorerTab::Subagents,
        Explorer::Board => ExplorerTab::Board,
        Explorer::Sandbox => ExplorerTab::Sortie,
        Explorer::Cua => ExplorerTab::Cua,
        Explorer::Memory => ExplorerTab::Memory,
    }
}

pub(super) fn explorer_title(tab: ExplorerTab) -> &'static str {
    // Titles and labels come from the same selected catalog as tool rows.
    crate::connection::navigation_catalog().ok()
        .and_then(|catalog| catalog.destinations().iter().find(|destination| {
            matches!(destination.id, DestinationId::Explorer(candidate) if explorer_tab(candidate) == tab)
        }))
        .map_or("Explorer", |destination| destination.label)
}

pub(super) fn icon(id: DestinationId) -> Icon {
    match id {
        DestinationId::View(view) => command_center::phone_view_icon(active_view(view)),
        DestinationId::Explorer(tab) => command_center::phone_explorer_icon(explorer_tab(tab)),
        DestinationId::Action(action) => match action {
            Action::Workspaces => Icon::FolderOpen,
            Action::CommandPalette => Icon::Keyboard,
            Action::TabSwitcher => Icon::Columns2,
            Action::AddProject => Icon::FolderPlus,
            Action::Overview => Icon::PanelRight,
            Action::Help => Icon::CircleQuestionMark,
            Action::Search => Icon::Search,
            Action::Connection => Icon::Plug,
        },
    }
}

pub(super) fn scopes(state: &AppState) -> NavigationScope {
    NavigationScope {
        connected: matches!(state.connection, ConnectionState::Connected(_)),
        has_workspace: state
            .selected_workspace_id
            .as_ref()
            .is_some_and(|id| state.workspaces.contains_key(id)),
        has_agent: state
            .selected_agent_id
            .as_ref()
            .is_some_and(|id| state.agents.contains_key(id)),
        supported: true,
    }
}

pub(super) fn screens(
    state: &AppState,
) -> impl Iterator<Item = (&str, &crate::plugin_aot::AotPluginScreen, Icon)> {
    state
        .aot_plugins
        .loaded_outputs()
        .filter(|(plugin, _)| state.lists_compiled(plugin))
        .flat_map(|(plugin, output)| {
            let icon = output.nav_icon();
            output
                .screens
                .iter()
                .map(move |screen| (plugin, screen, icon))
        })
}

pub(super) fn availability(
    catalog: &dyn NavigationCatalog,
    state: &AppState,
    id: DestinationId,
    scope: NavigationScope,
) -> Availability {
    let supported = match id {
        DestinationId::View(View::Terminal) => cfg!(hexu_ui_ghostty),
        DestinationId::View(View::Browser) => true,
        DestinationId::View(View::Cua) => state.cua_available(),
        DestinationId::View(View::AotPlugin) => screens(state).next().is_some(),
        DestinationId::View(view) => command_center::phone_view_available(state, active_view(view)),
        DestinationId::Explorer(tab) => {
            command_center::phone_explorer_available(state, explorer_tab(tab))
        }
        DestinationId::Action(Action::TabSwitcher) => {
            state.workspace_tab_count_up_to_two() != 0 || special_tabs(state).next().is_some()
        }
        DestinationId::Action(_) => true,
    };
    catalog.availability(id, NavigationScope { supported, ..scope })
}

pub(super) fn special_tabs(state: &AppState) -> impl Iterator<Item = View> {
    [
        (
            View::Terminal,
            cfg!(hexu_ui_ghostty) && state.tab_terminals().next().is_some(),
        ),
        (
            View::Browser,
            state.active_view == ActiveView::Browser || !state.browser.tabs.is_empty(),
        ),
        (View::Cua, state.cua_page_open()),
        (View::Spydr, state.has_spydr_tab()),
    ]
    .into_iter()
    .filter_map(|(view, open)| open.then_some(view))
}

pub(super) fn unavailable(id: DestinationId, availability: Availability) -> Option<&'static str> {
    match availability {
        Availability::Available => None,
        Availability::NeedsConnection => Some("Connect to a daemon first"),
        Availability::NeedsWorkspace => Some("Select a workspace first"),
        Availability::NeedsAgent => Some("Open an agent first"),
        Availability::Unsupported => Some(match id {
            DestinationId::View(View::Terminal) => "This build has no terminal renderer",
            DestinationId::View(View::Browser) => "Browser service unavailable",
            DestinationId::View(View::AotPlugin) => "No enabled plugin pages",
            DestinationId::Explorer(Explorer::Subagents) => "No subagents for this conversation",
            DestinationId::Explorer(Explorer::Sandbox) => "No sandbox provider available",
            DestinationId::Action(Action::TabSwitcher) => "No tabs open in this workspace",
            _ => "Feature disabled or unavailable",
        }),
    }
}

pub(in crate::ui) fn view_route(view: ActiveView) -> Option<DestinationId> {
    crate::connection::navigation_catalog().ok()?.destinations().iter().find_map(|destination| {
        matches!(destination.id, DestinationId::View(candidate) if active_view(candidate) == view)
            .then_some(destination.id)
    })
}

pub(in crate::ui) fn explorer_route(tab: ExplorerTab) -> Option<DestinationId> {
    crate::connection::navigation_catalog().ok()?.destinations().iter().find_map(|destination| {
        matches!(destination.id, DestinationId::Explorer(candidate) if explorer_tab(candidate) == tab)
            .then_some(destination.id)
    })
}

/// Check at the point of use, since the selected host and workspace can change while Tools is open.
pub(in crate::ui) fn activate(ctx: &Context, state: &mut AppState, id: DestinationId) {
    let Ok(catalog) = crate::connection::navigation_catalog() else {
        return;
    };
    if let Some(reason) = unavailable(id, availability(catalog, state, id, scopes(state))) {
        state.show_toast(crate::toast::Toast::warning(reason));
        return;
    }
    match id {
        DestinationId::View(View::AotPlugin) => {
            let selection = screens(state)
                .next()
                .map(|(id, screen, _)| (id.to_owned(), screen.id.clone()));
            if let Some((plugin, screen)) = selection {
                open_screen(state, plugin, screen);
            }
        }
        DestinationId::View(view) => {
            content(state);
            command_center::open_phone_view(ctx, state, active_view(view));
        }
        DestinationId::Explorer(tab) => {
            state.show_left_sidebar = false;
            command_center::open_phone_explorer(ctx, state, explorer_tab(tab));
        }
        DestinationId::Action(action) => match action {
            Action::Workspaces => {
                state.show_left_sidebar = true;
                state.show_right_explorer = false;
                state.focus_mode = false;
            }
            Action::CommandPalette => command_center::open_phone_palette(ctx, state),
            Action::TabSwitcher => tools::open_tabs(ctx),
            Action::AddProject => command_center::phone_add_project(ctx, state),
            Action::Overview => tools::open_overview(ctx),
            Action::Help => command_center::phone_help(ctx, state),
            Action::Search => {
                content(state);
                command_center::phone_find(ctx, state);
            }
            Action::Connection => {
                #[cfg(any(target_os = "ios", target_os = "android"))]
                crate::mobile::show_connection();
            }
        },
    }
    ctx.request_discard("open phone destination");
}

pub(super) fn open_screen(state: &mut AppState, plugin: String, screen: String) {
    content(state);
    state.open_aot_screen(plugin, screen);
}

pub(super) fn open_tab(state: &mut AppState, id: String) {
    content(state);
    state.select_agent(id);
}

pub(in crate::ui) fn content(state: &mut AppState) {
    state.show_right_explorer = false;
    state.show_left_sidebar = false;
    state.focus_mode = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_plugin_destination_maps_to_a_real_host_route() {
        let catalog = crate::connection::navigation_catalog().unwrap();
        let mut views = Vec::new();
        let mut tabs = Vec::new();
        let mut actions = Vec::new();
        for destination in catalog.destinations() {
            match destination.id {
                DestinationId::View(view) => views.push(active_view(view)),
                DestinationId::Explorer(tab) => tabs.push(explorer_tab(tab)),
                DestinationId::Action(action) => actions.push(action),
            }
            let _ = icon(destination.id);
        }
        assert_eq!(views.len(), ActiveView::ALL.len());
        for view in ActiveView::ALL {
            assert!(views.contains(&view), "{view:?}");
        }
        let all_tabs = [
            ExplorerTab::Files,
            ExplorerTab::Changes,
            ExplorerTab::Tasks,
            ExplorerTab::Disk,
            ExplorerTab::Processes,
            ExplorerTab::Subagents,
            ExplorerTab::Board,
            ExplorerTab::Sortie,
            ExplorerTab::Cua,
            ExplorerTab::Memory,
        ];
        assert_eq!(tabs.len(), all_tabs.len());
        assert!(all_tabs.iter().all(|tab| tabs.contains(tab)));
        assert_eq!(actions.len(), 8);
    }
}
