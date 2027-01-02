use super::*;
use crate::ask::Ask;
use crate::protocol::{AgentSnapshot, ServerFeatures, ServerInfo, WorkspaceDiffStat};
use crate::state::{ActiveView, AgentEntry};
use egui::{Event, PointerButton, Rect};
use serde_json::json;

struct Page {
    ctx: egui::Context,
    state: AppState,
}

impl Page {
    fn new(count: usize) -> Self {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        state.open_view(ActiveView::Sweep);
        state.connection = ConnectionState::Connected(Default::default());
        state.frame_now_secs = 100 * DAY;
        for n in 0..count {
            let ws = WorkspaceDescriptor {
                id: format!("w{n:04}"),
                name: format!("Branch {n}"),
                git_runtime: (n < 2).then(|| json!({"isDirty": n == 1})),
                ..Default::default()
            };
            state.workspaces.insert(ws.id.clone(), ws);
        }
        state.rebuild_sorted_workspaces();
        let mut page = Self { ctx, state };
        page.pass(vec![]);
        page
    }

    fn pass(&mut self, events: Vec<Event>) -> Vec<(String, Pos2)> {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1120.0, 820.0)));
        let input = egui::RawInput { screen_rect, events, ..Default::default() };
        let mut out = self.ctx.run_ui(input, |ui| show(ui, &mut self.state));
        let tree = out.platform_output.accesskit_update.take().unwrap();
        let nodes = tree.nodes.iter().filter_map(|(_, node)| {
            let (label, at) = (node.label().or(node.value())?, node.bounds()?);
            Some((label.to_owned(), Pos2::new((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0)))
        }).collect();
        out.drop_without_applying_deltas();
        nodes
    }

    fn position(&mut self, label: &str) -> Pos2 {
        let nodes = self.pass(vec![]);
        nodes.iter().find(|(text, _)| text.starts_with(label)).unwrap_or_else(|| panic!("{label} missing from {nodes:?}")).1
    }

    fn click(&mut self, pos: Pos2) {
        self.pass(vec![Event::PointerMoved(pos)]);
        for pressed in [true, false] {
            self.pass(vec![Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }]);
        }
        self.pass(vec![]);
    }

    fn key(&mut self, key: Key) {
        self.pass(vec![key_event(key, true)]);
        self.pass(vec![key_event(key, false)]);
    }
}

fn key_event(key: Key, pressed: bool) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
}

#[test]
fn browsing_wraps_and_jumps_without_judging() {
    let mut page = Page::new(4);
    for (key, id) in [(Key::ArrowLeft, "w0003"), (Key::N, "w0000"), (Key::ArrowRight, "w0001")] {
        page.key(key);
        assert_eq!(page.state.sweep.current(), Some(id));
    }
    let row = page.position("Review Branch 3");
    page.click(row);
    assert_eq!(page.state.sweep.current(), Some("w0003"));
    page.state.workspaces_version += 1;
    page.pass(vec![]);
    assert_eq!(page.state.sweep.current(), Some("w0003"));
    assert!(page.state.sweep_later.is_empty());
    assert_eq!(page.state.sweep.reviewed(), 0);
    page.key(Key::O);
    assert_eq!(page.state.selected_workspace_id.as_deref(), Some("w0003"));
    assert_eq!(page.state.active_view, ActiveView::Conversation);
}

#[test]
fn undo_restores_deadlines_and_reopens_the_completed_queue() {
    let mut page = Page::new(2);
    let now = page.state.frame_now_secs;
    page.state.sweep_later.insert("w0000".into(), now - DAY);
    let version = page.state.sweep_version;
    page.key(Key::K);
    page.key(Key::S);
    assert_eq!(page.state.sweep_later["w0000"], now + KEEP);
    assert_eq!(page.state.sweep_later["w0001"], now + WEEK);
    page.position("All caught up!");
    page.position("2 reviewed");
    page.key(Key::Z);
    assert_eq!(page.state.sweep.current(), Some("w0001"));
    assert!(!page.state.sweep_later.contains_key("w0001"));
    page.key(Key::Z);
    assert_eq!(page.state.sweep.current(), Some("w0000"));
    assert_eq!(page.state.sweep_later["w0000"], now - DAY);
    assert_eq!(page.state.sweep_version, version + 4);
    assert_eq!(page.state.sweep.reviewed(), 0);
    assert_eq!(page.state.sweep.kept, 0);
}

