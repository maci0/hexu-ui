use super::parse_remote_resources_payload;
use crate::client::{DaemonClientHandle, DaemonEvent};
use crate::config::AppConfig;
use crate::processes::Owner;
use crate::protocol::ServerInfo;
use crate::state::AppState;
use crate::theme::ThemeKind;

#[test]
fn one_remote_sample_per_source_and_one_row_per_process() {
    let ctx = egui::Context::default();
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "wss://example.test/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let connect = |state: &mut AppState, server: &str, host: &str| {
        events.send(DaemonEvent::Connected(ServerInfo {
            server_id: server.into(),
            hostname: host.into(),
            hexu_tag: Some("test".into()),
            ..Default::default()
        })).unwrap();
        state.drain_daemon_events(&ctx);
    };
    let deliver = |state: &mut AppState, payload: &serde_json::Value| {
        events.send(DaemonEvent::HostResourcesSnapshot(payload.clone())).unwrap();
        state.drain_daemon_events(&ctx);
    };
    let row = serde_json::json!({
        "pid": 42, "started": 7, "ownerKind": "agent", "ownerId": "same",
        "cpu": 25.0, "diskRead": 1024, "netTx": 8, "memory": 4096
    });
    let mut sample = serde_json::json!({
        "hostname": "build.one", "sampledAtMs": 1000, "cores": 4,
        "processes": [row, row]
    });
    connect(&mut state, "a", "build.one");
    // The older response omits backendId. A retry can have a new request ID.
    deliver(&mut state, &sample);
    let revision = state.processes.revision;
    let fs_revision = state.fs_stats.revision;
    let disk = state.processes.owner_history["agent same"].total_disk;
    assert_eq!(state.processes.snapshot.processes.len(), 1);
    assert_eq!(state.processes.history[0].cpu, 25.0);
    assert_eq!(state.processes.history[0].memory, 4096);
    assert_eq!(state.processes.history[0].net_tx, 8);
    assert!(disk > 0);
    sample["backendId"] = "paseo".into();
    sample["requestId"] = "retry".into();
    deliver(&mut state, &sample);
    assert_eq!(state.processes.revision, revision);
    assert_eq!(state.fs_stats.revision, fs_revision);
    assert_eq!(state.processes.owner_history["agent same"].total_disk, disk);

    sample["sampledAtMs"] = 1001.into();
    sample["processes"][0]["started"] = 8.into();
    sample["processes"][1]["started"] = 8.into();
    deliver(&mut state, &sample);
    sample["sampledAtMs"] = 1000.into();
    deliver(&mut state, &sample);
    assert_eq!(state.processes.history.len(), 2);
    assert_eq!(state.processes.owner_history["agent same"].cpu.len(), 2);
    assert_eq!(state.processes.snapshot.processes[0].started, 8);

    // A different backend owns a distinct native ID, even on the same server.
    sample["backendId"] = "second".into();
    deliver(&mut state, &sample);
    assert_eq!(state.processes.history.len(), 1);
    assert_eq!(state.processes.owner_history["agent same"].total_disk, disk);

    // Old responses can arrive even after all points in the graph have changed.
    for n in 1..=crate::processes::PERF_HISTORY_LEN {
        sample["sampledAtMs"] = (1000 + n).into();
        deliver(&mut state, &sample);
    }
    let revision = state.processes.revision;
    sample["backendId"] = "paseo".into();
    sample["sampledAtMs"] = 1000.into();
    deliver(&mut state, &sample);
    assert_eq!(state.processes.revision, revision, "old backend replay");

    // Equal hostnames on two server connections must not preserve the first history.
    connect(&mut state, "b", "build.one");
    assert!(state.processes.owner_history.is_empty());
    deliver(&mut state, &sample);
    assert_eq!(state.processes.history.len(), 1);
    connect(&mut state, "c", "build.two");
    deliver(&mut state, &sample);
    assert!(state.processes.history.is_empty(), "late response from the previous host");
    sample["hostname"] = "build.two".into();
    deliver(&mut state, &sample);
    assert_eq!(state.processes.owner_history["agent same"].total_disk, disk);
}

#[test]
fn local_and_remote_collectors_do_not_feed_the_same_history() {
    let mut state = AppState::new(
        "ws://127.0.0.1:1/ws".into(), None, ThemeKind::PaseoDark,
        fastframe_text::detect(), None, AppConfig::default(),
    );
    let hostname = state.processes.hostname().to_owned();
    if hostname.is_empty() {
        return;
    }
    state.connection = super::ConnectionState::Connected(ServerInfo {
        hostname: hostname.clone(), ..Default::default()
    });
    let payload = serde_json::json!({ "cores": 2, "hostname": hostname, "requestId": "res-1" });
    assert!(state.sees_processes());
    state.apply_remote_resources(&payload);
    assert!(state.processes.history.is_empty());
    state.daemon_url = "wss://elsewhere.test/ws".into();
    assert!(!state.sees_processes());
    state.apply_remote_resources(&payload);
    state.apply_remote_resources(&payload);
    assert_eq!(state.processes.history.len(), 1);
}

