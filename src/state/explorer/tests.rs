use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::AppConfig;
use crate::protocol::{
    CheckoutStatus, DiffCompare, DiffScope, ParsedDiffFile, WorkspaceDescriptor,
};
use crate::state::{AppState, ExplorerTab, WorkspacePanel};
use crate::theme::ThemeKind;
use serde_json::json;

#[test]
fn a_late_answer_for_another_workspace_leaves_the_explorer_alone() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.explorer.current_cwd = "/w/new".into();
    let diff = |cwd: &str, files: usize| DaemonEvent::DiffLoaded {
        cwd: cwd.into(),
        compare: DiffCompare::uncommitted(),
        epoch: 0,
        files: vec![ParsedDiffFile::default(); files],
        error: None,
        complete: true,
    };
    events.send(diff("/w/new", 2)).unwrap();
    events.send(diff("/w/old", 5)).unwrap();
    state.drain_daemon_events(&egui::Context::default());
    assert_eq!(state.explorer.current_cwd, "/w/new");
    assert_eq!(state.explorer.diff_files.len(), 2);
    assert!(state.explorer.diff_loaded);

    // The names of the files alone show up only where nothing was read before.
    let names = |files: usize| DaemonEvent::DiffLoaded {
        cwd: "/w/new".into(),
        compare: DiffCompare::uncommitted(),
        epoch: 0,
        files: vec![ParsedDiffFile::default(); files],
        error: None,
        complete: false,
    };
    events.send(names(7)).unwrap();
    state.drain_daemon_events(&egui::Context::default());
    assert_eq!(state.explorer.diff_files.len(), 2);
    state.explorer.diff_files.clear();
    events.send(names(7)).unwrap();
    state.drain_daemon_events(&egui::Context::default());
    assert_eq!(state.explorer.diff_files.len(), 7);
    assert!(!state.explorer.diff_loaded);
}