#[test]
fn filters_use_working_tree_status_and_leave_unknown_checkouts_unclassified() {
    let mut page = Page::new(3);
    page.state.workspaces.get_mut("w0000").unwrap().diff_stat = Some(WorkspaceDiffStat { additions: 44, deletions: 0 });
    let snapshot = AgentSnapshot { id: "a".into(), workspace_id: Some("w0000".into()), status: "idle".into(), ..Default::default() };
    page.state.agents.insert("a".into(), AgentEntry::from_snapshot(snapshot, None));
    page.state.rebuild_sorted_agents();
    for (label, id, count) in [("Clean", "w0000", 1), ("No agents", "w0001", 2), ("Has changes", "w0001", 1)] {
        let button = page.position(label);
        page.click(button);
        assert_eq!(page.state.sweep.current(), Some(id));
        assert_eq!(page.state.sweep.queue.len(), count);
        assert_eq!(page.state.sweep.left, 3);
    }
    page.key(Key::S);
    page.position("No matches");
    let button = page.position("Show all");
    page.click(button);
    assert_eq!(page.state.sweep.queue.len(), 2);
    page.key(Key::Z);
    assert_eq!(page.state.sweep.current(), Some("w0001"));
}

#[test]
fn a_double_click_or_held_key_decides_only_once() {
    let mut page = Page::new(5);
    let keep = page.position("Keep");
    page.click(keep);
    page.click(keep);
    assert_eq!(page.state.sweep.kept, 1);
    for _ in 0..3 {
        page.pass(vec![key_event(Key::S, true)]);
    }
    page.pass(vec![]);
    assert_eq!(page.state.sweep.reviewed(), 2);
    page.state.command_center.open = true;
    page.key(Key::K);
    assert_eq!(page.state.sweep.reviewed(), 2);
}

#[test]
fn archiving_waits_for_consent_and_counts_only_successes() {
    let mut page = Page::new(3);
    let features = ServerFeatures { workspace_archive_warnings: true, ..Default::default() };
    page.state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
    page.key(Key::A);
    page.key(Key::K);
    assert_eq!(page.state.sweep.reviewed(), 0);
    page.state.answer_loss_question(false);
    assert_eq!(page.state.workspaces.len(), 3);
    for success in [false, true] {
        page.key(Key::A);
        let id = page.state.sweep.current().unwrap().to_owned();
        let ask = Ask::InspectArchive { removal: crate::loss::Removal::Workspace(id.clone()), workspace_ids: vec![id.clone()] };
        page.state.take_answer(ask, Ok(json!({"results":[{"workspaceId":id,"warnings":[]}]})));
        assert!(page.state.loss_question.is_some());
        page.state.answer_loss_question(true);
        assert_eq!(page.state.sweep.archived, 0);
        assert!(page.state.sweep.pending.contains(&id));
        let result = if success { Ok(json!({})) } else { Err("Refused".into()) };
        page.state.take_answer(Ask::ArchiveWorkspace { workspace_id: id.clone(), force: false }, result);
        assert_eq!(page.state.workspaces.contains_key(&id), !success);
        assert_eq!(page.state.sweep.archived, usize::from(success));
        assert!(page.state.sweep.pending.is_empty());
    }
}

