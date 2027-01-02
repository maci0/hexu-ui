mod builtin;
use super::*;
use crate::browser::{self, BrowserCommand};
use crate::port_forward::{PortForwardDirection, PortForwardStatus};
use std::borrow::Cow;
use std::sync::LazyLock;

type Reply = Result<Value, &'static str>;

fn field<'a>(p: &'a Value, key: &str) -> Result<&'a str, &'static str> {
    p[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or("Missing action parameter.")
}

fn timeline_row(p: &Value, key: &str) -> Result<u64, &'static str> {
    field(p, key)?.parse().map_err(|_| "Invalid timeline row ID.")
}

pub(super) fn web_url(p: &Value) -> Result<String, &'static str> {
    let raw = field(p, "url")?;
    let parsed = url::Url::parse(raw).map_err(|_| "Invalid web address.")?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || raw.contains(['\\', ' '])
        || raw.chars().any(char::is_control)
        || !raw
            .split_once("://")
            .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case(parsed.scheme()))
    {
        return Err("Only HTTP and HTTPS addresses without credentials are supported.");
    }
    browser::safe_web_url(raw).ok_or("Invalid web address.")
}

pub(super) fn open_web(ctx: &egui::Context, url: &str) -> Reply {
    let previous = browser::link_open_target(ctx);
    browser::set_link_open_target(ctx, LinkOpenTarget::BuiltInBrowser);
    let result = browser::open_link(ctx, url, None, false);
    browser::set_link_open_target(ctx, previous);
    result
        .map(|_| json!({}))
        .map_err(|_| "Could not open browser link.")
}

impl AppState {
    pub(super) fn surface_reply(&self, id: &str, result: Result<Value, &str>) {
        let result = match result {
            Ok(data) => json!({"ok":true,"message":"hexu accepted the request.","data":data}),
            Err(message) => json!({"ok":false,"message":message}),
        };
        self.send_surface_reply(id, result);
    }

    pub(super) fn microvm_preview_reply(&self, id: &str, result: Result<Value, &str>) {
        match result {
            Ok(mut data) => {
                let required = data.as_object_mut().and_then(|obj| obj.remove("requiresConfirmation")).unwrap_or(json!(false));
                self.send_surface_reply(id, json!({
                    "ok": true, "dryRun": true, "requiresConfirmation": required,
                    "message": "hexu previewed the MicroVM request.", "data": data,
                }));
            }
            Err(reason) => self.surface_reply(id, Err(reason)),
        }
    }