#[test]
fn incremental_diff_bodies_hydrate_individual_files_before_end_and_keep_subscription_warm() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws_a: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wa", "workspaceDirectory": "/w/a" })).unwrap();
    let ws_b: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wb", "workspaceDirectory": "/w/b" })).unwrap();
    state.workspaces.insert("wa".into(), ws_a);
    state.workspaces.insert("wb".into(), ws_b);
    state.selected_workspace_id = Some("wa".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    let cmp = DiffCompare::uncommitted();

    // First sync subscribes once.
    state.sync_explorer_for_selected();
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::FetchCheckoutStatus { cwd }) if cwd == "/w/a"
    ));
    let epoch = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { cwd, force: false, epoch, .. }) if cwd == "/w/a" => epoch,
        other => panic!("expected FetchDiff for /w/a, got {other:?}"),
    };
    // Redundant sync while live subscription is active sends nothing.
    state.sync_explorer_for_selected();
    assert!(sent.try_recv().is_err());

    // BEGIN arrives with 2 loading files.
    let loading_file = |path: &str| ParsedDiffFile {
        path: path.into(),
        status: Some(ParsedDiffFile::LOADING.into()),
        ..Default::default()
    };
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            files: vec![loading_file("a.rs"), loading_file("b.rs")],
            incremental: false,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.diff_files[0].is_loading());
    assert!(state.explorer.diff_files[1].is_loading());

    // BODIES arrives for a.rs BEFORE END: a.rs stops loading immediately while b.rs is still loading.
    let hunk = crate::protocol::DiffHunk {
        header: Some("@@ -1 +1 @@".into()),
        old_start: Some(1),
        new_start: Some(1),
        lines: vec![crate::protocol::DiffLine {
            kind: std::borrow::Cow::Borrowed("add"),
            content: "let x = 1;".into(),
            old_line_number: None,
            new_line_number: None,
        }],
    };
    events
        .send(DaemonEvent::DiffBodies {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            updates: vec![("a.rs".into(), vec![hunk])],
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.explorer.diff_files[0].is_loading());
    assert_eq!(state.explorer.diff_files[0].hunks.len(), 1);
    assert!(state.explorer.diff_files[1].is_loading());

    // END marks b.rs omitted (`too_large`) and completes the revision.
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            omitted: vec!["b.rs".into()],
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.diff_loaded);
    assert_eq!(state.explorer.diff_files[1].status.as_deref(), Some("too_large"));

    // Incremental BEGIN reuses committed a.rs hunks without marking it loading again.
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            files: vec![
                ParsedDiffFile {
                    path: "a.rs".into(),
                    status: None,
                    ..Default::default()
                },
                loading_file("c.rs"),
            ],
            incremental: true,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(!state.explorer.diff_files[0].is_loading());
    assert_eq!(state.explorer.diff_files[0].hunks.len(), 1);
    assert!(state.explorer.diff_files[1].is_loading());

    // Complete revision so /w/a enters LRU cache, then switch to /w/b and back to /w/a.
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp,
            epoch,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    let lines = state.explorer.diff_files[0].hunks[0].lines.as_ptr();
    let tree = &mut state.explorer.file_tree;
    tree.apply_loaded("src", vec![crate::protocol::FileEntry::default()], None);
    tree.expand("src");
    tree.begin_loading("pending");
    let entries = tree.dirs["src"].entries.as_ptr();
    let version = tree.version;

    state.selected_workspace_id = Some("wb".into());
    state.sync_explorer_for_selected();
    assert!(state.explorer.diff_files.is_empty());
    assert!(state.explorer.file_tree.version > version);
    let other_version = state.explorer.file_tree.version;

    state.selected_workspace_id = Some("wa".into());
    state.sync_explorer_for_selected();
    // Restored from the LRU cache, without an empty loading state.
    assert_eq!(state.explorer.diff_files.len(), 2);
    assert_eq!(state.explorer.diff_files[0].hunks.len(), 1);
    assert_eq!(state.explorer.diff_files[0].hunks[0].lines.as_ptr(), lines);
    let tree = &state.explorer.file_tree;
    assert_eq!(tree.dirs["src"].entries.as_ptr(), entries);
    assert!(tree.version > other_version);
    assert!(tree.is_expanded("src"));
    assert!(!tree.is_loading("pending"));
}

#[test]
fn scopes_with_the_same_live_comparison_keep_the_current_diff() {
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    let ws = serde_json::from_value(json!({ "id": "w", "workspaceDirectory": "/w" })).unwrap();
    state.workspaces.insert("w".into(), ws);
    state.selected_workspace_id = Some("w".into());
    state.checkout_statuses.insert("/w".into(), CheckoutStatus::default());
    state.explorer.current_cwd = "/w".into();
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    let compare = DiffCompare::uncommitted();
    let whitespace = state.config.hide_whitespace;
    state.explorer.diff_compare = Some(compare.clone());
    state.explorer.diff_subscribed = Some(("/w".into(), compare.clone(), whitespace));
    state.explorer.diff_files.push(ParsedDiffFile { path: "keep.rs".into(), ..Default::default() });
    state.explorer.diff_loaded = true;
    state.explorer.rebuild_diff_index();
    let version = state.explorer.diff_version;

    state.set_diff_scope(DiffScope::All);

    assert_eq!(state.explorer.diff_version, version);
    assert_eq!(state.explorer.diff_files[0].path, "keep.rs");
    let saved = state.explorer.take_diff_lru("/w", &compare, whitespace).unwrap();
    assert_eq!(saved[0].path, "keep.rs");
}