#[test]
fn only_visible_queue_rows_are_built() {
    let mut page = Page::new(1000);
    let queue = page.state.sweep.queue.as_ptr();
    let rows = page.pass(vec![]).into_iter().filter(|(label, _)| label.starts_with("Review Branch")).count();
    assert!((1..=14).contains(&rows), "{rows} rows");
    assert_eq!(page.state.sweep.queue.as_ptr(), queue, "unchanged frames reuse the queue");
}

#[test]
fn a_visit_or_a_live_status_change_removes_the_card() {
    let mut page = Page::new(3);
    page.state.selected_workspace_id = Some("w0000".into());
    page.state.note_visit();
    page.pass(vec![]);
    assert_eq!(page.state.sweep.current(), Some("w0001"));
    page.state.workspaces.get_mut("w0001").unwrap().status = "running".into();
    page.state.rebuild_sorted_workspaces();
    page.pass(vec![]);
    assert_eq!(page.state.sweep.current(), Some("w0002"));
    assert_eq!(page.state.sweep.reviewed(), 0);
}

#[test]
fn a_clean_workspace_still_needs_confirmation_on_older_daemons() {
    let mut page = Page::new(1);
    page.key(Key::A);
    assert!(page.state.loss_question.is_some());
    page.state.answer_loss_question(false);
    page.pass(vec![]);
    assert_eq!(page.state.sweep.current(), Some("w0000"));
    assert!(page.state.sweep.confirming.is_none());
}

#[test]
fn the_session_tally_wraps_before_it_can_cover_progress() {
    let mut page = Page::new(14);
    page.key(Key::K);
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(340.0, 900.0))),
        ..Default::default()
    };
    let out = page.ctx.run_ui(input, |ui| show(ui, &mut page.state));
    let bounds = |prefix: &str| {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with(prefix) => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        }).unwrap()
    };
    assert!(bounds("1 reviewed").bottom() <= bounds("1 kept").top());
    out.drop_without_applying_deltas();
}