    pub(super) fn send_surface_reply(&self, id: &str, result: Value) {
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: self.resolve_plugin_id(PLUGIN),
            method: "manager.ui.reply".into(),
            input: json!({"id":id,"result":result}),
        });
    }

    pub(super) fn apply_surface(&mut self, ctx: &egui::Context, request: &ManagerUiAction) -> bool {
        let p = &request.payload;
        let domain = p["domain"].as_str().unwrap_or_default();
        let action = p["action"].as_str().unwrap_or_default();
        if domain == "ui" {
            let result = match action {
                "active" => Ok(json!(active_ui::ActiveUiContext::capture(self))),
                "agent_selection" => Ok(active_ui::agent_selection(self, p)),
                _ => Err("Unknown UI inspection."),
            };
            let applied = result.is_ok();
            self.surface_reply(&request.id, result);
            return applied;
        }
        let guarded = matches!(
            (domain, action),
            ("resources", "stop_process" | "clean_scratch" | "compact_database" | "qos_restore"
                    | "set_auto_optimize" | "set_agent_priority" | "set_cpu_limit" | "set_disk_limit")
                | ("layout", "close_tab" | "close_other_tabs" | "close_tabs_left" | "close_tabs_right")
                | ("browser", "close")
                | ("ports", "forward" | "reverse" | "stop_forward")
                | ("views", "archive" | "arena_launch" | "arena_stop" | "board_post" | "memory_compress" | "dictation_start" | "sortie_stats" | "sortie_open" | "review_send" | "bug_triage_start")
                | ("subscriptions", "switch")
                | ("system", "switch_host" | "install_plugin" | "link_plugin" | "remove_plugin" | "enable_plugin" | "disable_plugin" | "reload_plugin")
        ) || (domain == "views" && action == "yolo_set" && p["enabled"] == true);
        let guarded = guarded || matches!(
            (domain, action),
            ("views", "board_reply" | "board_pin" | "board_unpin" | "board_delete")
                | ("subscriptions", "enable" | "disable" | "next_agent" | "clear_next_agent" | "clear_cooldown" | "refresh_usage")
        );
        let dry_run = p["dryRun"] == true;
        let organize = domain == "layout" && organization::supports(action);
        let result = if (dry_run && !organize && !matches!(domain, "microvm" | "plugins")) || (guarded && p["confirm"] != true)
            || ((guarded || domain == "resources") && p.get("dryRun").is_some_and(|v| v != false))
        {
            Err("Execution requires confirmation and dryRun off.")
        } else if p["workspaceId"]
            .as_str()
            .is_some_and(|id| !self.workspaces.contains_key(id))
            && !(domain == "builtin" && action == "undo_archive")
            && !(domain == "resources" && matches!(action, "summary" | "inspect"))
        {
            Err("Workspace unavailable in this window.")
        } else {
            match domain {
                "builtin" => self.manager_builtin(ctx, action, p, &request.id),
                "resources" => self.manager_resources(ctx, action, p),
                "layout" if organize => self.manager_organization(action, p),
                "layout" => self.manager_layout(ctx, action, p, &request.id),
                "browser" => self.manager_browser(ctx, action, p),
                "terminal" => self.manager_terminal(ctx, action, p),
                "ports" => self.manager_ports(ctx, action, p),
                "views" => self.manager_views(ctx, action, p, &request.id),
                "system" => self.manager_system(ctx, action, p, &request.id),
                "settings" => self.manager_settings(ctx, action, p, &request.id),
                "microvm" => self.manager_microvm(ctx, action, p, &request.id),
                "plugins" => self.manager_plugin_actions(ctx, action, p, &request.id),
                "subscriptions" => self.manager_accounts(action, p, &request.id),
                _ => Err("Unknown Manager domain."),
            }
        };
        let applied = result.is_ok();
        if applied && !dry_run && !matches!(domain, "settings" | "microvm" | "plugins")
            && !matches!(
                action,
                "list"
                    | "summary"
                    | "list_ports"
                    | "inspect"
                    | "skills"
                    | "plugins"
                    | "diagnostics"
                    | "hosts"
                    | "switch_host"
                    | "qos_log"
                    | "sortie_stats"
                    | "sortie_open"
                    | "review_turn"
                    | "timeline_inspect"
                    | "focus_sets"
                    | "usage_summary"
                    | "profiles"
                    | "sweep_list"
                    | "arena_inspect"
                    | "cases"
                    | "usage"
                    | "routing"
                    | "yolo_status"
            )
        {
            self.changes.everything();
            self.ping_manager_action(ctx, domain, p);
        }
        if dry_run && organize && let Ok(data) = result {
            self.send_surface_reply(&request.id, json!({
                "ok":true,"dryRun":true,"message":"hexu previewed the request.","data":data
            }));
            return true;
        }
        if !matches!(&result, Ok(Value::Null)) {
            if dry_run && domain == "microvm" {
                self.microvm_preview_reply(&request.id, result);
            } else {
                self.surface_reply(&request.id, result);
            }
        }
        applied
    }

    fn manager_select_workspace(&mut self, p: &Value) {
        if let Some(id) = p["workspaceId"].as_str()
            && self.selected_workspace_id.as_deref() != Some(id)
        {
            self.select_workspace(id.to_owned());
        }
    }

    fn manager_layout(
        &mut self,
        ctx: &egui::Context,
        action: &str,
        p: &Value,
        request_id: &str,
    ) -> Reply {
        if matches!(action, "split_right" | "split_down")
            && p["content"].as_str().unwrap_or("agent") == "agent"
            && let Some(id) = p["agentId"].as_str()
        {
            let axis = if action == "split_right" {
                SplitAxis::Horizontal
            } else {
                SplitAxis::Vertical
            };
            return self.manager_request_chat_split(id, p["workspaceId"].as_str(), axis, Some(request_id));
        }
        if matches!(
            action,
            "set_sidebar" | "set_explorer" | "set_focus_mode" | "set_window_state" | "zoom" | "broadcast"
        ) {
            return self.manager_layout_chrome(ctx, action, p);
        }
        if let Some(id) = p["agentId"].as_str()
            && matches!(action, "switch_tab" | "close_tab" | "pin_tab")
            && let Some(tab) = self.file_tabs.entries.iter_mut().find(|tab| tab.id == id)
        {
            match action {
                "switch_tab" => self.focus_file_tab(id),
                "close_tab" => self.close_file_tab(id),
                _ => {
                    tab.pinned = p["pinned"].as_bool().unwrap_or(!tab.pinned);
                    self.changes.everything();
                    return Ok(json!({"tabId": id, "pinned": tab.pinned}));
                }
            }
            return Ok(json!({"tabId": id}));
        }
        // Reading and grouping tabs leaves the user where they are. The other actions go to the workspace.
        let elsewhere = p["workspaceId"].as_str().filter(|id| {
            matches!(action, "list" | "group" | "ungroup" | "rename_group")
                && self.selected_workspace_id.as_deref() != Some(*id)
        });
        let tabs = if let Some(id) = elsewhere {
            self.tab_groups.visual_tabs(self.tab_ids_for_workspace(id, None))
        } else {
            self.manager_select_workspace(p);
            self.visual_workspace_tabs()
        };
        let tab = |id: &str| {
            tabs.iter()
                .find(|item| item.as_str() == id)
                .cloned()
                .ok_or("Unknown tab in this workspace.")
        };
        let group = p["groupId"].as_str();
        if group.is_some_and(|id| self.tab_groups.get(id).is_none()) {
            return Err("Unknown group.");
        }
        match action {
            "list" => {
                return Ok(json!({
                    "tabs": tabs,
                    "fileTabs": self.file_tabs.entries.iter().map(|tab| json!({
                        "id": tab.id, "title": tab.title(), "pinned": tab.pinned,
                    })).collect::<Vec<_>>(),
                    "activeFileTab": self.active_file_tab(),
                    "groupOrder": self.manager_group_order(&tabs),
                    "pinnedWorkspaces": self.manager_pinned_workspaces(self.pinned_workspace_ids()),
                    "groups": self.tab_groups.groups,
                    "layout": self.split_layout.as_ref().filter(|_| elsewhere.is_none()),
                    "vertical": self.config.tabs_on_left,
                    "active": self.selected_agent_id.as_ref().filter(|_| elsewhere.is_none())
                }));
            }
            "create_tab" => self.open_new_agent_in_workspace(self.selected_workspace_id.clone()),
            "switch_tab" => self.select_agent(tab(field(p, "agentId")?)?),
            "next_tab" => {
                crate::ui::tabs::step_tab(self, 1);
                return Ok(json!({ "active": self.selected_agent_id }));
            }
            "prev_tab" => {
                crate::ui::tabs::step_tab(self, -1);
                return Ok(json!({ "active": self.selected_agent_id }));
            }
            "pin_tab" => {
                let id = tab(field(p, "agentId")?)?;
                let currently = self.tab_groups.is_pinned(&id);
                let desired = p["pinned"].as_bool().unwrap_or(!currently);
                if desired != currently {
                    self.tab_groups.toggle_pin(&id);
                }
                return Ok(json!({ "agentId": id, "pinned": self.tab_groups.is_pinned(&id) }));
            }
            "close_tab" => self.close_tab(&tab(field(p, "agentId")?)?),
            "close_other_tabs" => {
                let id = match p["agentId"].as_str() {
                    Some(id) => tab(id)?,
                    None => self
                        .selected_agent_id
                        .as_deref()
                        .ok_or("No active tab in this workspace.")
                        .and_then(&tab)?,
                };
                self.close_other_tabs(&id);
                return Ok(json!({ "active": self.selected_agent_id, "tabs": self.visual_workspace_tabs() }));
            }
            "close_tabs_left" | "close_tabs_right" => {
                let id = match p["agentId"].as_str() {
                    Some(id) => tab(id)?,
                    None => self
                        .selected_agent_id
                        .as_deref()
                        .ok_or("No active tab in this workspace.")
                        .and_then(&tab)?,
                };
                if action == "close_tabs_left" {
                    self.close_tabs_to_left(&id);
                } else {
                    self.close_tabs_to_right(&id);
                }
                return Ok(json!({ "active": self.selected_agent_id, "tabs": self.visual_workspace_tabs() }));
            }
            "reopen_closed_tabs" => {
                if self.reopen_file_tab() {
                    return Ok(json!({"activeFileTab": self.active_file_tab()}));
                }
                let ws = self
                    .selected_workspace_id
                    .clone()
                    .ok_or("Select a workspace first.")?;
                self.reopen_tabs(ws);
                return Ok(json!({ "tabs": self.visual_workspace_tabs() }));
            }
            "rename_tab" => {
                let id = tab(field(p, "agentId")?)?;
                if self.is_manager_agent_id(&id) {
                    return Err("Use manager_set_name for Manager.");
                }
                self.rename(RenameTarget::Agent(id), field(p, "name")?.to_owned());
            }
            "group" => {
                let ids = if let Some(ids) = p["agentIds"].as_array() {
                    ids.iter()
                        .map(|id| tab(id.as_str().unwrap_or_default()))
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    vec![tab(field(p, "agentId")?)?]
                };
                if ids.is_empty() {
                    return Err("No tabs specified.");
                }
                let group = group.map(str::to_owned).unwrap_or_else(|| {
                    self.create_tab_group(ids.first().cloned(), p["name"].as_str().map(str::to_owned))
                });
                for id in ids {
                    self.add_tab_to_group(&id, &group);
                }
                return Ok(json!({"groupId":group}));
            }
            "ungroup" => {
                if let Some(group) = group {
                    self.ungroup_tabs(group)
                } else {
                    self.remove_tab_from_group(&tab(field(p, "agentId")?)?)
                }
            }
            "rename_group" => self.rename_tab_group(field(p, "groupId")?, field(p, "name")?.to_owned()),
            "toggle_tabs" => {
                self.config.tabs_on_left = p["vertical"].as_bool().unwrap_or(!self.config.tabs_on_left);
                self.commit_manager_config_change(ctx);
            }
            "split_right" | "split_down" => {
                let axis = if action == "split_right" {
                    SplitAxis::Horizontal
                } else {
                    SplitAxis::Vertical
                };
                let content = match p["content"].as_str().unwrap_or("agent") {
                    "terminal" => Some(PaneContent::terminal(None, self.selected_workspace_id.clone())),
                    "browser" => Some(PaneContent::browser(None)),
                    "cua" => Some(PaneContent::cua(self.selected_workspace_id.clone())),
                    "agent" => None,
                    _ => return Err("Unsupported pane content."),
                };
                let before = self.split_layout.as_ref().map_or(1, |l| l.pane_ids().len());
                self.split_active_content(axis, content);
                if self
                    .split_layout
                    .as_ref()
                    .is_none_or(|l| l.pane_ids().len() <= before)
                {
                    return Err("Could not split active pane.");
                }
            }
            _ => {
                let layout = self.split_layout.as_ref().ok_or("No split layout.")?;
                let pane = p["paneId"].as_u64().unwrap_or(layout.active_pane);
                let ids = layout.pane_ids();
                let pos = ids.iter().position(|id| *id == pane).ok_or("Unknown pane.")?;
                match action {
                    "swap" => {
                        let target = p["targetPaneId"].as_u64().unwrap_or(ids[(pos + 1) % ids.len()]);
                        if target == pane || !ids.contains(&target) {
                            return Err("Invalid target pane.");
                        }
                        self.drop_pane_into_split(pane, target, crate::tabs_layout::SplitDropZone::Center);
                    }
                    "unsplit" => self.unsplit_to_content(None),
                    "close_pane" => {
                        self.close_split_pane(pane);
                        return Ok(json!({
                            "splitPaneCount": self.split_layout.as_ref().map_or(0, |l| l.pane_ids().len()),
                            "focusedPane": self.split_layout.as_ref().map(|l| l.active_pane),
                        }));
                    }
                    "next_pane" => {
                        self.focus_next_split_pane(1);
                        return Ok(json!({ "focusedPane": self.split_layout.as_ref().map(|l| l.active_pane) }));
                    }
                    "prev_pane" => {
                        self.focus_next_split_pane(-1);
                        return Ok(json!({ "focusedPane": self.split_layout.as_ref().map(|l| l.active_pane) }));
                    }
                    "focus_pane" => self.focus_split_pane(pane),
                    "maximize" => {
                        self.toggle_maximize_split_pane(Some(pane));
                    }
                    "equalize" => self.equalize_splits(),
                    _ => return Err("Unknown layout action."),
                }
            }
        }
        Ok(json!({}))
    }

    fn manager_layout_chrome(&mut self, ctx: &egui::Context, action: &str, p: &Value) -> Reply {
        match action {
            "set_sidebar" => {
                self.show_left_sidebar = p["visible"].as_bool().unwrap_or(!self.show_left_sidebar);
                self.changes.pane(Pane::Sidebar);
                Ok(json!({
                    "sidebarOpen": self.show_left_sidebar,
                    "explorerOpen": self.show_right_explorer,
                    "focusMode": self.focus_mode,
                }))
            }
            "set_explorer" => {
                self.show_right_explorer = p["visible"].as_bool().unwrap_or(!self.show_right_explorer);
                if self.show_right_explorer {
                    self.focus_mode = false;
                }
                self.changes.pane(Pane::Explorer);
                Ok(json!({
                    "sidebarOpen": self.show_left_sidebar,
                    "explorerOpen": self.show_right_explorer,
                    "focusMode": self.focus_mode,
                }))
            }
            "set_focus_mode" => {
                self.focus_mode = p["enabled"].as_bool().unwrap_or(!self.focus_mode);
                self.changes.pane(Pane::Sidebar);
                self.changes.pane(Pane::Explorer);
                Ok(json!({
                    "sidebarOpen": self.show_left_sidebar,
                    "explorerOpen": self.show_right_explorer,
                    "focusMode": self.focus_mode,
                }))
            }
            "set_window_state" => {
                let state_name = field(p, "windowState")?;
                let cmd = match state_name {
                    "maximize" => egui::ViewportCommand::Maximized(true),
                    "restore" => egui::ViewportCommand::Maximized(false),
                    "minimize" => egui::ViewportCommand::Minimized(true),
                    "fullscreen" => egui::ViewportCommand::Fullscreen(true),
                    "exit_fullscreen" => egui::ViewportCommand::Fullscreen(false),
                    _ => return Err("Unknown windowState."),
                };
                ctx.send_viewport_cmd(cmd);
                Ok(json!({ "windowState": state_name }))
            }
            "zoom" => {
                let op = field(p, "zoomAction")?;
                let next = match op {
                    "in" => (ctx.zoom_factor() + 0.1).min(2.0),
                    "out" => (ctx.zoom_factor() - 0.1).max(0.6),
                    "reset" => 1.0,
                    _ => return Err("Unknown zoomAction."),
                };
                ctx.set_zoom_factor(next);
                Ok(json!({ "zoomPercent": (next * 100.0).round() as i32 }))
            }
            "broadcast" => {
                let mode = field(p, "broadcastMode")?;
                match mode {
                    "all" => self.broadcast_to_open_tabs(),
                    "splits" => {
                        if !self.is_split_visible() {
                            return Err("No split layout is visible.");
                        }
                        self.broadcast_to_split_panes();
                    }
                    "tabs" => {
                        let ids = p["agentIds"]
                            .as_array()
                            .filter(|arr| !arr.is_empty())
                            .ok_or("Specify agentIds for broadcastMode tabs.")?;
                        let mut targets = Vec::with_capacity(ids.len());
                        for item in ids {
                            let id = item.as_str().ok_or("Invalid agentId.")?;
                            if !self.agents.contains_key(id) {
                                return Err("Unknown agent.");
                            }
                            if !targets.iter().any(|existing: &String| existing == id) {
                                targets.push(id.to_owned());
                            }
                        }
                        self.broadcast.active = true;
                        self.broadcast.targets = targets;
                    }
                    "clear" => self.clear_broadcast(),
                    _ => return Err("Unknown broadcastMode."),
                }
                Ok(json!({
                    "active": self.broadcast.active,
                    "targets": self.broadcast.targets,
                }))
            }
            _ => Err("Unknown layout action."),
        }
    }

    fn manager_open_web(&mut self, ctx: &egui::Context, url: &str) -> Reply {
        // Consume this command before a second request can change the target workspace.
        let pending = browser::take_pending_open_in_hexu_browser(ctx);
        let result = open_web(ctx, url);
        let link = browser::take_pending_open_in_hexu_browser(ctx);
        if let Some(pending) = pending {
            browser::request_open_in_hexu_browser(ctx, pending);
        }
        result?;
        self.open_in_hexu_browser(link.ok_or("Browser request unavailable.")?);
        Ok(json!({}))
    }

    fn manager_browser(&mut self, ctx: &egui::Context, action: &str, p: &Value) -> Reply {
        if action == "list" {
            let tabs = self
                .browser
                .tabs
                .iter()
                .filter(|t| p["workspaceId"].as_str().is_none_or(|id| t.workspace_id == id))
                .map(|t| {
                    let origin = url::Url::parse(&t.url)
                        .ok()
                        .map(|url| url.origin().ascii_serialization());
                    json!({
                        "browserId": t.browser_id,
                        "workspaceId": t.workspace_id,
                        "title": t.title,
                        "origin": origin,
                        "loading": t.is_loading
                    })
                })
                .collect::<Vec<_>>();
            return Ok(json!({"tabs":tabs,"selected":self.browser.selected_tab_id}));
        }
        if self.browser.handle.is_none() {
            return Err("Built-in browser unavailable.");
        }
        if action == "open" {
            let url = web_url(p)?;
            self.manager_select_workspace(p);
            return self.manager_open_web(ctx, &url);
        }
        let browser_id = field(p, "browserId")?.to_owned();
        let tab = self
            .browser
            .tabs
            .iter()
            .find(|t| {
                t.browser_id == browser_id && p["workspaceId"].as_str().is_none_or(|id| id == t.workspace_id)
            })
            .ok_or("Browser tab not found.")?;
        let command = match action {
            "close" => {
                crate::ui::browser::close_tab(self, browser_id);
                return Ok(json!({}));
            }
            "focus" => {
                let ws = tab.workspace_id.clone();
                if self.workspaces.contains_key(&ws) && self.selected_workspace_id.as_ref() != Some(&ws) {
                    self.select_workspace(ws);
                }
                self.open_browser_view();
                self.browser.selected_tab_id = Some(browser_id.clone());
                BrowserCommand::SelectTab { browser_id }
            }
            "navigate" => BrowserCommand::Navigate {
                browser_id,
                url: web_url(p)?,
            },
            "reload" => BrowserCommand::Reload { browser_id },
            "back" if tab.can_go_back => BrowserCommand::Back { browser_id },
            "forward" if tab.can_go_forward => BrowserCommand::Forward { browser_id },
            _ => return Err("Navigation unavailable."),
        };
        if let Some(handle) = &self.browser.handle {
            handle.send(command);
        }
        Ok(json!({}))
    }

    fn manager_terminal(&mut self, ctx: &egui::Context, action: &str, p: &Value) -> Reply {
        if !cfg!(hexu_ui_ghostty) {
            return Err("This build has no terminal renderer.");
        }
        self.manager_select_workspace(p);
        self.sync_terminal_tabs();
        match action {
            "quick" => {
                if p["open"]
                    .as_bool()
                    .is_none_or(|open| open != self.quick_terminal.open_id().is_some())
                {
                    let was_open = self.quick_terminal.open_id().is_some();
                    crate::ui::quick_terminal::toggle(ctx, self);
                    if was_open == self.quick_terminal.open_id().is_some() {
                        return Err("Quick Terminal unavailable in this workspace.");
                    }
                }
            }
            "open" => self.open_terminal_tabs(),
            "focus" => {
                let id = field(p, "terminalId")?;
                self.quick_terminal.hide();
                self.open_terminal_tabs();
                self.terminal_tabs.selected = Some(id.into());
                self.focus_terminal_tab(id);
            }
            _ => return Err("Unknown terminal action."),
        }
        Ok(json!({}))
    }

    fn manager_ports(&mut self, ctx: &egui::Context, action: &str, p: &Value) -> Reply {
        let port = |key: &str| {
            p[key]
                .as_u64()
                .and_then(|v| u16::try_from(v).ok())
                .filter(|n| *n > 0)
                .ok_or("Invalid port.")
        };
        let label = p["label"].as_str().map(str::to_owned);
        match action {
            "list_ports" => {
                let ports = self
                    .port_forwards
                    .forwards
                    .iter()
                    .map(|f| {
                        let status = match f.status {
                            PortForwardStatus::Starting => "starting",
                            PortForwardStatus::Active => "active",
                            PortForwardStatus::Reconnecting { .. } => "reconnecting",
                            PortForwardStatus::Error(_) => "error",
                        };
                        json!({
                            "forwardId": f.id,
                            "localPort": f.local_port,
                            "remotePort": f.remote_port,
                            "label": f.label,
                            "reverse": f.direction == PortForwardDirection::Reverse,
                            "status": status,
                            "connections": f.active_connections
                        })
                    })
                    .collect::<Vec<_>>();
                return Ok(json!({"ports":ports}));
            }
            "forward" if self.features().network_tunnel => {
                self.start_forward_port(ctx, port("remotePort")?, p["openInBrowser"] == true, label)
            }
            "reverse" if self.features().reverse_network_tunnel => {
                self.start_reverse_port(ctx, port("localPort")?, port("remotePort")?, label)
            }
            "stop_forward" | "open_port" => {
                let f = self
                    .port_forwards
                    .forwards
                    .iter()
                    .find(|f| Some(f.id) == p["forwardId"].as_u64())
                    .ok_or("Unknown forward.")?;
                if action == "stop_forward" {
                    self.stop_port_forward(f.id);
                } else if f.status == PortForwardStatus::Active && self.browser.handle.is_some() {
                    return self.manager_open_web(ctx, &f.local_http_url());
                } else {
                    return Err("Forward or built-in browser unavailable.");
                }
            }
            _ => return Err("Port forwarding unsupported by this connection."),
        }
        Ok(json!({}))
    }

    fn manager_system(&mut self, ctx: &egui::Context, action: &str, p: &Value, id: &str) -> Reply {
        match action {
            "hosts" => {
                let query = p["query"].as_str().unwrap_or_default().to_lowercase();
                let hosts: Vec<_> = self.config.hosts.iter().filter(|host| {
                    host.id == query || host.label.to_lowercase().contains(&query)
                }).take(50).map(|host| {
                    let (current, status) = crate::ui::sidebar::saved_host_status(self, host);
                    json!({"id":host.id,"label":host.label,"current":current,"status":status})
                }).collect();
                Ok(json!({"hosts":hosts,"total":self.config.hosts.len()}))
            }
            "switch_host" => {
                let host_id = field(p, "hostId")?;
                let host = self.config.hosts.iter().find(|host| host.id == host_id)
                    .ok_or("Saved host unavailable.")?;
                if crate::ui::sidebar::saved_host_status(self, host).0 {
                    return Ok(json!({"hostId":host_id,"current":true}));
                }
                let host = host.clone();
                self.surface_reply(id, Ok(json!({"hostId":host_id,"switchRequested":true})));
                self.connect_to_saved_host(&host);
                Ok(Value::Null)
            }
            "diagnostics" => {
                let ConnectionState::Connected(info) = &self.connection else {
                    return Err("Disconnected.");
                };
                Ok(json!({
                    "serverId": info.server_id,
                    "version": info.version,
                    "runtime": if info.is_hexu_daemon() { "hexu" } else { "Standard Paseo" },
                    "local": self.is_local_host(),
                    "connected": true
                }))
            }
            "plugins" => {
                let query = p["query"].as_str().unwrap_or_default().to_lowercase();
                let plugins = self
                    .plugins
                    .iter()
                    .filter(|item| {
                        item.id.to_lowercase().contains(&query)
                            || item
                                .name
                                .as_ref()
                                .is_some_and(|n| n.to_lowercase().contains(&query))
                    })
                    .map(|item| {
                        json!({
                            "id": item.id, "name": item.name, "description": item.description,
                            "enabled": item.enabled, "required": item.required, "status": item.status,
                            "source": item.source, "commit": item.commit, "path": item.path,
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"plugins": plugins}))
            }
            "skills" => {
                let ws = self.selected_directory().map(std::path::PathBuf::from);
                self.skills.sync(ctx, ws);
                let query = p["query"].as_str().unwrap_or_default().to_lowercase();
                let skills = self
                    .skills
                    .inventory
                    .skills
                    .iter()
                    .filter(|s| s.name.to_lowercase().contains(&query))
                    .map(|s| {
                        json!({
                            "name": s.name,
                            "version": s.version,
                            "workspace": s.locations.iter().any(|l|l.project),
                            "description": single_line_summary(&s.description,300)
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"skills":skills,"loading":self.skills.busy()}))
            }
            "install_plugin" | "link_plugin" => {
                let plugin_id = field(p, "pluginId")?;
                let path = field(p, "path")?;
                if !self.features().plugin_source_installation || self.gallery.busy() {
                    return Err("Plugin installation unavailable or busy.");
                }
                if self.plugins.iter().any(|item| item.id == plugin_id) {
                    return Err("Plugin already installed.");
                }
                self.gallery.installing = Some(path.to_owned());
                self.gallery.error = None;
                self.changes.pane(Pane::Conversation);
                self.ask(crate::ask::Ask::InstallPlugin(path.to_owned()));
                Ok(json!({ "pluginId": plugin_id, "installRequested": true }))
            }
            "enable_plugin" | "disable_plugin" | "remove_plugin" => {
                let plugin_id = field(p, "pluginId")?.to_owned();
                let plugin = self.plugins.iter().find(|item| item.id == plugin_id).ok_or("Plugin not found.")?;
                if plugin.required == Some(true) && action != "enable_plugin" {
                    return Err("Clear the required flag before disabling or removing this plugin.");
                }
                match action {
                    "enable_plugin" => self.send_cmd(UiCommand::PluginEnable { plugin_id }),
                    "disable_plugin" => self.send_cmd(UiCommand::PluginDisable { plugin_id }),
                    _ => self.remove_plugin_preserving_storage(plugin_id)?,
                }
                Ok(json!({ "pluginId": p["pluginId"], "requested": action }))
            }
            "reload_plugin" => {
                let plugin_id = field(p, "pluginId")?;
                if !self.plugins.iter().any(|item| item.id == plugin_id) {
                    return Err("Plugin not found.");
                }
                self.send_cmd(UiCommand::PluginReload {
                    plugin_id: plugin_id.to_owned(),
                });
                Ok(json!({ "pluginId": plugin_id, "reloadRequested": true }))
            }
            _ => Err("Unknown system action."),
        }
    }

    fn manager_usage(&self, p: &Value) -> Reply {
        use crate::statistics::{Amount, SLOT_SECS};
        if !self.is_local_host() || !self.config.builtin_plugin_uis.use_statistics() {
            return Err("Usage statistics need a local host with Statistics enabled.");
        }
        let days = p["days"].as_i64().unwrap_or(7).clamp(1, 30);
        let since = jiff::Timestamp::now().as_second() - days * 86400;
        let Some(data) = self.statistics.data() else {
            return Ok(json!({"loading":true,"issue":self.statistics.issue}));
        };
        let rows = &data.rows[data.rows.partition_point(|row| row.slot < since.div_euclid(SLOT_SECS))..];
        const MAX_ROWS: usize = 5000;
        let mut usage = Amount::default();
        for row in rows.iter().rev().take(MAX_ROWS) {
            usage += row.amount;
        }
        Ok(json!({"days":days,"tokens":usage.tokens(),"requests":usage.requests,
            "reportedUsd":usage.reported as f64 / 1_000_000.0,"truncated":rows.len() > MAX_ROWS,
            "scanning":self.statistics.progress().is_some(),"issue":self.statistics.issue}))
    }

    fn manager_views(&mut self, ctx: &egui::Context, action: &str, p: &Value, id: &str) -> Reply {
        match action {
            "review_open" | "review_turn" | "review_stage" | "review_send" => {
                let agent = field(p, "agentId")?;
                let entry = self.agents.get(agent).ok_or("Unknown agent.")?;
                match action {
                    "review_turn" => {
                        let prompt = p.get("promptRowId").map(|_| timeline_row(p, "promptRowId")).transpose()?;
                        let Some(timeline) = self.timelines.get(agent).filter(|t| !t.rows.is_empty()) else {
                            self.fetch_timeline(agent);
                            return Ok(json!({"loading":true}));
                        };
                        return crate::ui::explorer::manager_turn_edits(&timeline.rows, prompt,
                            p["offset"].as_u64().unwrap_or(0) as usize, &entry.snapshot.cwd);
                    }
                    "review_open" => {
                        self.select_agent(agent.into());
                        self.focus_mode = false;
                        self.show_right_explorer = true;
                        self.explorer.active_tab = ExplorerTab::Changes;
                        self.sync_explorer_for_selected();
                    }
                    "review_stage" | "review_send" => {
                        if !matches!(self.connection, ConnectionState::Connected(_))
                            || self.selected_agent_id.as_deref() != Some(agent)
                            || self.active_view != ActiveView::Conversation
                            || self.viewing_provider_subagent.is_some()
                            || self.broadcast.active
                        {
                            return Err("Open the target conversation with review_open first.");
                        }
                        let text = field(p, "text")?;
                        if action == "review_send" {
                            if text.len() > 2048 || !text.starts_with("Review ") || self.composer_text.trim() != text {
                                return Err("The current review draft differs from the confirmed text.");
                            }
                            if !self.pasted_images.is_empty() {
                                return Err("Remove composer attachments before sending review comments.");
                            }
                            self.send_composer_message();
                            return Ok(json!({"sendRequested":true}));
                        }
                        if self.explorer.current_cwd != entry.snapshot.cwd {
                            return Err("The diff does not belong to the selected conversation.");
                        }
                        return crate::ui::explorer::manager_stage_review(
                            self, field(p, "path")?,
                            p["line"].as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
                                .ok_or("Specify a positive line number.")?,
                            field(p, "side")?, text,
                        );
                    }
                    _ => unreachable!(),
                }
            }
            "sortie_open" | "sortie_stats" => {
                if !matches!(self.connection, ConnectionState::Connected(_)) || !self.has_plugin("sortie") {
                    return Err("Sortie plugin unavailable.");
                }
                if action == "sortie_open" {
                    if !self.is_local_host() {
                        return Err("Open Sortie Manager requires a local daemon.");
                    }
                    return self.surface_call(id, "sortie", "manager.open", json!({}));
                }
                let ids = p["sessionIds"].as_array().filter(|ids| {
                    (1..=12).contains(&ids.len()) && ids.iter().all(|id| {
                        id.as_str().is_some_and(|id| id.split_once('-').is_some_and(|(date, time)| {
                            matches!(date.len(), 4 | 8) && time.len() == 6
                                && date.bytes().chain(time.bytes()).all(|b| b.is_ascii_digit())
                        }))
                    })
                }).ok_or("Specify 1 to 12 Sortie session IDs.")?;
                return self.surface_call(id, "sortie", "sessions.load", json!({"ids":ids}));
            }
            "timeline_inspect" | "timeline_open" | "timeline_jump" => {
                let agent = field(p, "agentId")?;
                if !self.agents.contains_key(agent) {
                    return Err("Unknown agent.");
                }
                let prompt = p.get("promptRowId").map(|_| timeline_row(p, "promptRowId")).transpose()?;
                let span = (action == "timeline_jump").then(|| timeline_row(p, "spanRowId")).transpose()?;
                let Some(timeline) = self.timelines.get(agent).filter(|t| !t.rows.is_empty()) else {
                    self.fetch_timeline(agent);
                    return Ok(json!({"loading":true}));
                };
                let data = crate::ui::execution_timeline::manager_turn(
                    &timeline.rows, prompt, span, p["offset"].as_u64().unwrap_or(0) as usize,
                    self.agent_status(agent) == AgentStatus::Running,
                )?;
                if action != "timeline_inspect" {
                    if data["spanCount"] == 0 {
                        return Err("Prompt has no execution spans.");
                    }
                    let row = span.or_else(|| data["promptRowId"].as_str()?.parse().ok())
                        .ok_or("Prompt row unavailable.")?;
                    self.select_agent(agent.into());
                    self.jump_to_timeline_row(agent, row);
                }
                return Ok(data);
            }
            "timeline_fork" => {
                let agent = field(p, "agentId")?;
                if !self.agents.contains_key(agent) {
                    return Err("Unknown agent.");
                }
                let prompt = p.get("promptRowId").map(|_| timeline_row(p, "promptRowId")).transpose()?;
                let Some(timeline) = self.timelines.get(agent).filter(|t| !t.rows.is_empty()) else {
                    self.fetch_timeline(agent);
                    return Ok(json!({"loading":true}));
                };
                let running = self.agent_status(agent) == AgentStatus::Running;
                let message = crate::ui::turn_navigation::fork_message(&timeline.rows, prompt, running)?;
                if self.pending_turn_fork.is_some() {
                    return Err("Another fork is pending.");
                }
                self.select_agent(agent.into());
                self.fork_turn(agent, message);
                if self.pending_turn_fork.is_none() {
                    return Err("Fork unavailable, or a new chat draft is open.");
                }
                return Ok(json!({"forkRequested":true}));
            }
            "usage_summary" => return self.manager_usage(p),
            "profiles" => {
                if !self.supports_profiles() {
                    return Err("Agent profiles unavailable on this daemon.");
                }
                let profiles: Vec<_> = self.available_profiles().take(40).map(|(profile, _)| {
                    json!({"id":profile.id,"name":profile.name,"provider":profile.provider,"model":profile.model,
                        "mode":profile.mode_id,"thinking":profile.thinking_option_id})
                }).collect();
                return Ok(json!({"profiles":profiles}));
            }
            "profile_select" => {
                if self.active_view != ActiveView::NewWorkspace {
                    return Err("Open the new agent launch form first.");
                }
                let id = field(p, "profileId")?;
                if !self.select_profile(id) {
                    return Err("Could not select that profile.");
                }
                return Ok(json!({"profileId":id}));
            }
            "graph_classic" => {
                let flat = match p["dimension"].as_str() {
                    Some("2d") => Some(true),
                    Some("3d") => Some(false),
                    None => None,
                    _ => return Err("Choose 2d or 3d."),
                };
                return crate::ui::agent_graph::manager_classic(self, ctx, flat, p["replay"].as_bool());
            }
            "vibe_options" => return crate::ui::vibe::manager_options(self, ctx, p),
            "vibe_next_question" => return crate::ui::vibe::manager_next_question(self),
            "arena_options" => {
                if !self.config.builtin_plugin_uis.use_agent_arena() {
                    return Err("Agent Arena is disabled.");
                }
                let scene = p.get("scene").map(|value| serde_json::from_value(value.clone()))
                    .transpose().map_err(|_| "Unknown Arena scene.")?;
                if let Some(scene) = scene {
                    self.arena.set_theme(self.selected_workspace_id.as_deref(), scene);
                }
                if let Some(show) = p["showDuel"].as_bool() {
                    self.config.arena_visualizations = show;
                    self.config.save();
                }
                let ws = self.selected_workspace_id.as_deref();
                if let Some(sound) = p["sound"].as_bool() {
                    self.arena.session_mut(ws).sound_enabled = sound;
                }
                let sound = self.arena.session(ws).sound_enabled;
                return Ok(json!({"scene":self.arena.theme(ws),"sound":sound,
                    "showDuel":self.config.show_arena_visualizations()}));
            }
            // Older Manager versions send the original action name.
            "office" | "stroll" => self.open_view(ActiveView::Office),
            "focus_sets" => return Ok(json!({
                "active": self.active_focus_set().map(|set| &set.name),
                "sets": self.config.focus_sets.iter().take(50).map(|set| &set.name).collect::<Vec<_>>()
            })),
            "focus_set" => {
                let name = match p.get("focusSet") {
                    Some(Value::Null) => None,
                    Some(Value::String(name)) if self.config.focus_sets.iter().any(|set| set.name == *name) => Some(name.clone()),
                    _ => return Err("Specify a saved focus set or null."),
                };
                self.choose_focus_set(name);
            }
            "memory_compress" => {
                if !self.manager_available() {
                    return Err("Manager is unavailable.");
                }
                self.compress_manager_memories(ctx);
            }
            "dictation_start" => {
                if self.vibe.active {
                    return Err("Use the Vibe Mode microphone control.");
                }
                if !self.dictation.is_recording() {
                    self.toggle_dictation(ctx);
                }
                if !self.dictation.is_recording() {
                    return Err("Dictation could not start.");
                }
            }
            "dictation_stop" => {
                if self.vibe.active || self.manager.dictation.auto_send_on_final {
                    return Err("Use the active microphone control to finish dictation.");
                }
                if self.dictation.is_recording() {
                    self.finish_dictation(ctx);
                }
            }
            "hive_timeline" => {
                if !self.config.builtin_plugin_uis.use_spydr() || self.hive().is_elsewhere() {
                    return Err("Hive is unavailable in this window.");
                }
                let run = self.hive().view.run_id().ok_or("Focus a Hive run first.")?;
                if !self.hive().tasks().contains_key(&run) {
                    return Err("Hive run no longer available.");
                }
                self.open_view(ActiveView::Spydr);
                self.hive_mut().view.open_timeline(run);
            }
            "auto_optimize" => {
                if !self.resource_qos_available() {
                    return Err("Enable Resource QoS on a supported host first.");
                }
                self.open_view(ActiveView::Processes);
                self.process_page.set_view(ProcessView::AutoOptimize);
            }
            "sweep" => self.open_view(ActiveView::Sweep),
            "sweep_list" => {
                let queue = self.quiet_workspaces().into_iter().map(|(id, touched)| {
                    json!({"workspaceId": id, "lastActive": touched, "name": self.workspaces[&id].display_name()})
                }).collect::<Vec<_>>();
                return Ok(json!({"queue":queue}));
            }
            "keep" | "snooze" | "open_workspace" | "archive" => {
                let ws = field(p, "workspaceId")?;
                if action == "archive"
                    && (self.manager.workspace_id.as_deref() == Some(ws)
                        || self.agents.iter().any(|(id, a)| {
                            a.snapshot.workspace_id.as_deref() == Some(ws) && self.is_manager_agent_id(id)
                        }))
                {
                    return Err("Cannot archive Manager's workspace.");
                }
                if !crate::ui::sweep::decide(self, ws, action) {
                    return Err("Workspace no longer available in Sweep.");
                }
                return Ok(json!({"confirmationPending":self.loss_question.is_some()}));
            }
            "arena" | "arena_inspect" | "arena_launch" => return self.manager_arena(action, p),
            "arena_stop" => {
                self.manager_select_workspace(p);
                let ws = self.selected_workspace_id.clone();
                if !self
                    .arena
                    .session(ws.as_deref())
                    .round
                    .as_ref()
                    .is_some_and(crate::arena::Round::active)
                {
                    return Err("No active Arena round in this workspace.");
                }
                for cmd in self.arena.stop_for(ws.as_deref()) {
                    self.send_cmd(cmd);
                }
                return Ok(json!({ "workspaceId": ws, "stopped": true }));
            }
            "arena_reset" => {
                self.manager_select_workspace(p);
                let ws = self.selected_workspace_id.clone();
                if self.arena.session(ws.as_deref()).round.as_ref().is_some_and(crate::arena::Round::active) {
                    return Err("Stop the active Arena round before resetting.");
                }
                crate::ui::arena::reset_round(ctx, self);
                return Ok(json!({ "workspaceId": ws, "reset": true }));
            }
            "arena_replay" => {
                self.manager_select_workspace(p);
                let ws = self.selected_workspace_id.clone();
                crate::ui::arena::replay_round(ctx, self)?;
                return Ok(json!({ "workspaceId": ws, "replayed": true }));
            }
            "open_view" => {
                let raw = field(p, "view")?;
                let view = parse_active_view(raw).ok_or("Unknown view.")?;
                if view == ActiveView::Settings
                    && let Some(section) = p["section"].as_str()
                {
                    let prev = self.config.settings_level;
                    crate::ui::settings::open_section_by_name(section, &mut self.config.settings_level);
                    if self.config.settings_level != prev {
                        self.config.save();
                    }
                }
                self.open_view(view);
                return Ok(json!({ "activeView": active_view_key(self.active_view) }));
            }
            "step_workspace" => {
                let delta = match field(p, "direction")? {
                    "back" => -1,
                    "forward" => 1,
                    _ => return Err("Choose back or forward."),
                };
                self.step_workspace(delta);
                return Ok(json!({ "workspaceId": self.selected_workspace_id }));
            }
            "focus_set_next" => {
                if self.config.focus_sets.is_empty() {
                    return Err("No focus sets configured.");
                }
                self.next_focus_set();
                return Ok(json!({
                    "active": self.active_focus_set().map(|set| &set.name),
                    "sets": self.config.focus_sets.iter().take(50).map(|set| &set.name).collect::<Vec<_>>(),
                }));
            }
            "find_in_chat" => {
                let open = p["open"].as_bool().unwrap_or(true);
                if open {
                    self.active_view = ActiveView::Conversation;
                    self.find.open();
                    if let Some(query) = p["query"].as_str() {
                        self.find.query = query.to_owned();
                    }
                } else {
                    self.find.open = false;
                }
                return Ok(json!({ "open": self.find.open, "query": self.find.query }));
            }
            "refresh" => {
                self.refresh();
                return Ok(json!({ "refreshed": true }));
            }
            "sidebar_filter" => {
                if let Some(query) = p["query"].as_str() {
                    self.sidebar_filter = query.to_owned();
                    self.sidebar_tree.mark_dirty();
                }
                if let Some(only) = p["matchingTabsOnly"].as_bool() {
                    self.filter_open_tabs = only;
                }
                self.changes.pane(Pane::Sidebar);
                return Ok(json!({
                    "query": self.sidebar_filter,
                    "matchingTabsOnly": self.filter_open_tabs,
                }));
            }
            "visual_ask_playground" => {
                use crate::ui::visual_ask::model::VisualAskKind;
                if !self.config.builtin_plugin_uis.use_visual_ask() {
                    return Err("Visual Ask is disabled.");
                }
                if let Some(name) = p["widget"].as_str() {
                    let kind = VisualAskKind::ALL
                        .into_iter()
                        .find(|k| k.key() == name)
                        .ok_or("Unknown Visual Ask widget.")?;
                    self.visual_ask.playground_kind = kind;
                }
                if p["reset"] == true {
                    self.visual_ask.reset_playground_active();
                }
                self.visual_ask.bump();
                self.open_view(ActiveView::VisualAsk);
                let available: Vec<&'static str> = VisualAskKind::ALL.into_iter().map(VisualAskKind::key).collect();
                return Ok(json!({
                    "widget": self.visual_ask.playground_kind.key(),
                    "availableWidgets": available,
                    "pendingPromptCount": self.visual_ask.pending_queue.len(),
                }));
            }
            "yolo_status" => {
                let remaining = self
                    .yolo_until
                    .map(|until| (until - jiff::Timestamp::now().as_second()).max(0));
                return Ok(json!({
                    "enabled": self.yolo_mode,
                    "remainingSeconds": remaining,
                }));
            }
            "yolo_set" => {
                if !self.config.builtin_plugin_uis.use_yolo() {
                    return Err("YOLO mode is disabled.");
                }
                let enabled = p["enabled"].as_bool().ok_or("Specify enabled.")?;
                if enabled {
                    let minutes = p["minutes"].as_u64().and_then(|m| u32::try_from(m).ok());
                    self.enable_yolo_mode_for(minutes);
                } else {
                    self.disable_yolo_mode();
                }
                let remaining = self
                    .yolo_until
                    .map(|until| (until - jiff::Timestamp::now().as_second()).max(0));
                return Ok(json!({
                    "enabled": self.yolo_mode,
                    "remainingSeconds": remaining,
                }));
            }
            "setup_wizard" => {
                crate::ui::setup::open(self);
                return Ok(json!({ "open": true }));
            }
            "feature_tour" => {
                crate::ui::setup::open_tour(self);
                return Ok(json!({ "open": true }));
            }
            "add_project" => {
                self.open_add_project();
                return Ok(json!({ "open": self.add_project.open }));
            }
            "command_palette" => {
                let scope_str = p["scope"].as_str().unwrap_or("all");
                let scope = match scope_str {
                    "workspaces" => CommandScope::Workspaces,
                    "conversations" | "chats" => CommandScope::Conversations,
                    "all" => CommandScope::All,
                    _ => return Err("Unknown Command Palette scope."),
                };
                self.command_center.open_with_scope(scope);
                if let Some(query) = p["query"].as_str() {
                    self.command_center.query = query.trim().to_owned();
                }
                return Ok(json!({
                    "open": self.command_center.open,
                    "scope": scope_str,
                    "query": self.command_center.query,
                }));
            }
            "explorer" | "board_read" => {
                let tab = if action == "board_read" {
                    ExplorerTab::Board
                } else {
                    parse_explorer_tab(field(p, "tab")?).ok_or("Unknown tab.")?
                };
                if tab == ExplorerTab::Board && !self.features().workspace_board {
                    return Err("Workspace Board unavailable.");
                }
                self.manager_select_workspace(p);
                self.focus_mode = false;
                self.show_right_explorer = true;
                self.explorer.active_tab = tab;
                if tab == ExplorerTab::Memory {
                    self.ensure_manager_memories_loaded();
                }
                if action == "board_read" {
                    let ws = field(p, "workspaceId")?;
                    self.sync_board(true);
                    if self.board.workspace.as_deref() != Some(ws) {
                        return Err("Board workspace changed.");
                    }
                    if self.board.feed.is_none() && self.board.error.is_none() {
                        if let Some((prior, _)) = self.manager.pending_board.replace((id.into(), ws.into())) {
                            self.surface_reply(&prior, Err("A newer Board read replaced this request."));
                        }
                        return Ok(Value::Null);
                    }
                    return self.manager_posts(ws);
                }
            }
            "board_pin" | "board_unpin" | "board_delete" => {
                if action != "board_delete" && !self.features().workspace_board_pins { return Err("Board pinning unavailable."); }
                if !self.features().workspace_board { return Err("Workspace Board unavailable."); }
                let post = p["postId"].as_u64().filter(|n| *n > 0).ok_or("Specify postId.")?;
                let mut args = json!({"workspaceId":field(p,"workspaceId")?,"postId":post});
                let method = if action == "board_delete" {
                    args["confirm"] = true.into();
                    "delete"
                } else {
                    args["pinned"] = (action == "board_pin").into();
                    "pin"
                };
                return self.surface_call(id, crate::board::PLUGIN, method, args);
            }
            "board_post" | "board_reply" => {
                if action == "board_reply" && p["parentId"].as_u64().unwrap_or_default() == 0 {
                    return Err("Specify parentId.");
                }
                if !self.features().workspace_board {
                    return Err("Workspace Board unavailable.");
                }
                let mut args = json!({"workspaceId":field(p,"workspaceId")?,"text":field(p,"text")?});
                if let Some(parent) = p["parentId"].as_u64() {
                    if !self.features().workspace_board_threads { return Err("Board threads unavailable."); }
                    args["parentId"] = json!(parent);
                }
                return self.surface_call(id, crate::board::PLUGIN, "post", args);
            }
            "open_file" => {
                let path = field(p, "path")?.replace('\\', "/");
                if path.contains([':', '\0']) || path.split('/').any(|part| matches!(part, "" | "." | "..")) {
                    return Err("Expected a workspace-relative path.");
                }
                let line = p
                    .get("line")
                    .map(|v| {
                        v.as_u64()
                            .and_then(|n| u32::try_from(n).ok())
                            .filter(|n| *n > 0)
                            .ok_or("Invalid line.")
                    })
                    .transpose()?;
                self.manager_select_workspace(p);
                let cwd = self.selected_directory().ok_or("Select a workspace.")?.to_owned();
                self.preview_workspace_file(cwd, path, line);
                return Ok(json!({"tabId": self.active_file_tab()}));
            }
            "vibe" => match p["enabled"].as_bool() {
                Some(false) if self.vibe.is_running() => self.exit_vibe_mode(ctx),
                Some(false) => (),
                Some(true) if self.vibe.active => (),
                _ => self.toggle_vibe_mode(ctx),
            },
            "minimize_vibe" => self.dock_vibe_mode(ctx),
            "zen" => {
                self.config.zen_mode = p["enabled"].as_bool().unwrap_or(!self.config.zen_mode);
                self.commit_manager_config_change(ctx);
            }
            "bug_triage_start" | "bug_triage_follow" => {
                use crate::bug_reports::{Action, Step};
                let id = field(p, "caseId")?;
                let case = self.bug_reports.case(id).ok_or("Unknown bug report case.")?;
                if action == "bug_triage_follow" {
                    let agent = case.run.as_ref().map(|run| &run.agent)
                        .filter(|agent| self.agents.contains_key(*agent))
                        .ok_or("This case has no available triage chat.")?
                        .clone();
                    self.select_agent(agent.clone());
                    return Ok(json!({"agentId":agent}));
                }
                if case.is_under_way() || self.bug_reports.is_elsewhere()
                    || self.bug_reports.problem(Step::Cause, &self.config.bug_reports, self).is_some()
                {
                    return Err("Triage cannot start. Open Bug Reports for details.");
                }
                self.bug_reports.act(Action::Begin {
                    id: id.into(), step: Step::Cause,
                    wish: p["text"].as_str().unwrap_or_default().into(),
                });
                self.bug_reports.open_case = Some(id.into());
                self.open_view(ActiveView::BugReports);
                return Ok(json!({"caseId":id,"requested":true}));
            }
            "bug_triage" => {
                if let Some(id) = p["caseId"].as_str() {
                    if self.bug_reports.case(id).is_none() {
                        return Err("Unknown case.");
                    }
                    self.bug_reports.open_case = Some(id.into());
                }
                self.open_view(ActiveView::BugReports);
            }
            "cases" => {
                let cases = self
                    .bug_reports
                    .cases()
                    .iter()
                    .filter(|case| p["caseId"].as_str().is_none_or(|id| id == case.id))
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "title": c.title,
                            "stage": c.stage,
                            "step": c.step,
                            "updated": c.updated,
                            "workspaceId": c.workspace_id
                        })
                    })
                    .take(30)
                    .collect::<Vec<_>>();
                return Ok(json!({"cases":cases}));
            }
            _ => return Err("View action unavailable."),
        }
        Ok(json!({}))
    }

    fn manager_arena(&mut self, action: &str, p: &Value) -> Reply {
        use crate::arena::Stage;
        if action == "arena_inspect" {
            let ws = p["workspaceId"]
                .as_str()
                .or(self.selected_workspace_id.as_deref());
            if ws.is_some_and(|id| !self.arena.is_pinned_to(id)) {
                return Ok(json!({"workspaceId":ws,"round":null}));
            }
            let session = self.arena.session(ws);
            let round = session.round.as_ref().map(|round| {
                let roles = round
                    .roles
                    .iter()
                    .enumerate()
                    .filter(|(index, _)| {
                        round.blind.as_ref().is_none_or(|blind| {
                            *index < blind.entrants || blind.identities_visible()
                        })
                    })
                    .map(|(index, role)| {
                        let (stage, answer) = match &role.stage {
                            Stage::Waiting => ("waiting", None),
                            Stage::Creating(..) => ("creating", None),
                            Stage::Running => ("running", None),
                            Stage::Reading(..) => ("reading", None),
                            Stage::Answer(_) => ("answer", round.answer(index).map(|text| single_line_summary(text, 2000))),
                            Stage::Failed(_) => ("failed", None),
                        };
                        if round.blind.as_ref().is_some_and(|blind| !blind.identities_visible()) {
                            return if round.responses_active() {
                                json!({"label":round.label(index),"stage":"waiting","answer":null})
                            } else {
                                json!({"label":round.label(index),"stage":stage,"answer":answer})
                            };
                        }
                        let mut shown = json!({"agentId":role.agent_id,"choice":role.choice,"stage":stage,"answer":answer});
                        if round.blind.is_some() {
                            shown["label"] = json!(round.label(index));
                        }
                        shown
                    })
                    .collect::<Vec<_>>();
                let mut shown = json!({"active":round.active(),"stopped":round.stopped,"prompt":round.prompt,"roles":roles});
                if let Some(blind) = &round.blind {
                    shown["revealed"] = json!(blind.identities_visible());
                    if blind.identities_visible() {
                        shown["blindSeed"] = json!(format!("{:016x}", blind.seed));
                    }
                }
                shown
            });
            if session.blind_mode {
                return Ok(json!({"workspaceId":ws,"mode":"blind","round":round}));
            }
            return Ok(json!({"workspaceId":ws,"choices":session.choices,"round":round}));
        }
        self.manager_select_workspace(p);
        self.open_view(ActiveView::Arena);
        if self.active_view != ActiveView::Arena {
            return Err("Arena unavailable.");
        }
        if action == "arena" {
            return Ok(json!({}));
        }
        let ws = field(p, "workspaceId")?;
        let session = self.arena.session(Some(ws));
        if session.round.as_ref().is_some_and(crate::arena::Round::active) {
            return Err("Round already running.");
        }
        let mut draft = crate::arena::ArenaSession::default();
        draft.workspace = Some(ws.into());
        draft.prompt = field(p, "prompt")?.to_owned();
        if session.blind_mode {
            draft.blind_choices = match p.get("choices") {
                Some(choices) => serde_json::from_value(choices.clone()).map_err(|_| "Choose two to six models.")?,
                None => session.blind_choices.clone(),
            };
            if let Some(error) = draft.blind_start_error(self) {
                return Err(error);
            }
            let session = self.arena.session_mut(Some(ws));
            session.blind_choices = draft.blind_choices;
            session.prompt = draft.prompt;
            crate::arena::start_blind(self);
            return Ok(json!({"workspaceId":ws,"mode":"blind"}));
        }
        draft.choices = match p.get("choices") {
            Some(choices) => {
                serde_json::from_value(choices.clone()).map_err(|_| "Choose two contestants and a judge.")?
            }
            None => session.choices.clone(),
        };
        if let Some(error) = draft.start_error(self) {
            return Err(error);
        }
        let session = self.arena.session_mut(Some(ws));
        session.choices = draft.choices;
        session.prompt = draft.prompt;
        crate::arena::start(self);
        Ok(json!({"workspaceId":ws}))
    }

    fn manager_posts(&self, ws: &str) -> Reply {
        if self.board.workspace.as_deref() != Some(ws) || self.board.error.is_some() {
            return Err("Board unavailable or workspace changed.");
        }
        let feed = self.board.feed.as_ref().ok_or("No Board feed.")?;
        let posts = feed
            .posts
            .iter()
            .rev()
            .take(50)
            .map(|post| {
                json!({
                    "id": post.id,
                    "parentId": post.parent_id,
                    "author": post.author,
                    "agentId": post.agent_id,
                    "time": post.time,
                    "text": post.text.chars().take(4000).collect::<String>()
                })
            })
            .collect::<Vec<_>>();
        Ok(json!({"workspaceId":ws,"posts":posts,"pinnedIds":self.board.pinned_ids}))
    }

    pub(crate) fn answer_manager_board(&mut self) {
        if let Some((id, ws)) = self.manager.pending_board.take() {
            self.surface_reply(&id, self.manager_posts(&ws));
        }
    }

    fn manager_accounts(&mut self, action: &str, p: &Value, id: &str) -> Reply {
        let plugin = self.resolve_plugin_id("subscriptions");
        if !self.has_plugin(&plugin) {
            return Err("Subscriptions unavailable.");
        }
        match action {
            "open" => {
                self.open_view(ActiveView::Subscriptions);
                Ok(json!({}))
            }
            "list" | "usage" | "routing" => {
                self.surface_call(id, &plugin, "subscriptions.state", json!({"refreshUsage":false}))
            }
            "refresh_usage" => self.surface_call(id, &plugin, "subscriptions.state", json!({"refreshUsage":true})),
            "enable" | "disable" | "next_agent" | "clear_next_agent" | "clear_cooldown" => {
                let account = field(p, "accountId")?;
                let mut args = json!({"accountId":account});
                let method = match action {
                    "clear_cooldown" => "subscriptions.accounts.available",
                    "enable" | "disable" => "subscriptions.accounts.enabled",
                    _ => "subscriptions.accounts.next_agent",
                };
                if action != "clear_cooldown" {
                    args["enabled"] = matches!(action, "enable" | "next_agent").into();
                }
                self.surface_call(id, &plugin, method, args)
            }
            "switch" => {
                let account = field(p, "accountId")?;
                if let Some(agent) = p["agentId"].as_str() {
                    if !self.agents.contains_key(agent) {
                        return Err("Unknown agent.");
                    }
                    self.surface_call(
                        id,
                        &plugin,
                        "subscriptions.agents.account",
                        json!({"agentId":agent,"accountId":account}),
                    )
                } else {
                    self.surface_call(
                        id,
                        &plugin,
                        "subscriptions.accounts.default",
                        json!({"accountId":account}),
                    )
                }
            }
            _ => Err("Unknown subscriptions action."),
        }
    }

    fn surface_call(&mut self, id: &str, plugin: &str, method: &str, input: Value) -> Reply {
        if self.manager.pending_surface.len() >= 32 {
            return Err("Too many pending plugin calls.");
        }
        let call = u64::MAX - self.manager.next_call();
        self.manager.pending_surface.insert(call, id.into());
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: plugin.into(),
            method: method.into(),
            input,
            call,
        });
        Ok(Value::Null)
    }

    pub(crate) fn manager_surface_call(&self, plugin: &str, call: u64) -> bool {
        matches!(
            crate::plugins::canonical_plugin_id(plugin),
            crate::board::PLUGIN | "subscriptions" | "sortie"
        ) && self.manager.pending_surface.contains_key(&call)
    }

    pub(crate) fn answer_manager_surface(&mut self, ctx: &egui::Context, method: &str, call: u64, output: Result<Value, String>) {
        let Some(id) = self.manager.pending_surface.remove(&call) else {
            return;
        };
        let reply: Result<Value, Cow<'static, str>> = match output {
            Err(err) if method.starts_with("subscriptions.") => {
                Err(subscription_error(&err).unwrap_or(Cow::Borrowed("Plugin request failed.")))
            }
            Err(_) => Err(Cow::Borrowed("Plugin request failed.")),
            Ok(value) if method == "manager.open" => {
                if value["pending"] == true {
                    Ok(json!({"pending":true}))
                } else if let Some(url) = value["url"].as_str().filter(|url| crate::state::sortie_manager_link(url)) {
                    browser::open_link_in_built_in_browser(ctx, url)
                        .map(|()| json!({"opened":true}))
                        .map_err(|_| Cow::Borrowed("Could not open Sortie Manager."))
                } else {
                    Err(Cow::Borrowed("Sortie Manager could not start."))
                }
            }
            Ok(value) if method == "sessions.load" => {
                let machines: Vec<_> = value["machines"].as_array().into_iter().flatten().take(12).map(|row| {
                    json!({"id":row["id"],"cpu":row["cpu"],"memoryUsed":row["memoryUsed"],
                        "memoryTotal":row["memoryTotal"],"diskUsed":row["diskUsed"],"diskTotal":row["diskTotal"],
                        "received":row["received"],"sent":row["sent"]})
                }).collect();
                let latest = |key| value["series"][key].as_array().and_then(|series| series.last());
                Ok(json!({"machines":machines,"cpu":latest("cpu"),"memory":latest("memory"),
                    "disk":latest("disk"),"network":latest("network"),
                    "errorCount":value["errors"].as_array().map(Vec::len)}))
            }
            Ok(value) if method == "subscriptions.state" => {
                account_summary(value).map_err(Cow::Borrowed)
            }
            Ok(value) if method == "pin" => Ok(json!({"pinnedIds":value["pinnedIds"]})),
            Ok(value) if method == "delete" => Ok(json!({"postId":value["postId"]})),
            Ok(value) if method == "post" => Ok(json!({
                "postId": value["post"]["id"],
                "failedDeliveries": value["failed"].as_array().map(Vec::len)
            })),
            Ok(value) => {
                self.ask_accounts("subscriptions.state", json!({"refreshUsage":false}));
                if let Some(failed) = value["failed"].as_array().filter(|f| !f.is_empty()) {
                    Err(format_subscriptions_failed(failed))
                } else {
                    Ok(json!({}))
                }
            }
        };
        match reply {
            Ok(data) => self.surface_reply(&id, Ok(data)),
            Err(message) => self.surface_reply(&id, Err(&message)),
        }
    }
}

