//! The tabs, groups and splits of each daemon, kept while the window shows another one.

use crate::connection::Connection;
use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::state::{AppState, OnAgents, WorkspacePanel};
use crate::tabs_layout::{SplitLayout, TabGroupsState};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Rank and pin timestamp by workspace ID. A new pin starts without a rank.
pub(crate) type PinnedWorkspaceOrder = BTreeMap<String, (usize, Option<String>)>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostLayout {
    pub tabs: Vec<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty", rename = "hiveTabs")]
    pub spydr_tabs: BTreeSet<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) pinned_workspace_order: crate::host_layout::PinnedWorkspaceOrder,
    pub tab_order: BTreeMap<String, Vec<String>>,
    /// Sorted, so that an unchanged session is not written again.
    pub closed_tabs: Vec<String>,
    pub tab_groups: TabGroupsState,
    pub split_layout: Option<SplitLayout>,
    pub workspace_panels: BTreeMap<String, WorkspacePanel>,
    pub selected: Option<String>,
    pub selected_workspace: Option<String>,
}

impl HostLayout {
    pub fn is_blank(&self) -> bool {
        self.tabs.is_empty()
            && self.spydr_tabs.is_empty()
            && self.pinned_workspace_order.is_empty()
            && self.closed_tabs.is_empty()
            && self.tab_groups.groups.is_empty()
            && self.tab_groups.pinned_tabs().is_empty()
            && self.split_layout.is_none()
            && self.selected.is_none()
            && self.selected_workspace.is_none()
    }
}

/// Whether the address may be written to disk. That of a relay may hold a secret.
fn rememberable(url: &str) -> bool {
    crate::client::check_address(url) != Ok(crate::client::Address::Secret)
}

/// Names a daemon. The addresses of this machine (`localhost`, `127.0.0.1`, `::1`) count as one,
/// and an address that may hold a secret is hashed.
pub fn host_key(url: &str) -> String {
    match Connection::parse(url) {
        Ok(target) if target.rememberable() => {
            let mut address = target.url;
            if crate::local_diff::is_local_daemon(url) {
                let _ = address.set_host(Some("localhost"));
            }
            address.into()
        }
        _ => format!("{:016x}", fnv_bytes(FNV_OFFSET, url.trim().as_bytes())),
    }
}

impl AppState {
    fn layout(&self) -> HostLayout {
        let mut closed_tabs: Vec<String> = self.closed_tabs.iter().cloned().collect();
        closed_tabs.sort_unstable();
        HostLayout {
            tabs: self.open_tabs.clone(),
            spydr_tabs: self.spydr_tabs.clone(),
            pinned_workspace_order: self.pinned_workspace_order.clone(),
            tab_order: self.tab_order.clone(),
            closed_tabs,
            tab_groups: self.tab_groups.clone(),
            split_layout: self.split_layout.clone(),
            workspace_panels: self.workspace_panels.clone(),
            selected: self.selected_agent_id.clone(),
            selected_workspace: self.selected_workspace_id.clone(),
        }
    }

    /// Keeps the layout of the shown daemon. Call it before `clear_host_state`.
    pub fn keep_layout(&mut self) {
        let layout = self.layout();
        if !layout.is_blank() {
            self.host_layouts.insert(host_key(&self.daemon_url), layout);
        }
    }

    /// Puts back the layout that was kept for `daemon_url`. The agents that are gone leave it when
    /// the daemon has listed its agents.
    pub fn restore_layout(&mut self) {
        let Some(layout) = self.host_layouts.remove(&host_key(&self.daemon_url)) else {
            return;
        };
        self.open_tabs = layout.tabs;
        self.spydr_tabs = layout.spydr_tabs;
        self.pinned_workspace_order = layout.pinned_workspace_order;
        self.tab_order = layout.tab_order;
        self.closed_tabs = layout.closed_tabs.into_iter().collect();
        self.tab_groups = layout.tab_groups;
        self.split_layout = layout.split_layout;
        self.workspace_panels = layout.workspace_panels;
        self.selected_agent_id = layout.selected;
        self.selected_workspace_id = layout.selected_workspace;
        self.on_agents = OnAgents::RestoreView;
    }

