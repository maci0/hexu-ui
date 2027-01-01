use super::test_ctx_and_state;
use crate::protocol::{AgentSnapshot, ServerFeatures, ServerInfo, WorkspaceDescriptor};
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState, ExplorerTab};
use crate::ui::app_frame::render_phone_test;
use egui::accesskit::{Action, Node, Role, TreeUpdate};
use egui::{
    Event, FullOutput, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, TouchPhase, Vec2, pos2,
    vec2,
};
use hexu_navigation_api::{DestinationGroup, DestinationId, View};

const WORKSPACE: &str = "parity-workspace";
const AGENT: &str = "Phone parity chat";

struct Phone {
    ctx: egui::Context,
    state: AppState,
    screen: Rect,
}

impl Phone {
    fn new(size: Vec2) -> Self {
        let (ctx, mut state) = test_ctx_and_state();
        ctx.enable_accesskit();
        state.daemon_url = "ws://phone-parity.invalid/ws".into();
        state.config.animate_interface = false;
        state.config.setup_pending = false;
        state.show_left_sidebar = true;
        state.show_right_explorer = false;
        state.connection = ConnectionState::Connected(ServerInfo {
            server_id: "phone-parity".into(),
            hostname: "Phone parity daemon".into(),
            features: ServerFeatures {
                mcp_lifecycle: true,
                plugin_registry: true,
                workspace_board: true,
                network_tunnel: true,
                ..Default::default()
            },
            ..Default::default()
        });
        let workspace = WorkspaceDescriptor {
            id: WORKSPACE.into(),
            name: "Phone parity workspace".into(),
            workspace_directory: Some("/synthetic/phone-parity".into()),
            ..Default::default()
        };
        state.workspaces.insert(workspace.id.clone(), workspace);
        state.rebuild_sorted_workspaces();
        let agents = [("agent-0", AGENT), ("agent-1", "Second parity chat")];
        for (id, title) in agents {
            let agent = AgentSnapshot {
                id: id.into(),
                title: Some(title.into()),
                provider: "claude".into(),
                cwd: "/synthetic/phone-parity".into(),
                status: "idle".into(),
                workspace_id: Some(WORKSPACE.into()),
                ..Default::default()
            };
            state
                .agents
                .insert(id.into(), AgentEntry::from_snapshot(agent, None));
            state.select_agent(id.into());
        }
        state.rebuild_sorted_agents();
        state.select_agent("agent-0".into());
        state.selected_workspace_id = Some(WORKSPACE.into());
        state.manager.agent_id = Some("agent-0".into());
        state.config.manager_pinned = false;
        state.browser.handle = Some(crate::browser::BrowserHandle::for_tests().0);
        state.provider_subagents.insert(
            "agent-0".into(),
            vec![crate::protocol::ProviderSubagentDescriptor {
                parent_agent_id: "agent-0".into(),
                ..Default::default()
            }],
        );
        state.config.experimental_aot_plugins = true;
        state.plugins = [
            "subscriptions",
            "alias",
            "cleanup",
            "sortie",
            crate::cua::PLUGIN,
            crate::manager::PLUGIN,
            "parity-example",
        ]
        .map(|id| crate::plugins::PluginListItem {
            id: id.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        })
        .into();
        state.aot_plugins.show_output(
            "parity-example",
            serde_json::json!({
                "screens": [{ "id": "parity", "title": "Parity plugin screen",
                    "tree": { "kind": "text", "text": "Rendered parity plugin body" } }]
            }),
        );
        Self {
            ctx,
            state,
            screen: Rect::from_min_size(Pos2::ZERO, size),
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> FullOutput {
        self.state.changes.everything();
        let mut output = self.ctx.run_ui(
            RawInput {
                screen_rect: Some(self.screen),
                events,
                ..Default::default()
            },
            |ui| {
                render_phone_test(ui, &mut self.state);
            },
        );
        output.textures_delta.clear();
        output
    }

    fn tree(&mut self) -> TreeUpdate {
        self.frame(Vec::new())
            .platform_output
            .accesskit_update
            .expect("phone accessibility tree")
    }

    fn painted(&mut self, text: &str) -> Option<Pos2> {
        self.frame(Vec::new()).shapes.iter().find_map(|clipped| {
            let center = text_center(&clipped.shape, text)?;
            let center = clipped.transform_after_tessellation * center;
            clipped.clip_rect.contains(center).then_some(center)
        })
    }

    fn button(&mut self, label: &str) -> Option<Rect> {
        self.button_where(label, |_| true)
    }

    fn button_where(&mut self, label: &str, at: impl Fn(Rect) -> bool) -> Option<Rect> {
        let tree = self.tree();
        tree.nodes.iter().find_map(|(_, node)| {
            if node.label() != Some(label)
                || node.is_disabled()
                || !node.supports_action(Action::Click)
            {
                return None;
            }
            let rect = bounds(node)?;
            (self.screen.contains(rect.center()) && at(rect)).then_some(rect)
        })
    }

    fn tap(&mut self, label: &str) {
        let rect = self
            .button(label)
            .unwrap_or_else(|| panic!("missing visible phone button {label}"));
        self.tap_at(rect.center());
    }

    fn tap_at(&mut self, position: Pos2) {
        self.frame(vec![
            touch(TouchPhase::Start, position),
            Event::PointerMoved(position),
            pointer(position, true),
        ]);
        self.frame(vec![
            touch(TouchPhase::End, position),
            pointer(position, false),
            Event::PointerGone,
        ]);
        self.frame(Vec::new());
    }

    fn swipe(&mut self, from: Pos2, to: Pos2) {
        self.frame(vec![
            touch(TouchPhase::Start, from),
            Event::PointerMoved(from),
            pointer(from, true),
        ]);
        for step in 1..=5 {
            let position = from.lerp(to, step as f32 / 5.0);
            self.frame(vec![
                touch(TouchPhase::Move, position),
                Event::PointerMoved(position),
            ]);
        }
        // Let the touch settle so inertia cannot move a row between measuring and tapping it.
        for _ in 0..8 {
            self.frame(vec![touch(TouchPhase::Move, to), Event::PointerMoved(to)]);
        }
        self.frame(vec![
            touch(TouchPhase::End, to),
            pointer(to, false),
            Event::PointerGone,
        ]);
    }

    fn press(&mut self, key: Key) {
        for pressed in [true, false] {
            self.frame(vec![Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            }]);
        }
    }

    fn open_tools(&mut self, group: DestinationGroup) {
        let tools = self
            .button_where("Tools", |rect| rect.top() < 72.0)
            .expect("Tools in the phone toolbar");
        self.tap_at(tools.center());
        assert!(
            self.button("Close tools").is_some(),
            "the phone opens its Tools sheet"
        );
        self.switch_group(group);
    }

    fn switch_group(&mut self, group: DestinationGroup) {
        let name = match group {
            DestinationGroup::Workspace => return,
            DestinationGroup::Explorer => "Explorer",
            DestinationGroup::Management => "Management",
            DestinationGroup::Tools => "Tools",
            DestinationGroup::Help => "Help",
        };
        let chip = self
            .button_where(name, |rect| rect.top() >= 72.0)
            .unwrap_or_else(|| panic!("missing {name} category"));
        self.tap_at(chip.center());
    }

    fn route(&mut self, label: &str, enabled: bool) -> Rect {
        for _ in 0..10 {
            let output = self.frame(Vec::new());
            let tree = output
                .platform_output
                .accesskit_update
                .expect("phone accessibility tree");
            let header = tree
                .nodes
                .iter()
                .find_map(|(_, node)| {
                    (node.label() == Some("Close tools"))
                        .then(|| bounds(node))
                        .flatten()
                })
                .expect("the route is in the Tools sheet");
            let row = tree.nodes.iter().find_map(|(_, node)| {
                (node.label() == Some(label) && node.is_disabled() != enabled)
                    .then(|| bounds(node))
                    .flatten()
                    .filter(|rect| {
                        rect.height() >= 44.0 && rect.width() >= self.screen.width() * 0.65
                    })
            });
            let title = label.split_once(". ").map_or(label, |(title, _)| title);
            if let Some(row) = row.filter(|row| {
                output.shapes.iter().any(|shape| {
                    shape.clip_rect.contains(row.center())
                        && text_center(&shape.shape, title).is_some_and(|text| {
                            row.contains(shape.transform_after_tessellation * text)
                        })
                })
            }) {
                return row;
            }
            let scroll = tree
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    (node.role() == Role::ScrollBar)
                        .then(|| bounds(node))
                        .flatten()
                        .filter(|rect| {
                            rect.top() >= header.bottom() && rect.height() > rect.width()
                        })
                })
                .max_by(|first, second| first.height().total_cmp(&second.height()));
            let Some(scroll) = scroll else { continue };
            let from = pos2(self.screen.center().x, scroll.bottom() - 16.0);
            let to = pos2(from.x, from.y - (scroll.height() * 0.6).min(180.0));
            if row.is_some_and(|rect| rect.center().y < scroll.top()) {
                self.swipe(to, from);
            } else {
                self.swipe(from, to);
            }
        }
        let rendered: Vec<_> = self
            .tree()
            .nodes
            .into_iter()
            .filter_map(|(_, node)| {
                node.label()
                    .filter(|name| name.starts_with(label))
                    .map(str::to_owned)
            })
            .collect();
        panic!(
            "cannot reach {label} by touch on {:?}: {rendered:?}",
            self.screen.size()
        );
    }

    fn tap_route(&mut self, label: &str) {
        let row = self.route(label, true);
        self.tap_at(row.center());
        assert!(
            self.button("Close tools").is_none(),
            "the {label} route closes the directory"
        );
    }
}