#[derive(serde::Deserialize)]
struct SubscriptionErrors<'a> {
    #[serde(borrow)]
    exact: Vec<&'a str>,
    #[serde(borrow)]
    prefixes: Vec<(&'a str, &'a str)>,
    #[serde(borrow)]
    suffixes: Vec<(&'a str, &'a str)>,
}

fn format_subscriptions_failed(failed: &[Value]) -> Cow<'static, str> {
    failed
        .iter()
        .filter_map(|item| item["error"].as_str())
        .find_map(subscription_error)
        .unwrap_or(Cow::Borrowed("Some account changes failed."))
}

fn subscription_error(raw: &str) -> Option<Cow<'static, str>> {
    static ERRORS: LazyLock<SubscriptionErrors<'static>> = LazyLock::new(|| {
        serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/bundled-plugins/manager/shared/subscription-errors.json"
        )))
        .expect("valid subscription error messages")
    });

    // Plugin errors can contain provider responses or user labels. Only emit known
    // messages and bounded numeric details from the first line.
    let raw = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = strip_ansi_escapes(raw);
    let line = line.strip_prefix("Error: ").unwrap_or(&line).trim();
    if let Some(&reason) = ERRORS.exact.iter().find(|&&reason| reason == line) {
        return Some(Cow::Borrowed(reason));
    }
    if let Some(reason) = ERRORS
        .prefixes
        .iter()
        .find_map(|&(prefix, reason)| line.starts_with(prefix).then_some(reason))
        .or_else(|| {
            ERRORS.suffixes.iter().find_map(|&(suffix, reason)| {
                line.ends_with(suffix).then_some(reason)
            })
        })
    {
        return Some(Cow::Borrowed(reason));
    }
    if let Some(status) = line.strip_prefix("HTTP ").and_then(|s| s.parse::<u16>().ok())
        && (400..=599).contains(&status)
    {
        return Some(Cow::Owned(format!("HTTP {status}")));
    }
    let seconds = line
        .strip_prefix("Switch cooldown active; retry in ")?
        .strip_suffix("s.")?
        .parse::<u16>()
        .ok()?;
    (seconds <= 9999).then(|| Cow::Owned(format!("Switch cooldown active; retry in {seconds}s.")))
}