#[test]
fn parses_remote_resources_snapshot_and_handles_unsupported() {
    let payload: serde_json::Value = serde_json::from_str(
        r#"{
            "requestId": "res-1",
            "hostname": "remote-box",
            "platform": "linux",
            "sampledAtMs": 1700000000000,
            "cores": 16,
            "totalMemory": 32000000000,
            "availableMemory": 16000000000,
            "swapTotal": 8000000000,
            "swapUsed": 1000000000,
            "zramOrigBytes": 2000000000,
            "zramComprBytes": 500000000,
            "zramCount": 1,
            "oomKillsDelta": 0,
            "dirtyBytes": 4096000,
            "writebackBytes": 0,
            "pageCacheBytes": 4000000000,
            "diskTotal": 500000000000,
            "diskFree": 200000000000,
            "inotifyInstances": 4,
            "inotifyWatches": 1200,
            "inotifyMaxWatches": 524288,
            "inotifyMaxInstances": 1024,
            "psiCpu": { "someAvg10": 1.2, "someAvg60": 0.5, "someAvg300": 0.1, "fullAvg10": 0.0, "fullAvg60": 0.0, "fullAvg300": 0.0 },
            "psiMem": { "someAvg10": 0.4, "someAvg60": 0.2, "someAvg300": 0.0, "fullAvg10": 0.0, "fullAvg60": 0.0, "fullAvg300": 0.0 },
            "psiIo": { "someAvg10": 2.5, "someAvg60": 1.0, "someAvg300": 0.5, "fullAvg10": 0.3, "fullAvg60": 0.1, "fullAvg300": 0.0 },
            "netTotalRxBps": 125000,
            "netTotalTxBps": 45000,
            "netIfaces": [{ "name": "eth0", "rxBps": 125000, "txBps": 45000 }],
            "nvme": [{ "device": "nvme0", "model": "WD Black", "tempC": 42, "warnC": 75, "critC": 82, "linkSpeed": "16.0 GT/s PCIe", "linkWidth": "4" }],
            "mounts": [{ "mountPoint": "/", "fstype": "btrfs", "source": "/dev/nvme0n1p2", "readOnly": false, "totalBytes": 500000000000, "availBytes": 200000000000, "usedBytes": 300000000000 }],
            "processes": [{
                "pid": 4242,
                "parent": 1,
                "started": 99,
                "name": "vite",
                "args": "--port 5173",
                "ownerKind": "agent",
                "ownerId": "agent-1",
                "ownerCwd": "/srv/app",
                "cpu": 12.5,
                "memory": 256000000,
                "diskRead": 4096,
                "diskWrite": 1024,
                "listeningPorts": [5173]
            }]
        }"#,
    )
    .expect("valid json");
    let (proc_snap, fs_snap) = parse_remote_resources_payload(&payload).expect("valid payload");
    assert_eq!(proc_snap.cores, 16);
    assert_eq!(proc_snap.inotify_watches, 1200);
    assert_eq!(proc_snap.processes.len(), 1);
    assert_eq!(proc_snap.processes[0].listening_ports, vec![5173]);
    assert_eq!(fs_snap.filesystems.len(), 1);
    assert_eq!(fs_snap.kernel.net.rx_bps, 125_000);
    assert_eq!(fs_snap.kernel.nvme[0].temp_c, Some(42));
    assert_eq!(fs_snap.kernel.vfs.inotify.max_user_watches, 524288);
    assert_eq!(fs_snap.filesystems[0].health.label, "Calm");
    assert_eq!(fs_snap.overall_health.label, "Calm");
    let mut full = payload.clone();
    full["mounts"][0]["usedBytes"] = 480_000_000_000_u64.into();
    full["mounts"][0]["availBytes"] = 20_000_000_000_u64.into();
    let (_, fs_snap) = parse_remote_resources_payload(&full).expect("valid payload");
    assert_eq!(fs_snap.overall_health.label, "Full", "worded as for this computer");
    assert_eq!(fs_snap.overall_health.reason, "/ · 96% space used");
    assert!(!proc_snap.has_net_io);
    assert!(proc_snap.gpus.is_empty());
}