#[test]
fn default_all_diff_scope_waits_for_checkout_status_and_uses_merge_base() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "w", "workspaceDirectory": "/w" })).unwrap();
    state.workspaces.insert("w".into(), ws);
    state.selected_workspace_id = Some("w".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    assert_eq!(state.explorer.diff_scope, DiffScope::All);

    // First sync asks daemon for checkout status before subscribing to diff.
    state.sync_explorer_for_selected();
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::FetchCheckoutStatus { cwd }) if cwd == "/w"
    ));
    assert!(sent.try_recv().is_err());
    assert!(!state.explorer.diff_loaded);

    // Once checkout status arrives with comparisonBaseRef, subscribe to merge-base All diff.
    let status = CheckoutStatus {
        cwd: "/w".into(),
        is_git: true,
        current_branch: Some("wip/feature".into()),
        is_dirty: Some(false),
        base_ref: Some("main".into()),
        comparison_base_ref: Some("refs/remotes/origin/main".into()),
        ahead: Some(3),
        behind: Some(0),
    };
    events.send(DaemonEvent::CheckoutStatus(status)).unwrap();
    state.drain_daemon_events(&ctx);

    let expected_all = DiffCompare::all("refs/remotes/origin/main".into());
    let all_epoch = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { cwd, compare, force: false, epoch, .. })
            if cwd == "/w" && compare == expected_all =>
        {
            epoch
        }
        other => panic!("expected All FetchDiff, got {other:?}"),
    };

    // Diff files arrive for All scope.
    events
        .send(DaemonEvent::DiffLoaded {
            cwd: "/w".into(),
            compare: expected_all.clone(),
            epoch: all_epoch,
            files: vec![ParsedDiffFile {
                path: "branch.rs".into(),
                additions: 100,
                deletions: 20,
                ..Default::default()
            }],
            error: None,
            complete: true,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.explorer.diff_files.len(), 1);
    assert!(state.explorer.diff_loaded);

    // Switching to Uncommitted switches subscription and drops late frames from All.
    state.set_diff_scope(DiffScope::Uncommitted);
    assert!(matches!(
        sent.try_recv(),
        Ok(UiCommand::FetchDiff { cwd, compare, .. })
            if cwd == "/w" && compare == DiffCompare::uncommitted()
    ));
    assert!(state.explorer.diff_files.is_empty());

    events
        .send(DaemonEvent::DiffLoaded {
            cwd: "/w".into(),
            compare: expected_all,
            epoch: all_epoch,
            files: vec![ParsedDiffFile {
                path: "stale.rs".into(),
                ..Default::default()
            }],
            error: None,
            complete: true,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.diff_files.is_empty(), "stale All reply must be dropped");
}

#[test]
fn tp3_diff_chunk_streams_hunks_directly_into_explorer() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ctx = egui::Context::default();
    let v0 = state.explorer.diff_version;
    let patch = b"@@ -1,2 +1,3 @@\n line1\n-old\n+new1\n+new2\n";
    events
        .send(DaemonEvent::DiffChunk {
            path: "src/main.rs".into(),
            hunks: patch.to_vec(),
            done: true,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    assert_eq!(state.explorer.diff_files.len(), 1);
    assert_eq!(state.explorer.diff_files[0].path, "src/main.rs");
    assert_eq!(state.explorer.diff_files[0].hunks.len(), 1);
    assert_eq!(state.explorer.diff_files[0].additions, 2);
    assert_eq!(state.explorer.diff_files[0].deletions, 1);
    assert!(!state.explorer.diff_files[0].is_loading());
    assert!(state.explorer.diff_loaded);
    assert!(state.explorer.diff_version > v0);
}

fn make_d3_scan_hunk() -> crate::protocol::DiffHunk {
    let mut lines = Vec::with_capacity(72);
    lines.push(crate::protocol::DiffLine {
        kind: std::borrow::Cow::Borrowed("context"),
        content: "static int d3_scan_init(void) {".into(),
        old_line_number: None,
        new_line_number: None,
    });
    lines.push(crate::protocol::DiffLine {
        kind: std::borrow::Cow::Borrowed("remove"),
        content: "    return 0;".into(),
        old_line_number: None,
        new_line_number: None,
    });
    for i in 0..69 {
        lines.push(crate::protocol::DiffLine {
            kind: std::borrow::Cow::Borrowed("add"),
            content: format!("    d3_scan_step({i});"),
            old_line_number: None,
            new_line_number: None,
        });
    }
    lines.push(crate::protocol::DiffLine {
        kind: std::borrow::Cow::Borrowed("context"),
        content: "}".into(),
        old_line_number: None,
        new_line_number: None,
    });
    crate::protocol::DiffHunk {
        header: Some("@@ -10,3 +10,71 @@ static int d3_scan_init(void)".into()),
        old_start: Some(10),
        new_start: Some(10),
        lines,
    }
}

#[test]
fn incremental_diff_after_interrupted_revision_keeps_committed_hunks() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wa", "workspaceDirectory": "/w/a" })).unwrap();
    state.workspaces.insert("wa".into(), ws);
    state.selected_workspace_id = Some("wa".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    let cmp = DiffCompare::uncommitted();

    state.sync_explorer_for_selected();
    let _ = sent.try_recv(); // FetchCheckoutStatus
    let epoch = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { epoch, .. }) => epoch,
        other => panic!("expected FetchDiff, got {other:?}"),
    };

    let path = "src/Develop/Units/d3/d3_scan.c";
    // Rev 1 completes with +69 -1 hunks.
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            files: vec![ParsedDiffFile {
                path: path.into(),
                status: Some(ParsedDiffFile::LOADING.into()),
                additions: 69,
                deletions: 1,
                ..Default::default()
            }],
            incremental: false,
        })
        .unwrap();
    events
        .send(DaemonEvent::DiffBodies {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            updates: vec![(path.into(), vec![make_d3_scan_hunk()])],
        })
        .unwrap();
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.explorer.diff_files[0].hunks.len(), 1);

    // Rev 2 starts incrementally and marks d3_scan.c as loading, then gets interrupted (no DiffFinished).
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            files: vec![ParsedDiffFile {
                path: path.into(),
                status: Some(ParsedDiffFile::LOADING.into()),
                additions: 69,
                deletions: 1,
                ..Default::default()
            }],
            incremental: true,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.diff_files[0].is_loading());

    // Rev 3 starts incrementally against committed Rev 1 with d3_scan.c unchanged (body = false).
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch,
            files: vec![ParsedDiffFile {
                path: path.into(),
                status: None,
                additions: 69,
                deletions: 1,
                ..Default::default()
            }],
            incremental: true,
        })
        .unwrap();
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp,
            epoch,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    let file = &state.explorer.diff_files[0];
    assert!(!file.is_loading());
    assert_eq!((file.additions, file.deletions), (69, 1));
    assert_eq!(file.hunks.len(), 1, "must hydrate from committed Rev 1, not interrupted Rev 2");
    assert!(sent.try_recv().is_err(), "no resync needed when committed snapshot matched");
}