#[test]
fn bulk_archive_preview_cancel_and_partial_undo() {
    use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};

    let mut page = Page::new(3);
    let features = ServerFeatures {
        workspace_archive_warnings: true,
        workspace_archive_undo: true,
        ..Default::default()
    };
    page.state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
    let agent = AgentSnapshot { id: "one".into(), workspace_id: Some("w0000".into()), status: "idle".into(), ..Default::default() };
    page.state.agents.insert(agent.id.clone(), AgentEntry::from_snapshot(agent.clone(), None));
    page.state.rebuild_sorted_agents();
    page.state.rebuild_sorted_workspaces();
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    page.state.client = Some(DaemonClientHandle { cmd_tx, event_rx });

    for confirm in [false, true] {
        if confirm {
            // The first click tests the button. Start the second preview without a double-click.
            apply(&mut page.state, Action::ArchiveMatching);
        } else {
            let button = page.position("Archive matching");
            page.click(button);
        }
        let inspect = std::iter::from_fn(|| sent.try_recv().ok()).find_map(|cmd| match cmd {
            UiCommand::Ask(ask @ Ask::InspectArchive { .. }) => Some(ask),
            _ => None,
        }).expect("bulk inspection");
        assert_eq!(page.state.loss_question.as_ref().unwrap().name, "3 workspaces and 1 agent");
        assert_eq!(page.state.workspaces.len(), 3);
        assert_eq!(page.state.agents.len(), 2);
        page.state.take_answer(inspect, Ok(json!({"results": [
            {"workspaceId":"w0000","warnings":[]},
            {"workspaceId":"w0001","warnings":[]},
            {"workspaceId":"w0002","warnings":[]},
        ]})));
        page.state.answer_loss_question(confirm);
        if !confirm {
            assert!(sent.try_recv().is_err());
        }
    }

    let before = page.state.workspaces.clone();
    let mut archived = 0;
    while let Ok(cmd) = sent.try_recv() {
        if let UiCommand::Ask(ask @ Ask::ArchiveWorkspace { .. }) = cmd {
            let Ask::ArchiveWorkspace { workspace_id, force } = &ask else { unreachable!() };
            assert!(!force);
            let answer = if workspace_id == "w0002" { Err("Refused".into()) } else { Ok(json!({})) };
            page.state.take_answer(ask, answer);
            archived += 1;
        }
    }
    assert_eq!(archived, 3);
    assert_eq!(page.state.sweep.reviewed(), 2);
    for id in ["w0000", "w0001"] {
        event_tx.send(DaemonEvent::WorkspaceRemove {
            id: id.into(), empty_project: None, removed_project_id: None,
        }).unwrap();
    }
    event_tx.send(DaemonEvent::AgentRemove(agent.id.clone())).unwrap();
    page.state.drain_daemon_events(&page.ctx);
    assert_eq!(page.state.workspaces.len(), 1);
    assert!(!page.state.agents.contains_key("one"));
    assert!(page.state.agents.contains_key("agent-0"));
    let undo = std::mem::take(&mut page.state.sweep.bulk.offer);
    assert_eq!(undo, ["w0000", "w0001"]);
    assert!(page.state.toast.as_ref().unwrap().until > crate::time::Instant::now());
    while sent.try_recv().is_ok() {}
    page.state.send_bulk_archive(undo, true);
    for expected in ["w0000", "w0001"] {
        let Ok(UiCommand::Ask(ask @ Ask::UndoArchive { .. })) = sent.try_recv() else {
            panic!("Undo must use the workspace restore command");
        };
        assert!(matches!(&ask, Ask::UndoArchive { workspace_id } if workspace_id == expected));
        page.state.take_answer(ask, Ok(json!({"accepted": true})));
    }
    assert_eq!(page.state.sweep.reviewed(), 0);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::RefreshAll)));
    assert!(page.state.sweep.bulk.offer.is_empty());
    for id in ["w0000", "w0001"] {
        event_tx.send(DaemonEvent::WorkspaceUpsert(before[id].clone())).unwrap();
    }
    event_tx.send(DaemonEvent::AgentUpsert(agent, None)).unwrap();
    page.state.drain_daemon_events(&page.ctx);
    assert_eq!(page.state.workspaces.len(), 3);
    assert_eq!(page.state.agents["one"].snapshot.workspace_id.as_deref(), Some("w0000"));
    page.pass(vec![]);
    assert_eq!(page.state.sweep.queue.len(), 3);
}

#[test]
fn up_next_header_centers_title_and_badge_and_fits_narrow_classic_themes() {
    use crate::theme::ThemeKind;

    let mut page = Page::new(4);
    page.state.workspaces.get_mut("w0000").unwrap().branch = Some("feature/very-long-branch-name-that-should-truncate".into());
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1120.0, 820.0))),
        ..Default::default()
    };
    let out = page.ctx.run_ui(input, |ui| show(ui, &mut page.state));
    let rect_of = |text: &str| {
        out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(t) if t.galley.text() == text => Some(Rect::from_min_size(t.pos, t.galley.size())),
            _ => None,
        })
    };
    let title = rect_of("Up next").expect("Up next title");
    let count = rect_of("3").expect("Up next count badge");
    assert!((title.center().y - count.center().y).abs() <= 2.0, "title {title:?} not aligned with badge {count:?}");
    out.drop_without_applying_deltas();

    for theme in [ThemeKind::Windows2000, ThemeKind::MacOs9, ThemeKind::HighContrastDark] {
        page.state.theme = theme;
        page.state.palette = Palette::for_theme(theme);
        let narrow = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 900.0))),
            ..Default::default()
        };
        let out = page.ctx.run_ui(narrow, |ui| show(ui, &mut page.state));
        for shape in &out.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                let right = t.pos.x + t.galley.size().x;
                assert!(right <= 361.0, "{theme:?}: {:?} overflows at {right}", t.galley.text());
            }
        }
        out.drop_without_applying_deltas();
    }
}