#[test]
fn a_remote_answer_without_filesystems_keeps_the_known_ones() {
    let ctx = egui::Context::default();
    let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        String::new(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let mut answer = |asked_fs: bool, mounts: serde_json::Value| {
        state.remote_resources.asked_fs = asked_fs;
        let payload = serde_json::json!({ "cores": 4, "mounts": mounts });
        event_tx.send(DaemonEvent::HostResourcesSnapshot(payload)).unwrap();
        state.drain_daemon_events(&ctx);
        (state.fs_stats.snapshot.filesystems.len(), state.remote_resources.received_fs)
    };
    let full = serde_json::json!([{ "mountPoint": "/", "totalBytes": 100, "usedBytes": 97, "availBytes": 3 }]);
    assert_eq!(answer(false, serde_json::json!([])), (0, false));
    assert_eq!(answer(true, full), (1, true));
    assert_eq!(answer(false, serde_json::json!([])), (1, true));
    assert_eq!(answer(true, serde_json::json!([])), (0, true), "unmounted since");
}

#[test]
fn parses_remote_resources_gpu_net_io_and_process_metadata() {
    let payload: serde_json::Value = serde_json::from_str(
        r#"{
            "cores": 8,
            "totalMemory": 16000000000,
            "hasNetIo": true,
            "gpus": [{
                "id": "gpu0",
                "name": "NVIDIA RTX 4090",
                "driver": "nvidia",
                "pciSlot": "0000:01:00.0",
                "utilization": 62.5,
                "vramUsed": 4294967296,
                "vramTotal": 25769803776
            }],
            "processes": [{
                "pid": 9001,
                "parent": 100,
                "started": 777,
                "startUnixSecs": 1700000123,
                "name": "python",
                "args": "train.py",
                "ownerKind": "agent",
                "ownerId": "agent-gpu",
                "cpu": 140.0,
                "memory": 1073741824,
                "diskRead": 2048,
                "diskWrite": 8192,
                "netRx": 524288,
                "netTx": 131072,
                "gpu": 61.5,
                "vram": 4000000000,
                "threads": 24,
                "openFds": 180,
                "listeningPorts": [8000]
            }]
        }"#,
    )
    .expect("valid json");
    let (proc_snap, _fs_snap) = parse_remote_resources_payload(&payload).expect("valid payload");
    assert!(proc_snap.has_net_io);
    assert_eq!(proc_snap.gpus.len(), 1);
    assert_eq!(proc_snap.gpus[0].id, "gpu0");
    assert_eq!(proc_snap.gpus[0].name, "NVIDIA RTX 4090");
    assert_eq!(proc_snap.gpus[0].driver, "nvidia");
    assert_eq!(proc_snap.gpus[0].pci_slot.as_deref(), Some("0000:01:00.0"));
    assert_eq!(proc_snap.gpus[0].utilization, Some(62.5));
    assert_eq!(proc_snap.gpus[0].vram_used, Some(4_294_967_296));
    assert_eq!(proc_snap.gpus[0].vram_total, Some(25_769_803_776));
    assert_eq!(proc_snap.processes.len(), 1);
    let p = &proc_snap.processes[0];
    assert_eq!(p.net.rx, 524_288);
    assert_eq!(p.net.tx, 131_072);
    assert_eq!(p.gpu, 61.5);
    assert_eq!(p.vram, 4_000_000_000);
    assert_eq!(p.threads, 24);
    assert_eq!(p.open_fds, 180);
    assert_eq!(p.started_at, 1_700_000_123);
    assert_eq!(p.listening_ports, vec![8000]);
}

#[test]
fn the_busy_total_counts_agents_that_no_list_shows() {
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        None,
        AppConfig::default(),
    );
    for (cpu, total) in [(19.0, 0.0), (97.0, 97.0), (12.0, 12.0), (9.0, 0.0)] {
        state.processes.snapshot.processes = vec![crate::processes::ProcessInfo {
            pid: 10,
            parent: 1,
            started: 1,
            started_at: 0,
            name: "vite".into(),
            args: String::new(),
            owner: Owner::Agent { id: "archived".into(), cwd: None, workspace: None },
            cpu,
            memory: 0,
            disk: Default::default(),
            net: Default::default(),
            gpu: 0.0,
            vram: 0,
            live_cwd: None,
            listening_ports: Vec::new(),
            active_connections: Vec::new(),
            open_scratch_paths: Vec::new(),
            threads: 0,
            open_fds: 0,
        }];
        state.refresh_busy_agents();
        assert!(state.busy_agents.is_empty() && state.busy_workspaces.is_empty());
        assert_eq!(state.busy_total, total);
    }
}

#[test]
fn transient_disconnect_keeps_sees_processes_stable() {
    let (cmd_tx, _sent) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let mut state = AppState::new(
        "ws://127.0.0.1:6767/ws".into(),
        None,
        ThemeKind::PaseoDark,
        fastframe_text::detect(),
        Some(DaemonClientHandle { cmd_tx, event_rx }),
        AppConfig::default(),
    );
    let local_host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .unwrap_or_default()
        .trim()
        .to_owned();
    let ctx = egui::Context::default();
    events
        .send(DaemonEvent::Connected(ServerInfo {
            hostname: local_host,
            ..Default::default()
        }))
        .unwrap();
    state.drain_daemon_events(&ctx);
    let connected = state.sees_processes();
    events
        .send(DaemonEvent::Disconnected {
            reason: "transient".into(),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.sees_processes(), connected);
    events
        .send(DaemonEvent::Connecting {
            url: "ws://127.0.0.1:6767/ws".into(),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.sees_processes(), connected);
    state.clear_host_state();
    assert!(!state.sees_processes());
}