fn bounds(node: &Node) -> Option<Rect> {
    let bounds = node.bounds()?;
    Some(Rect::from_min_max(
        pos2(bounds.x0 as f32, bounds.y0 as f32),
        pos2(bounds.x1 as f32, bounds.y1 as f32),
    ))
}

fn text_center(shape: &egui::Shape, label: &str) -> Option<Pos2> {
    match shape {
        egui::Shape::Text(text) if text.galley.text() == label => {
            Some(text.pos + text.galley.size() * 0.5)
        }
        egui::Shape::Vec(shapes) => shapes.iter().find_map(|shape| text_center(shape, label)),
        _ => None,
    }
}

fn touch(phase: TouchPhase, pos: Pos2) -> Event {
    Event::Touch {
        device_id: egui::TouchDeviceId(0),
        id: egui::TouchId(0),
        phase,
        pos,
        force: None,
    }
}

fn pointer(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn mounted_phone_directory_reaches_all_host_views() {
    let catalog = crate::connection::navigation_catalog()
        .expect("workspace.navigation from the shipped UI profile");
    let mut reached = Vec::new();
    for destination in catalog.destinations() {
        let DestinationId::View(view) = destination.id else {
            continue;
        };
        let mut phone = Phone::new(vec2(390.0, 844.0));
        phone.open_tools(destination.group);
        if view == View::Terminal && !cfg!(hexu_ui_ghostty) {
            let row = phone.route("Terminal. This build has no terminal renderer", false);
            phone.tap_at(row.center());
            assert!(
                phone.button("Close tools").is_some(),
                "the unavailable terminal must not leave Tools"
            );
            continue;
        }
        let label = if view == View::AotPlugin {
            "Parity plugin screen"
        } else {
            destination.label
        };
        phone.tap_route(label);
        assert!(
            !phone.state.show_left_sidebar,
            "{label} must present its content"
        );
        assert!(
            !phone.state.show_right_explorer,
            "{label} must show a page instead of Explorer"
        );
        assert!(
            phone.button("Workspaces").is_some(),
            "{label} must allow return to Workspaces"
        );
        if view == View::AotPlugin {
            assert!(phone.painted("Rendered parity plugin body").is_some());
        }
        reached.push(phone.state.active_view);
    }

    for view in ActiveView::ALL {
        if view != ActiveView::Terminal || cfg!(hexu_ui_ghostty) {
            assert!(
                reached.contains(&view),
                "no rendered phone route reached {view:?}"
            );
        }
    }
}

#[test]
fn mounted_phone_directory_opens_and_closes_each_explorer_tab() {
    let catalog = crate::connection::navigation_catalog().unwrap();
    let mut reached = Vec::new();
    for destination in catalog.destinations() {
        let DestinationId::Explorer(_) = destination.id else {
            continue;
        };
        let mut phone = Phone::new(vec2(390.0, 844.0));
        phone.open_tools(destination.group);
        phone.tap_route(destination.label);
        assert!(
            phone.state.show_right_explorer && !phone.state.show_left_sidebar,
            "{} must present Explorer",
            destination.label
        );
        reached.push(phone.state.explorer.active_tab);
        phone.tap("Back to page");
        assert!(!phone.state.show_right_explorer);
        assert_eq!(phone.state.active_view, ActiveView::Conversation);
        assert_eq!(phone.state.selected_agent_id.as_deref(), Some("agent-0"));
    }

    for tab in [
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
    ] {
        assert!(
            reached.contains(&tab),
            "no rendered phone route reached Explorer {tab:?}"
        );
    }
}

#[test]
fn narrow_phone_uses_touch_for_tools_and_explains_missing_workspace() {
    for size in [vec2(320.0, 568.0), vec2(360.0, 640.0)] {
        let mut phone = Phone::new(size);
        let controls = ["Tools", "Change connection"].map(|name| {
            let rect = phone
                .button_where(name, |rect| rect.top() < 72.0)
                .unwrap_or_else(|| panic!("missing toolbar control {name} at {size:?}"));
            assert!(
                phone.screen.contains_rect(rect),
                "toolbar control {name} clips at {size:?}"
            );
            assert!(
                rect.width() >= 44.0 && rect.height() >= 44.0,
                "{name} has too little touch area"
            );
            rect
        });
        assert!(
            !controls[0].intersects(controls[1]),
            "touch targets overlap at {size:?}"
        );

        phone.state.selected_workspace_id = None;
        phone.state.selected_agent_id = None;
        phone.open_tools(DestinationGroup::Help);
        phone.switch_group(DestinationGroup::Explorer);
        for label in ["Files", "Changes", "Tasks"] {
            assert!(
                phone.painted(label).is_some(),
                "Explorer hides {label} at {size:?}"
            );
        }
        let disabled = phone.route("Files. Select a workspace first", false);
        phone.tap_at(disabled.center());
        assert!(phone.button("Close tools").is_some());
        assert!(!phone.state.show_right_explorer);
        phone.switch_group(DestinationGroup::Help);
        assert!(phone.painted("Bug reports").is_some());
        phone.tap("Close tools");

        phone.state.selected_workspace_id = Some(WORKSPACE.into());
        phone.state.select_agent("agent-0".into());
        phone.open_tools(DestinationGroup::Explorer);
        phone.tap_route("Files");
        assert_eq!(phone.state.explorer.active_tab, ExplorerTab::Files);
        assert!(phone.state.show_right_explorer);
    }
}

#[test]
fn phone_tab_switcher_selects_another_chat() {
    let mut phone = Phone::new(vec2(320.0, 568.0));
    phone.state.manager.agent_id = None;
    phone.open_tools(DestinationGroup::Workspace);
    let switcher = phone.route("Switch tabs", true);
    phone.tap_at(switcher.center());
    let chat = phone.route("Second parity chat", true);
    assert!(chat.height() >= 44.0);
    phone.tap_at(chat.center());
    assert_eq!(phone.state.selected_agent_id.as_deref(), Some("agent-1"));
    assert_eq!(phone.state.active_view, ActiveView::Conversation);
    assert!(!phone.state.show_left_sidebar);
    phone.tap(AGENT);
    assert_eq!(phone.state.selected_agent_id.as_deref(), Some("agent-0"));
}

#[test]
fn phone_runs_the_shared_command_palette_and_can_leave_offline_settings() {
    let mut phone = Phone::new(vec2(320.0, 568.0));
    phone.state.connection = ConnectionState::Disconnected(String::new());
    phone.open_tools(DestinationGroup::Tools);
    phone.tap_route("Command palette");
    assert!(phone.state.command_center.open);
    phone.frame(vec![Event::Text("Settings".into())]);
    phone.press(Key::Enter);
    assert_eq!(phone.state.active_view, ActiveView::Settings);
    assert!(!phone.state.command_center.open);
    assert!(
        !phone.state.show_left_sidebar,
        "the palette must expose its destination"
    );
    phone.tap("Workspaces");
    assert!(
        phone.state.show_left_sidebar,
        "the library is available while disconnected"
    );
}

#[test]
fn phone_settings_search_opens_mcp_from_a_narrow_viewport() {
    let mut phone = Phone::new(vec2(360.0, 640.0));
    phone.open_tools(DestinationGroup::Management);
    phone.tap_route("Settings");
    let search = phone
        .painted("Search all settings")
        .expect("Settings search is visible");
    phone.tap_at(search);
    phone.frame(vec![Event::Text("MCP".into())]);
    phone.press(Key::Enter);
    assert!(
        phone
            .painted("Preview MCP servers configured on this host.")
            .is_some(),
        "the search shows the real MCP panel"
    );
}