fn strip_ansi_escapes(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            while let Some(next) = chars.next() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(ch);
    }
    out
}

pub(super) fn account_summary(value: Value) -> Reply {
    let state: crate::plugins::SubscriptionsStateView =
        serde_json::from_value(value).map_err(|_| "Invalid subscriptions state.")?;
    let accounts = state
        .accounts
        .iter()
        .map(|a| {
            let windows = a
                .usage
                .iter()
                .flat_map(|u| &u.windows)
                .map(|w| json!({"label":w.label,"usedPercent":w.used_percent,"resetsAt":w.resets_at}))
                .collect::<Vec<_>>();
            json!({
                "id": a.id,
                "family": a.family,
                "label": a.label,
                "status": a.status,
                "plan": a.plan,
                "disabled": a.disabled,
                "isDefault": a.is_default,
                "limitedUntil": a.limited_until,
                "ceilingHit": a.ceiling_hit,
                "agentCount": a.agent_count,
                "spent": a.spent,
                "priority": a.priority,
                "weight": a.weight,
                "windows": windows
            })
        })
        .collect::<Vec<_>>();
    let agents = state
        .agents
        .iter()
        .map(|a| {
            json!({
                "agentId": a.agent_id,
                "accountId": a.account_id,
                "pendingAccountId": a.pending_account_id,
                "pinned": a.pinned
            })
        })
        .collect::<Vec<_>>();
    Ok(json!({
        "accounts": accounts,
        "agents": agents,
        "autoSwitch": state.auto_switch,
        "strategy": state.routing_strategy
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::band::{Mood, SoundStyle};
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::config::AppConfig;
    use crate::plugins::PluginListItem;
    use crate::protocol::ServerInfo;
    use crate::theme::ThemeKind;
    use crate::ui::visual_ask::model::VisualAskKind;

    fn test_window() -> (AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            crate::config::DEFAULT_DAEMON_URL.into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            AppConfig::default(),
        );
        state.connection = ConnectionState::Connected(ServerInfo::default());
        (state, sent)
    }

    fn dispatch(
        state: &mut AppState,
        sent: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        ctx: &egui::Context,
        payload: Value,
    ) -> Value {
        while sent.try_recv().is_ok() {}
        let req = ManagerUiAction {
            id: "req-1".into(),
            kind: "surface".into(),
            payload,
        };
        state.apply_surface(ctx, &req);
        let mut reply = None;
        while let Ok(cmd) = sent.try_recv() {
            if let UiCommand::PluginRpc { method, input, .. } = cmd
                && method == "manager.ui.reply"
                && input["id"] == "req-1"
            {
                reply = Some(input["result"].clone());
            }
        }
        reply.expect("expected manager.ui.reply")
    }

    #[test]
    fn arena_inspect_withholds_blind_assignments_until_reveal() {
        let (mut state, mut sent) = test_window();
        state.workspaces.insert("ws".into(), crate::protocol::WorkspaceDescriptor {
            id: "ws".into(), workspace_directory: Some("/repo".into()), ..Default::default()
        });
        state.selected_workspace_id = Some("ws".into());
        state.arena.open_in_workspace(Some("ws"));
        let choices: Vec<_> = ["lumen", "ember"].into_iter().map(|provider| {
            state.providers.push(crate::protocol::ProviderSnapshotEntry {
                provider: provider.into(), ..Default::default()
            });
            crate::arena::ModelChoice { provider: provider.into(), ..Default::default() }
        }).collect();
        let session = state.arena.session_mut(Some("ws"));
        session.blind_mode = true;
        session.blind_choices = choices;
        let ctx = egui::Context::default();
        let launched = state.manager_arena("arena_launch", &json!({"workspaceId":"ws","prompt":"Question"})).unwrap();
        assert_eq!(launched["mode"], "blind");
        assert_eq!(std::iter::from_fn(|| sent.try_recv().ok()).filter(|cmd| {
            matches!(cmd, UiCommand::ArenaCreate { .. })
        }).count(), 2);
        let mut inspect = |state: &mut AppState| dispatch(state, &mut sent, &ctx, json!({
            "domain":"views","action":"arena_inspect","workspaceId":"ws"
        }));
        let masked = inspect(&mut state);
        let serialized = masked.to_string();
        for hidden in ["lumen", "ember", "agentId", "blindSeed", "choice"] {
            assert!(!serialized.contains(hidden), "{hidden}: {serialized}");
        }
        assert!(serialized.contains("Response A"));
        assert!(serialized.contains("Response B"));
        state.arena.session_mut(Some("ws")).round.as_mut().unwrap().blind.as_mut().unwrap().revealed = true;
        let revealed = inspect(&mut state).to_string();
        for expected in ["lumen", "ember", "blindSeed"] {
            assert!(revealed.contains(expected), "{expected}: {revealed}");
        }
    }

    #[test]
    fn an_unknown_agent_status_names_the_server() {
        for name in ["Paseo", "The server"] {
            let error = subscription_error(&format!("Error: {name} couldn't say what the agent is doing (timeout)"));
            assert_eq!(
                error.as_deref(),
                Some("The server couldn't determine the agent's status. Check the agent before retrying."),
                "{name}"
            );
        }
    }

    #[test]
    fn vibe_options_supports_reggae_all_ten_styles_and_full_resolved_readback() {
        let ctx = egui::Context::default();
        let (mut state, mut sent) = test_window();

        // Fails cleanly when Vibe Mode is not running.
        let closed = dispatch(
            &mut state,
            &mut sent,
            &ctx,
            json!({ "domain": "views", "action": "vibe_options", "musicStyle": "Reggae" }),
        );
        assert_eq!(closed["ok"], false);

        state.enter_vibe_mode(&ctx);

        // Live regression case: Reggae music style with resolved readback.
        let reggae = dispatch(
            &mut state,
            &mut sent,
            &ctx,
            json!({ "domain": "views", "action": "vibe_options", "musicStyle": "Reggae" }),
        );
        assert_eq!(reggae["ok"], true);
        assert_eq!(reggae["data"]["musicStyle"], "Reggae");
        assert_eq!(reggae["data"]["currentStyle"], "Reggae");
        assert_eq!(state.vibe.band.style(), SoundStyle::Reggae);
        let styles = reggae["data"]["availableStyles"].as_array().unwrap();
        assert_eq!(styles.len(), SoundStyle::ALL.len() + 1);
        assert!(styles.contains(&json!("Epic")));

        // Every named style and Random succeed and update state.
        for style in SoundStyle::ALL {
            let reply = dispatch(
                &mut state,
                &mut sent,
                &ctx,
                json!({ "domain": "views", "action": "vibe_options", "musicStyle": style.label() }),
            );
            assert_eq!(reply["ok"], true, "style {}", style.label());
            assert_eq!(reply["data"]["musicStyle"], style.label());
            assert_eq!(reply["data"]["currentStyle"], style.label());
            assert_eq!(state.vibe.band.style(), style);
        }
        let random = dispatch(
            &mut state,
            &mut sent,
            &ctx,
            json!({ "domain": "views", "action": "vibe_options", "musicStyle": "Random" }),
        );
        assert_eq!(random["ok"], true);
        assert_eq!(random["data"]["musicStyle"], "Random");
        assert_eq!(random["data"]["currentStyle"], SoundStyle::ALL.last().unwrap().label());

        // Mood, layout, sound, volume, handsFree, syncResources, potato + read-only readback.
        let full = dispatch(
            &mut state,
            &mut sent,
            &ctx,
            json!({
                "domain": "views",
                "action": "vibe_options",
                "musicStyle": "Reggae",
                "mood": "Ember",
                "layout": "stream",
                "sound": false,
                "volume": 7,
                "handsFree": true,
                "syncResources": false,
                "potato": true,
            }),
        );
        assert_eq!(full["ok"], true);
        assert_eq!(full["data"]["musicStyle"], "Reggae");
        assert_eq!(full["data"]["mood"], "Ember");
        assert_eq!(full["data"]["layout"], "stream");
        assert_eq!(full["data"]["sound"], false);
        assert_eq!(full["data"]["volume"], 7);
        assert_eq!(full["data"]["handsFree"], true);
        assert_eq!(full["data"]["syncResources"], false);
        assert_eq!(full["data"]["potato"], true);
        assert_eq!(full["data"]["active"], true);

        // Pure readback with no mutation keys returns resolved state.
        let readback = dispatch(
            &mut state,
            &mut sent,
            &ctx,
            json!({ "domain": "views", "action": "vibe_options" }),
        );
        assert_eq!(readback["ok"], true);
        assert_eq!(readback["data"]["musicStyle"], "Reggae");
        assert_eq!(readback["data"]["mood"], "Ember");
        assert_eq!(readback["data"]["volume"], 7);

        // Invalid values are rejected cleanly.
        for bad in [
            json!({ "domain": "views", "action": "vibe_options", "musicStyle": "Dubstep" }),
            json!({ "domain": "views", "action": "vibe_options", "mood": "Neon" }),
            json!({ "domain": "views", "action": "vibe_options", "layout": "grid" }),
            json!({ "domain": "views", "action": "vibe_options", "volume": 11 }),
            json!({ "domain": "views", "action": "vibe_options", "musicStyle": "Classic", "syncResources": true }),
        ] {
            let reply = dispatch(&mut state, &mut sent, &ctx, bad.clone());
            assert_eq!(reply["ok"], false, "expected rejection for {bad}");
        }
    }

    #[test]
    fn repo_install_requires_a_supported_daemon_and_only_dispatches_once() {
        let ctx = egui::Context::default();
        for action in ["install_plugin", "link_plugin"] {
            let (mut state, mut sent) = test_window();
            let payload = json!({"domain":"system","action":action,"pluginId":"gust","path":"/plugins/gust","confirm":true});
            assert_eq!(dispatch(&mut state, &mut sent, &ctx, payload.clone())["ok"], false);
            let mut info = ServerInfo::default();
            info.features.plugin_source_installation = true;
            state.connection = ConnectionState::Connected(info);
            assert_eq!(dispatch(&mut state, &mut sent, &ctx, payload.clone())["data"]["installRequested"], true);
            assert_eq!(state.gallery.installing.as_deref(), Some("/plugins/gust"));
            assert_eq!(dispatch(&mut state, &mut sent, &ctx, payload)["ok"], false);
        }
    }

    #[test]
    fn newly_exposed_layout_views_and_system_controls_respect_guards_and_readback() {
        let ctx = egui::Context::default();
        let (mut state, mut sent) = test_window();
        state.plugins.push(PluginListItem {
            id: "sortie".into(),
            enabled: true,
            ..Default::default()
        });

        // Sidebar, explorer, focus mode, window state, zoom.
        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "set_sidebar", "visible": false }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["sidebarOpen"], false);

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "set_explorer", "visible": true }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["explorerOpen"], true);

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "set_focus_mode", "enabled": true }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["focusMode"], true);

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "set_window_state", "windowState": "maximize" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["windowState"], "maximize");

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "zoom", "zoomAction": "in" }));
        assert_eq!(r["ok"], true);
        assert!(r["data"]["zoomPercent"].as_i64().unwrap() > 100);
        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": "zoom", "zoomAction": "reset" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["zoomPercent"], 100);

        // Closing several tabs is refused without confirm: true.
        for action in ["close_other_tabs", "close_tabs_left", "close_tabs_right"] {
            let unconfirmed = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "layout", "action": action }));
            assert_eq!(unconfirmed["ok"], false, "{action} must require confirmation");
        }

        // open_view, find_in_chat, sidebar_filter, visual_ask_playground, setup_wizard, feature_tour, add_project, command_palette.
        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "open_view", "view": "settings", "section": "voice" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["activeView"], "settings");

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "find_in_chat", "open": true, "query": "reggae" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["open"], true);
        assert_eq!(r["data"]["query"], "reggae");

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "sidebar_filter", "query": "alpha", "matchingTabsOnly": true }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["query"], "alpha");
        assert_eq!(r["data"]["matchingTabsOnly"], true);

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "visual_ask_playground", "widget": "motion_curve", "reset": true }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["widget"], "motion_curve");
        assert_eq!(r["data"]["availableWidgets"].as_array().unwrap().len(), VisualAskKind::ALL.len());
        assert!(r["data"]["availableWidgets"].as_array().unwrap().iter().any(|v| v == "chart"));

        // YOLO status + confirm-gated enable + unguarded disable.
        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "yolo_status" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["enabled"], false);
        let unconfirmed = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "yolo_set", "enabled": true, "minutes": 10 }));
        assert_eq!(unconfirmed["ok"], false);
        assert!(!state.yolo_mode);
        let confirmed = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "yolo_set", "enabled": true, "minutes": 10, "confirm": true }));
        assert_eq!(confirmed["ok"], true);
        assert_eq!(confirmed["data"]["enabled"], true);
        let disabled = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "yolo_set", "enabled": false }));
        assert_eq!(disabled["ok"], true);
        assert_eq!(disabled["data"]["enabled"], false);

        let remove = json!({ "domain": "system", "action": "remove_plugin", "pluginId": "sortie", "confirm": true });
        assert_eq!(dispatch(&mut state, &mut sent, &ctx, remove)["ok"], false);
        if let ConnectionState::Connected(info) = &mut state.connection {
            info.features.plugin_storage = true;
        }
        for action in ["install_plugin", "link_plugin", "remove_plugin", "enable_plugin", "disable_plugin"] {
            let mut req = json!({"domain":"system","action":action,"pluginId":"sortie","path":"/tmp/sortie"});
            assert_eq!(dispatch(&mut state, &mut sent, &ctx, req.clone())["ok"], false);
            req["confirm"] = json!(true);
            req["dryRun"] = json!(true);
            assert_eq!(dispatch(&mut state, &mut sent, &ctx, req.clone())["ok"], false);
            if !matches!(action, "install_plugin" | "link_plugin") {
                req["dryRun"] = json!(false);
                assert_eq!(dispatch(&mut state, &mut sent, &ctx, req)["data"]["requested"], action);
            }
        }

        // Guarded reload_plugin + arena_stop.
        let unconfirmed = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "system", "action": "reload_plugin", "pluginId": "sortie" }));
        assert_eq!(unconfirmed["ok"], false);
        let confirmed = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "system", "action": "reload_plugin", "pluginId": "sortie", "confirm": true }));
        assert_eq!(confirmed["ok"], true);
        assert_eq!(confirmed["data"]["reloadRequested"], true);

        let unconfirmed_arena = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "arena_stop" }));
        assert_eq!(unconfirmed_arena["ok"], false);

        let r = dispatch(&mut state, &mut sent, &ctx, json!({ "domain": "views", "action": "command_palette", "query": "vibe", "scope": "all" }));
        assert_eq!(r["ok"], true);
        assert_eq!(r["data"]["open"], true);
        assert_eq!(r["data"]["query"], "vibe");
    }

    #[test]
    fn plugin_surface_schema_matches_vibe_styles_moods_and_visual_ask_widgets() {
        let surface_ts = include_str!("../../bundled-plugins/manager/shared/surface.ts");
        for style in SoundStyle::ALL {
            assert!(
                surface_ts.contains(&format!("\"{}\"", style.label())),
                "SoundStyle `{}` missing from plugins/manager/shared/surface.ts",
                style.label()
            );
        }
        assert!(surface_ts.contains("\"Random\""));
        for mood in Mood::ALL {
            assert!(
                surface_ts.contains(&format!("\"{}\"", mood.label())),
                "Mood `{}` missing from plugins/manager/shared/surface.ts",
                mood.label()
            );
        }
        for kind in VisualAskKind::ALL {
            assert!(
                surface_ts.contains(&format!("\"{}\"", kind.key())),
                "VisualAskKind `{}` missing from plugins/manager/shared/surface.ts",
                kind.key()
            );
        }
    }
}