#[test]
fn incremental_diff_without_committed_hunks_forces_resync_and_drops_stale_end() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wa", "workspaceDirectory": "/w/a" })).unwrap();
    state.workspaces.insert("wa".into(), ws);
    state.selected_workspace_id = Some("wa".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    let cmp = DiffCompare::uncommitted();

    state.sync_explorer_for_selected();
    let _ = sent.try_recv(); // FetchCheckoutStatus
    let epoch1 = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { epoch, .. }) => epoch,
        other => panic!("expected FetchDiff, got {other:?}"),
    };

    let path = "src/Develop/Units/d3/d3_scan.c";
    // Simulate an incremental BEGIN arriving while state has no committed hunks for d3_scan.c.
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch: epoch1,
            files: vec![ParsedDiffFile {
                path: path.into(),
                status: None,
                additions: 69,
                deletions: 1,
                ..Default::default()
            }],
            incremental: true,
        })
        .unwrap();
    // Queued END from the old desynced subscription arrives right behind it.
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch: epoch1,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    // File stays LOADING (never empty status=None) and forces a full resync on a new epoch.
    assert!(state.explorer.diff_files[0].is_loading());
    assert!(!state.explorer.diff_loaded);
    let epoch2 = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { cwd, force: true, epoch, .. }) if cwd == "/w/a" => epoch,
        other => panic!("expected forced FetchDiff resync, got {other:?}"),
    };
    assert_ne!(epoch2, epoch1);

    // Forced non-incremental stream arrives and hydrates d3_scan.c.
    events
        .send(DaemonEvent::DiffListed {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch: epoch2,
            files: vec![ParsedDiffFile {
                path: path.into(),
                status: Some(ParsedDiffFile::LOADING.into()),
                additions: 69,
                deletions: 1,
                ..Default::default()
            }],
            incremental: false,
        })
        .unwrap();
    events
        .send(DaemonEvent::DiffBodies {
            cwd: "/w/a".into(),
            compare: cmp.clone(),
            epoch: epoch2,
            updates: vec![(path.into(), vec![make_d3_scan_hunk()])],
        })
        .unwrap();
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp,
            epoch: epoch2,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);

    let file = &state.explorer.diff_files[0];
    assert!(!file.is_loading());
    assert!(state.explorer.diff_loaded);
    assert_eq!(file.hunks.len(), 1);
}