    /// The daemon that the next start opens, its layout, and the layouts of the others.
    pub fn layouts_to_save(&self) -> (String, HostLayout, BTreeMap<String, HostLayout>) {
        let mut others = self.host_layouts.clone();
        let shown = self.layout();
        if rememberable(&self.daemon_url) {
            return (self.daemon_url.clone(), shown, others);
        }
        let url = self.config.daemon_url.clone();
        let next = others.remove(&host_key(&url)).unwrap_or_default();
        if !shown.is_blank() {
            others.insert(host_key(&self.daemon_url), shown);
        }
        (url, next, others)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use crate::config::AppConfig;
    use crate::protocol::AgentSnapshot;
    use crate::theme::ThemeKind;

    const LOCAL: &str = "ws://127.0.0.1:1/ws";
    const OTHER: &str = "ws://other:1/ws";

    fn agents(ids: &[&str]) -> DaemonEvent {
        let agent = |id: &&str| (AgentSnapshot { id: (*id).into(), ..Default::default() }, None);
        DaemonEvent::AgentsSnapshot(ids.iter().map(agent).collect())
    }

    #[test]
    fn a_daemon_has_one_key_for_its_local_addresses() {
        assert_eq!(host_key(LOCAL), host_key("ws://localhost:1/ws"));
        assert_eq!(host_key(LOCAL), host_key("ws://[::1]:1/ws"));
        assert_ne!(host_key(LOCAL), host_key("ws://localhost:2/ws"));
        assert_ne!(host_key(LOCAL), host_key(OTHER));
        let relay = "wss://relay.example/ws?serverId=srv&secret=hidden";
        assert!(!host_key(relay).contains("hidden"));
        assert_ne!(host_key(relay), host_key("wss://relay.example/ws?serverId=two&secret=hidden"));
    }

    #[test]
    fn tab_groups_survive_a_change_of_the_daemon() {
        let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            LOCAL.into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            AppConfig::default(),
        );
        events.send(agents(&["a", "b", "c"])).unwrap();
        state.drain_daemon_events(&ctx);
        state.open_tabs = ["a", "b", "c"].map(String::from).to_vec();
        state.selected_agent_id = Some("a".into());
        state.composer_text = "for a".into();
        let group = state.tab_groups.create_group(Some("a".into()), Some("Review".into()));
        state.tab_groups.add_tab("b", &group);
        state.tab_groups.add_tab("c", &group);
        let members = |state: &AppState| {
            let group = state.tab_groups.group_of("a");
            group.map(|group| (group.name.clone(), group.members.join(" ")))
        };
        let whole = Some(("Review".to_owned(), "a b c".to_owned()));

        // The other address of the same daemon.
        state.connect_to("ws://localhost:1/ws".into(), None);
        assert_eq!(members(&state), whole);
        assert_eq!(state.composer_text, "for a");

        // Another daemon starts without them, and without the text for the agent.
        state.connect_to(OTHER.into(), None);
        assert!(state.open_tabs.is_empty() && state.tab_groups.groups.is_empty());
        assert_eq!(state.composer_text, "");
        events.send(DaemonEvent::Connecting { url: OTHER.into() }).unwrap();
        state.drain_daemon_events(&ctx);

        // The list of the daemon that was left arrives late, and does not empty the groups.
        state.connect_to(LOCAL.into(), None);
        events.send(agents(&["x"])).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(state.agents.is_empty());
        assert_eq!(members(&state), whole);

        events.send(DaemonEvent::Connecting { url: LOCAL.into() }).unwrap();
        events.send(agents(&["a", "b"])).unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(members(&state), Some(("Review".into(), "a b".into())));
        assert_eq!(state.open_tabs, ["a", "b"]);
        assert_eq!(state.selected_agent_id.as_deref(), Some("a"));
        assert_eq!(state.composer_text, "for a");
    }
}
