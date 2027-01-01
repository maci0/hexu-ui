use crate::client::{DaemonClientHandle, DaemonEvent, TimelinePage, UiCommand};
use crate::config::AppConfig;
use crate::protocol::{ServerInfo, TimelineCursor, TimelineItem, UploadedImage};
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState, TimelineRowKind};
use crate::theme::ThemeKind;
use std::sync::Arc;

#[test]
fn new_chat_pasted_image_stays_previewable_through_creation_and_reload() {
    let ctx = egui::Context::default();
    let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
    state.active_view = ActiveView::NewWorkspace;
    state.new_workspace.cwd = "/work/demo".into();
    state.new_workspace.prompt = "Check this screenshot".into();

    let color_img = egui::ColorImage::new([4, 3], vec![egui::Color32::from_rgb(10, 20, 30); 12]);
    let pasted = crate::clipboard::pasted_image_from_color_image(1, &color_img).unwrap();
    let expected_bytes = Arc::clone(&pasted.png_bytes);
    state.paste_images([pasted]);
    assert_eq!(state.new_workspace_images.len(), 1);

    state.create_new_agent(&ctx);
    assert!(state.creating);

    let snap = crate::protocol::AgentSnapshot {
        id: "agent-new".into(),
        cwd: "/work/demo".into(),
        ..Default::default()
    };
    event_tx
        .send(DaemonEvent::AgentCreated {
            agent: snap,
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    // Optimistic initial row has full in-memory image bytes immediately.
    let tl = state.timelines.get("agent-new").expect("seeded timeline");
    assert_eq!(tl.rows.len(), 1);
    match &tl.rows[0].kind {
        TimelineRowKind::User { text, images, .. } => {
            assert_eq!(text, "Check this screenshot");
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].width, 4);
            assert_eq!(images[0].height, 3);
            assert!(Arc::ptr_eq(images[0].bytes.as_ref().unwrap(), &expected_bytes));
        }
        other => panic!("expected user row, got {other:?}"),
    }

    // Daemon page without images (e.g. older TP3 daemon) must not wipe out the preview bytes.
    let legacy_page = TimelinePage {
        entries: vec![crate::protocol::TimelineEntryPayload {
            provider: "claude".into(),
            item: TimelineItem::UserMessage {
                text: "Check this screenshot".into(),
                message_id: Some("m-1".into()),
                client_message_id: None,
                images: Vec::new(),
            },
            turn_id: Some("t-1".into()),
            timestamp: "2026-12-29T04:00:00Z".into(),
            seq_start: 1,
            seq_end: 1,
            turn_metrics: Vec::new(),
        }],
        is_older: false,
        start: Some(TimelineCursor { epoch: "ep".into(), seq: 1 }),
        end: Some(TimelineCursor { epoch: "ep".into(), seq: 1 }),
        has_older: false,
    };
    event_tx
        .send(DaemonEvent::TimelineLoaded {
            prepared: None,
            agent_id: "agent-new".into(),
            page: legacy_page,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    match &state.timelines["agent-new"].rows[0].kind {
        TimelineRowKind::User { images, sent, .. } => {
            assert!(sent.is_none());
            assert_eq!(images.len(), 1);
            assert!(images[0].bytes.is_some());
        }
        other => panic!("expected user row, got {other:?}"),
    }

    // Daemon page with canonical UploadedImage metadata preserves bytes and records the path.
    let canonical_page = TimelinePage {
        entries: vec![crate::protocol::TimelineEntryPayload {
            provider: "claude".into(),
            item: TimelineItem::UserMessage {
                text: "Check this screenshot".into(),
                message_id: Some("m-1".into()),
                client_message_id: None,
                images: vec![UploadedImage {
                    id: "upload_123".into(),
                    file_name: "image.png".into(),
                    mime_type: "image/png".into(),
                    size: expected_bytes.len() as u64,
                    path: "/home/user/.paseo/uploads/upload_123/image.png".into(),
                }],
            },
            turn_id: Some("t-1".into()),
            timestamp: "2026-12-29T04:00:00Z".into(),
            seq_start: 1,
            seq_end: 1,
            turn_metrics: Vec::new(),
        }],
        is_older: false,
        start: Some(TimelineCursor { epoch: "ep".into(), seq: 1 }),
        end: Some(TimelineCursor { epoch: "ep".into(), seq: 1 }),
        has_older: false,
    };
    event_tx
        .send(DaemonEvent::TimelineLoaded {
            prepared: None,
            agent_id: "agent-new".into(),
            page: canonical_page,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    match &state.timelines["agent-new"].rows[0].kind {
        TimelineRowKind::User { images, .. } => {
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].id, "upload_123");
            assert_eq!(images[0].path, "/home/user/.paseo/uploads/upload_123/image.png");
            assert!(images[0].bytes.is_some());
        }
        other => panic!("expected user row, got {other:?}"),
    }
}

#[test]
fn dropping_files_in_new_chat_attaches_to_new_workspace() {
    let dir = std::env::temp_dir().join(format!(
        "hexu-ui-drop-new-chat-{}",
        std::process::id()
    ));
    let _ = std::fs::create_dir_all(&dir);
    let note_path = dir.join("notes.txt");
    std::fs::write(&note_path, "hello").unwrap();

    let img_path = dir.join("pic.png");
    let color_img = egui::ColorImage::new([2, 2], vec![egui::Color32::RED; 4]);
    let pasted = crate::clipboard::pasted_image_from_color_image(1, &color_img).unwrap();
    std::fs::write(&img_path, &pasted.png_bytes).unwrap();

    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    state.active_view = ActiveView::NewWorkspace;
    state.handle_dropped_paths(&[img_path.clone(), note_path.clone()]);

    assert_eq!(state.active_view, ActiveView::NewWorkspace);
    assert_eq!(state.new_workspace_images.len(), 1);
    assert!(state.pasted_images.is_empty());
    assert!(state.new_workspace.prompt.contains(&format!("@{}", note_path.display())));
    assert!(state.composer_text.is_empty());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_of_the_agents_folder_is_mentioned_by_its_path_there() {
    let text = fastframe_text::detect();
    let mut state = AppState::new(String::new(), None, ThemeKind::HexuDark, text, None, AppConfig::default());
    let agent = serde_json::json!({ "id": "a", "title": "a", "status": "idle", "cwd": "/repo" });
    let agent = AgentEntry::from_snapshot(serde_json::from_value(agent).expect("agent"), None);
    state.agents.insert("a".into(), agent);
    state.selected_agent_id = Some("a".into());
    state.handle_dropped_paths(&["/repo/docs/plan.md".into(), "/elsewhere/plan.md".into()]);
    assert_eq!(state.composer_text, "@docs/plan.md @/elsewhere/plan.md ");
}

#[test]
fn local_terminal_drop_inserts_escaped_path_instantly_and_remote_drop_uploads() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut local_state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    local_state.handle_dropped_paths_for_target(
        &[std::path::PathBuf::from("/tmp/my file.txt")],
        Some("term-local".into()),
    );
    let mut local_inputs = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let UiCommand::SendTerminalInput { terminal_id, data } = cmd {
            local_inputs.push((terminal_id, data));
        }
    }
    assert_eq!(local_inputs, vec![("term-local".into(), "'/tmp/my file.txt'".into())]);

    // Remote host with feature enabled uploads via UploadFile and inserts remote path on reply.
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut remote_state = AppState::new(
        "ws://192.168.1.50:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let mut info = ServerInfo::default();
    info.server_id = "remote-1".into();
    info.features.uploaded_image_attachments = true;
    remote_state.connection = ConnectionState::Connected(info);

    remote_state.handle_dropped_paths_for_target(
        &[std::path::PathBuf::from("/Users/maci/report.pdf")],
        Some("term-remote".into()),
    );
    let upload_id = match cmd_rx.try_recv().expect("UploadFile command") {
        UiCommand::UploadFile { upload_id, target, source } => {
            assert_eq!(
                target,
                crate::client::UploadTarget::Terminal {
                    terminal_id: "term-remote".into()
                }
            );
            assert!(matches!(source, crate::client::UploadSource::Path(_)));
            upload_id
        }
        other => panic!("expected UploadFile, got {other:?}"),
    };

    event_tx
        .send(DaemonEvent::FileUploadFinished {
            upload_id,
            target: crate::client::UploadTarget::Terminal {
                terminal_id: "term-remote".into(),
            },
            result: Ok(crate::protocol::UploadedFileAttachment {
                id: "upload_1".into(),
                file_name: "report.pdf".into(),
                mime_type: "application/pdf".into(),
                size: 128,
                path: "/home/remote/.paseo/uploads/upload_1/my report.pdf".into(),
            }),
        })
        .unwrap();
    remote_state.drain_daemon_events(&ctx);
    match cmd_rx.try_recv().expect("SendTerminalInput after upload") {
        UiCommand::SendTerminalInput { terminal_id, data } => {
            assert_eq!(terminal_id, "term-remote");
            assert_eq!(data, "'/home/remote/.paseo/uploads/upload_1/my report.pdf'");
        }
        other => panic!("expected SendTerminalInput, got {other:?}"),
    }

    // Legacy remote daemon without uploaded_image_attachments refuses safely.
    let mut legacy_info = ServerInfo::default();
    legacy_info.server_id = "remote-old".into();
    legacy_info.features.uploaded_image_attachments = false;
    remote_state.connection = ConnectionState::Connected(legacy_info);
    remote_state.handle_dropped_paths_for_target(
        &[std::path::PathBuf::from("/Users/maci/nope.txt")],
        Some("term-remote".into()),
    );
    assert!(cmd_rx.try_recv().is_err());
}

#[test]
fn opt_in_clipboard_sync_publishes_and_applies_without_ping_pong() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut cfg = AppConfig::default();
    assert!(!cfg.clipboard_sync.enabled, "clipboard sync must default to off");
    cfg.clipboard_sync.enabled = true;

    let mut state = AppState::new(
        "ws://192.168.1.50:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        cfg,
    );
    let mut info = ServerInfo::default();
    info.server_id = "remote-1".into();
    info.features.clipboard_sync = true;
    state.connection = ConnectionState::Connected(info);

    state.on_local_clipboard_copy("cross-host text");
    let published_hash = match cmd_rx.try_recv().expect("ClipboardSyncPublish") {
        UiCommand::ClipboardSyncPublish {
            content_hash, text, ..
        } => {
            assert_eq!(text, "cross-host text");
            content_hash
        }
        other => panic!("expected ClipboardSyncPublish, got {other:?}"),
    };

    // Re-copying identical text does not emit a duplicate publish.
    state.on_local_clipboard_copy("cross-host text");
    assert!(cmd_rx.try_recv().is_err());

    // Remote update from another host applies and suppresses immediate echo back.
    let incoming_text = "from workstation";
    event_tx
        .send(DaemonEvent::ClipboardSyncReceived {
            origin_id: "other-hexu-ui".into(),
            origin_label: Some("Workstation".into()),
            content_hash: crate::clipboard_sync::content_hash(incoming_text),
            text: incoming_text.into(),
            byte_length: incoming_text.len(),
            sent_at_ms: 42,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_ne!(state.clipboard_sync.last_hash.as_deref(), Some(published_hash.as_str()));
    state.on_local_clipboard_copy(incoming_text);
    assert!(cmd_rx.try_recv().is_err(), "applied remote clipboard must not ping-pong back");
}

#[test]
fn sidebar_folder_drop_offloads_inspection_and_creates_workspace_with_project_id() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.active_view = ActiveView::Conversation;
    state
        .project_by_root
        .insert("/tmp/example-project".into(), "prj-42".into());

    let dropped = vec![
        std::path::PathBuf::from("/tmp/example-project/"),
        std::path::PathBuf::from("/tmp/plain.txt"),
    ];
    state.handle_sidebar_dropped_paths(&dropped);

    match cmd_rx.try_recv().expect("InspectDroppedSidebarFolders command") {
        UiCommand::InspectDroppedSidebarFolders { paths } => {
            assert_eq!(paths, dropped);
        }
        other => panic!("expected InspectDroppedSidebarFolders, got {other:?}"),
    }
    assert!(state.drop_workspace_confirm.is_empty());

    // Worker reports only the directory.
    event_tx
        .send(DaemonEvent::DroppedSidebarFoldersInspected {
            directories: vec![std::path::PathBuf::from("/tmp/example-project/")],
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(
        state.drop_workspace_confirm.front().map(|p| p.to_string_lossy().into_owned()),
        Some("/tmp/example-project".into())
    );

    // Confirming sends CreateWorkspace with normalized path, matched project_id, and idempotency_key.
    let confirmed = state.drop_workspace_confirm.pop_front().unwrap();
    state.create_workspace_from_dropped_folder(confirmed);
    assert_eq!(state.pending_drop_workspace_creates, 1);

    match cmd_rx.try_recv().expect("CreateWorkspace command") {
        UiCommand::CreateWorkspace(params) => {
            assert_eq!(params.title, None);
            assert!(params.agent.is_none());
            assert!(params.idempotency_key.is_some());
            match params.source {
                crate::protocol::WorkspaceSource::Directory { path, project_id } => {
                    assert_eq!(path, "/tmp/example-project");
                    assert_eq!(project_id.as_deref(), Some("prj-42"));
                }
                other => panic!("expected WorkspaceSource::Directory, got {other:?}"),
            }
        }
        other => panic!("expected CreateWorkspace, got {other:?}"),
    }

    // WorkspaceCreated auto-selects even though active_view is not NewWorkspace, and shows a done toast.
    let ws = crate::protocol::WorkspaceDescriptor {
        id: "ws-dropped".into(),
        name: "example-project".into(),
        workspace_directory: Some("/tmp/example-project".into()),
        ..Default::default()
    };
    event_tx
        .send(DaemonEvent::WorkspaceCreated {
            workspace: ws,
            agent: None,
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.pending_drop_workspace_creates, 0);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-dropped"));
    let toast = state.toast.as_ref().expect("done toast");
    assert_eq!(toast.kind, crate::toast::Kind::Done);
    assert!(toast.title.contains("example-project"));
}

#[test]
fn sidebar_folder_drop_create_failed_shows_workspace_not_created() {
    let ctx = egui::Context::default();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.create_workspace_from_dropped_folder(std::path::PathBuf::from("/tmp/missing"));
    assert!(matches!(
        cmd_rx.try_recv().ok(),
        Some(UiCommand::CreateWorkspace(_))
    ));
    assert_eq!(state.pending_drop_workspace_creates, 1);

    event_tx
        .send(DaemonEvent::CreateFailed("Directory not found".into()))
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.pending_drop_workspace_creates, 0);
    let toast = state.toast.as_ref().expect("failed toast");
    assert_eq!(toast.kind, crate::toast::Kind::Failed);
    assert_eq!(toast.title, "Workspace not created");
    assert_eq!(toast.detail, "Directory not found");
}

#[test]
fn sidebar_folder_drop_guards_remote_host_disconnected_and_non_directories() {
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut remote_state = AppState::new(
        "ws://192.168.1.50:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    remote_state.connection = ConnectionState::Connected(ServerInfo::default());
    remote_state.handle_sidebar_dropped_paths(&[std::path::PathBuf::from("/tmp")]);
    assert!(cmd_rx.try_recv().is_err());
    assert!(remote_state.drop_workspace_confirm.is_empty());
    assert!(remote_state.composer_text.is_empty());
    let toast = remote_state.toast.as_ref().expect("remote warning toast");
    assert_eq!(toast.kind, crate::toast::Kind::Warning);
    assert!(toast.title.contains("local host"));

    let mut disconnected_state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    disconnected_state.handle_sidebar_dropped_paths(&[std::path::PathBuf::from("/tmp")]);
    assert!(disconnected_state.drop_workspace_confirm.is_empty());
    let toast = disconnected_state.toast.as_ref().expect("disconnected toast");
    assert_eq!(toast.title, "Not connected to the daemon");

    let mut local_state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    local_state.connection = ConnectionState::Connected(ServerInfo::default());
    local_state.handle_sidebar_dropped_directories(Vec::new());
    assert!(local_state.drop_workspace_confirm.is_empty());
    assert!(local_state.composer_text.is_empty());
    let toast = local_state.toast.as_ref().expect("non-dir toast");
    assert_eq!(toast.kind, crate::toast::Kind::Warning);
    assert_eq!(toast.title, "Drop a folder to create a workspace");
}

#[test]
fn wayland_dnd_tracks_pointer_position_and_routes_drops_by_sidebar_rect() {
    let dir = std::env::temp_dir().join(format!("hexu-ui-wayland-drop-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("note.txt");
    std::fs::write(&file, "hi").unwrap();

    let ctx = egui::Context::default();
    let (dnd_tx, dnd_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::TextRendering::default(),
        None,
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.wayland_dnd_rx = Some(dnd_rx);
    state.sidebar_drop_rect = Some(egui::Rect::from_min_max(
        egui::Pos2::new(0.0, 0.0),
        egui::Pos2::new(260.0, 800.0),
    ));

    // Enter inside sidebar, move outside, move back inside.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Hovering {
            hovering: true,
            pos: Some(egui::Pos2::new(100.0, 200.0)),
        })
        .unwrap();
    state.drain_wayland_dnd_events(None, &ctx, None);
    assert!(state.wayland_dnd_hovering);
    assert_eq!(state.wayland_dnd_pos, Some(egui::Pos2::new(100.0, 200.0)));
    assert!(state.is_pos_in_sidebar_drop(state.wayland_dnd_pos));

    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Motion(egui::Pos2::new(500.0, 200.0)))
        .unwrap();
    state.drain_wayland_dnd_events(None, &ctx, None);
    assert_eq!(state.wayland_dnd_pos, Some(egui::Pos2::new(500.0, 200.0)));
    assert!(!state.is_pos_in_sidebar_drop(state.wayland_dnd_pos));

    // Leave clears hovering and position.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Hovering {
            hovering: false,
            pos: None,
        })
        .unwrap();
    state.drain_wayland_dnd_events(None, &ctx, None);
    assert!(!state.wayland_dnd_hovering);
    assert_eq!(state.wayland_dnd_pos, None);

    // Drop arrives after Hovering(false) with the captured drop_pos inside sidebar.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::DroppedPaths {
            paths: vec![dir.clone()],
            pos: Some(egui::Pos2::new(120.0, 300.0)),
        })
        .unwrap();
    state.drain_wayland_dnd_events(None, &ctx, None);
    assert_eq!(state.drop_workspace_confirm.len(), 1);
    assert!(state.composer_text.is_empty());

    // Drop outside sidebar routes to composer unchanged.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::DroppedPaths {
            paths: vec![file.clone()],
            pos: Some(egui::Pos2::new(600.0, 300.0)),
        })
        .unwrap();
    state.drain_wayland_dnd_events(None, &ctx, None);
    assert!(state.composer_text.contains(&file.to_string_lossy().into_owned()));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dropped_directory_normalization_preserves_roots_and_bundle_names() {
    for (input, expected) in [
        (r"C:\", r"C:\"),
        ("C:/", "C:/"),
        (r"C:\repo\", r"C:\repo"),
        (r"\\server\share\", r"\\server\share"),
        (r"\\server\share\dir\", r"\\server\share\dir"),
        ("/", "/"),
        ("/Applications/Example.app/", "/Applications/Example.app"),
    ] {
        assert_eq!(super::normalize_dir_str(input), expected);
    }
    assert!(!super::same_directory("C:", r"C:\"));
    assert!(super::same_directory(r"C:\repo\", "C:/repo"));
    assert!(super::same_directory(r"\\server\share\dir\", "//server/share/dir"));
    #[cfg(not(windows))]
    assert_eq!(super::normalize_dir_str(r"/unix/a\b\"), r"/unix/a\b\");
}

#[test]
fn dropped_windows_directory_matches_project_roots_with_either_separator() {
    use crate::protocol::{ProjectDescriptor, WorkspaceSource};

    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
    state.connection = crate::state::ConnectionState::Connected(crate::protocol::ServerInfo::default());

    let projects = [
        ("drive", "C:/", r"C:\", r"C:\"),
        ("repo", "C:/repo/", r"C:\repo\", r"C:\repo"),
        ("share", r"\\server\share\dir\", "//server/share/dir/", "//server/share/dir"),
    ];
    event_tx.send(DaemonEvent::ProjectsListed(projects.iter().map(|(id, root, _, _)| {
        ProjectDescriptor {
            project_id: (*id).into(),
            project_root_path: (*root).into(),
            ..Default::default()
        }
    }).collect())).unwrap();
    state.drain_daemon_events(&ctx);

    for (id, _, dropped, expected) in projects {
        state.create_workspace_from_dropped_folder(dropped.into());
        let UiCommand::CreateWorkspace(params) = cmd_rx.try_recv().unwrap() else {
            panic!("expected CreateWorkspace for {dropped}");
        };
        let WorkspaceSource::Directory { path, project_id } = params.source else {
            panic!("expected a directory source for {dropped}");
        };
        assert_eq!(path, expected);
        assert_eq!(project_id.as_deref(), Some(id));
    }
}