#[test]
fn switching_to_files_workspace_or_pending_status_releases_diff_subscription() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws_a: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wa", "workspaceDirectory": "/w/a" })).unwrap();
    let ws_b: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wb", "workspaceDirectory": "/w/b" })).unwrap();
    state.workspaces.insert("wa".into(), ws_a);
    state.workspaces.insert("wb".into(), ws_b);
    state.workspace_panels.insert(
        "/w/b".into(),
        WorkspacePanel {
            tab: ExplorerTab::Files,
            path: String::new(),
            preview: None,
            diff_scope: DiffScope::All,
        },
    );
    state.selected_workspace_id = Some("wa".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    state.sync_explorer_for_selected();
    while sent.try_recv().is_ok() {}

    // Switching to a workspace on Files tab must release /w/a's diff subscription.
    state.selected_workspace_id = Some("wb".into());
    state.sync_explorer_for_selected();
    let cmds: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
    assert!(
        cmds.iter().any(|c| matches!(c, UiCommand::ReleaseDiff)),
        "expected ReleaseDiff when switching to non-Changes workspace, got {cmds:?}"
    );

    // Switching back to /w/a and then changing scope to All without CheckoutStatus must also release.
    state.selected_workspace_id = Some("wa".into());
    state.sync_explorer_for_selected();
    while sent.try_recv().is_ok() {}
    state.set_diff_scope(DiffScope::All);
    let cmds: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok()).collect();
    assert!(
        cmds.iter().any(|c| matches!(c, UiCommand::ReleaseDiff)),
        "expected ReleaseDiff when waiting on CheckoutStatus for All scope, got {cmds:?}"
    );
}

#[test]
fn stale_diff_finished_from_previous_epoch_after_force_refresh_is_dropped() {
    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let ws: WorkspaceDescriptor =
        serde_json::from_value(json!({ "id": "wa", "workspaceDirectory": "/w/a" })).unwrap();
    state.workspaces.insert("wa".into(), ws);
    state.selected_workspace_id = Some("wa".into());
    state.explorer.active_tab = ExplorerTab::Changes;
    state.explorer.diff_scope = DiffScope::Uncommitted;
    let cmp = DiffCompare::uncommitted();

    state.sync_explorer_for_selected();
    let _ = sent.try_recv(); // FetchCheckoutStatus
    let epoch1 = match sent.try_recv() {
        Ok(UiCommand::FetchDiff { epoch, .. }) => epoch,
        other => panic!("expected FetchDiff, got {other:?}"),
    };

    // Start a force refresh (e.g. Refresh button or whitespace toggle) while a file is loading.
    state.explorer.diff_files = vec![ParsedDiffFile {
        path: "src/Develop/Units/d3/d3_scan.c".into(),
        status: Some(ParsedDiffFile::LOADING.into()),
        additions: 69,
        deletions: 1,
        ..Default::default()
    }];
    state.explorer.rebuild_diff_index();
    state.refresh_explorer_for_selected();
    while sent.try_recv().is_ok() {}

    // Queued DiffFinished from epoch1 must be ignored so the loading file does not flip to empty.
    events
        .send(DaemonEvent::DiffFinished {
            cwd: "/w/a".into(),
            compare: cmp,
            epoch: epoch1,
            omitted: Vec::new(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.diff_files[0].is_loading());
    assert!(!state.explorer.diff_loaded);
}

#[test]
fn explorer_prefetch_warms_directory_and_file_without_selecting_them() {
    use super::MAX_PREFETCH_DIRECTORY_ENTRIES;
    use crate::client::ExplorerPrefetchResult;
    use crate::protocol::{FileEntry, ServerInfo};
    use crate::state::ConnectionState;

    let (cmd_tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let ctx = egui::Context::default();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::HexuDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.explorer.current_cwd = "/work".into();

    state.prefetch_explorer("src".into(), true);
    state.prefetch_explorer("other".into(), true);
    let UiCommand::PrefetchExplorer {
        id,
        directory: true,
        ..
    } = sent.try_recv().unwrap()
    else {
        panic!("expected one speculative directory request");
    };
    assert!(sent.try_recv().is_err());

    let file = FileEntry {
        name: "lib.rs".into(),
        kind: "file".into(),
        size: Some(4),
        ..Default::default()
    };
    events
        .send(DaemonEvent::ExplorerPrefetched {
            id,
            result: Some(ExplorerPrefetchResult::Directory(vec![file.clone()])),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.explorer.current_path, "");
    assert!(!state.explorer.file_tree.is_expanded("src"));
    state.open_explorer_folder(Some("src".into()));
    assert_eq!(state.explorer.files[0].path, "src/lib.rs");
    assert!(sent.try_recv().is_err());

    state.request_explorer_preview("/work".into(), "old.rs".into());
    let UiCommand::ReadFile { request_id, .. } = sent.try_recv().unwrap() else {
        panic!("expected foreground preview request");
    };
    state.prefetch_explorer("src/lib.rs".into(), false);
    let UiCommand::PrefetchExplorer {
        id,
        directory: false,
        ..
    } = sent.try_recv().unwrap()
    else {
        panic!("expected speculative file request");
    };
    events
        .send(DaemonEvent::ExplorerPrefetched {
            id,
            result: Some(ExplorerPrefetchResult::Text("code".into())),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.preview_path.is_none());
    assert!(state.explorer.open_prefetched_file("src/lib.rs"));
    events
        .send(DaemonEvent::FileContentLoaded {
            request_id: Some(request_id),
            cwd: "/work".into(),
            path: "old.rs".into(),
            content: "late".into(),
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.explorer.preview_path.as_deref(), Some("src/lib.rs"));
    assert_eq!(state.explorer.preview_content, "code");
    assert!(sent.try_recv().is_err());

    state.prefetch_explorer("huge".into(), true);
    let UiCommand::PrefetchExplorer { id, .. } = sent.try_recv().unwrap() else {
        unreachable!()
    };
    state.explorer_prefetched(
        id,
        Some(ExplorerPrefetchResult::Directory(vec![
            file;
            MAX_PREFETCH_DIRECTORY_ENTRIES
                + 1
        ])),
    );
    assert!(state.explorer.file_tree.get_dir("huge").is_none());

    state.prefetch_explorer("old-dir".into(), true);
    let UiCommand::PrefetchExplorer { id, .. } = sent.try_recv().unwrap() else {
        unreachable!()
    };
    state.explorer.invalidate_prefetched_files();
    state.explorer_prefetched(id, Some(ExplorerPrefetchResult::Directory(Vec::new())));
    assert!(state.explorer.file_tree.get_dir("old-dir").is_none());
    assert!(!state.explorer.open_prefetched_file("src/lib.rs"));
}
