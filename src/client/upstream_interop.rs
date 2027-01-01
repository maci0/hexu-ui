use super::{ArchiveTarget, DaemonClientHandle, DaemonEvent, TerminalSlot, TurnOutcome, UiCommand};
use crate::ask::{Ask, RenameTarget};
use crate::config::AppConfig;
use crate::protocol::{
    CreateAgentParams, CreateWorkspaceParams, DiffCompare, PermissionAnswer, TerminalColors,
    TerminalFrame, TimelineItem, WorkspaceDescriptor, WorkspaceSource,
};
use crate::state::{AppState, ConnectionState};
use serde_json::json;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

struct Session {
    client: DaemonClientHandle,
    context: egui::Context,
    state: AppState,
    state_tx: crossbeam_channel::Sender<DaemonEvent>,
    pending: VecDeque<DaemonEvent>,
}

impl Session {
    fn new(url: &str) -> Self {
        let context = egui::Context::default();
        let client = super::spawn_daemon_client(url.into(), None, context.clone(), None);
        let (state_tx, event_rx) = crossbeam_channel::unbounded();
        let state = AppState::new(
            url.into(),
            None,
            Default::default(),
            Default::default(),
            Some(DaemonClientHandle {
                cmd_tx: client.cmd_tx.clone(),
                event_rx,
            }),
            AppConfig::default(),
        );
        Self {
            client,
            context,
            state,
            state_tx,
            pending: VecDeque::new(),
        }
    }

    fn send(&self, cmd: UiCommand) {
        self.client.send(cmd);
    }

    fn receive<T>(&mut self, label: &str, mut extract: impl FnMut(&DaemonEvent) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if let Some((index, value)) = self
                .pending
                .iter()
                .enumerate()
                .find_map(|(i, event)| extract(event).map(|value| (i, value)))
            {
                self.pending.remove(index);
                return value;
            }
            let event = self
                .client
                .event_rx
                .recv_deadline(deadline)
                .unwrap_or_else(|err| {
                    let recent = self
                        .pending
                        .iter()
                        .rev()
                        .take(12)
                        .map(|event| format!("{event:?}").chars().take(380).collect::<String>())
                        .collect::<Vec<_>>();
                    panic!("{label}: {err}; recent events: {recent:#?}");
                });
            self.state_tx.send(event.clone()).unwrap();
            self.state.drain_daemon_events(&self.context);
            match event {
                DaemonEvent::Batch(events) => self.pending.extend(events),
                DaemonEvent::CreateFailed(ref reason) => panic!("{label}: create failed: {reason}"),
                DaemonEvent::Disconnected { ref reason } => {
                    panic!("{label}: disconnected: {reason}")
                }
                _ => self.pending.push_back(event),
            }
        }
    }

    fn ask(&mut self, ask: Ask) {
        self.send(UiCommand::Ask(ask.clone()));
        self.receive("RPC reply", |event| match event {
            DaemonEvent::Answered {
                ask: answered,
                output,
            } if *answered == ask => {
                output
                    .as_ref()
                    .unwrap_or_else(|err| panic!("{ask:?}: {err}"));
                Some(())
            }
            _ => None,
        });
    }

    fn create_workspace(&mut self, source: WorkspaceSource, title: &str) -> WorkspaceDescriptor {
        self.send(UiCommand::CreateWorkspace(CreateWorkspaceParams {
            source,
            title: Some(title.into()),
            agent: None,
            idempotency_key: None,
        }));
        self.receive("workspace create", |event| match event {
            DaemonEvent::WorkspaceCreated {
                workspace, error, ..
            } => {
                assert_eq!(error, &None);
                assert!(!workspace.id.is_empty());
                Some(workspace.clone())
            }
            _ => None,
        })
    }

    fn create_agent(&mut self, cwd: &str, workspace: &str, title: &str) -> String {
        self.send(UiCommand::CreateAgent(CreateAgentParams {
            provider: "mock".into(),
            cwd: cwd.into(),
            workspace_id: Some(workspace.into()),
            title: Some(title.into()),
            mode_id: Some("load-test".into()),
            system_prompt: None,
            profile_name: None,
            model: None,
            thinking_option_id: None,
            provider_options: Default::default(),
            subscription_account_id: None,
            daybreak: None,
            initial_prompt: None,
            client_message_id: None,
            images: vec![],
            agent_id: None,
            sandbox: None,
        }));
        self.receive("mock agent create", |event| match event {
            DaemonEvent::AgentCreated { agent, error } => {
                assert_eq!(error, &None);
                assert!(!agent.id.is_empty());
                assert_eq!(agent.provider, "mock");
                assert_eq!(agent.workspace_id.as_deref(), Some(workspace));
                Some(agent.id.clone())
            }
            _ => None,
        })
    }

    fn directory(&mut self, workspace: &str, agent: &str) {
        self.receive("workspace directory snapshot", |event| match event {
            DaemonEvent::WorkspacesSnapshot { workspaces, .. }
                if workspaces.iter().any(|entry| entry.id == workspace) =>
            {
                Some(())
            }
            _ => None,
        });
        self.receive("agent directory snapshot", |event| match event {
            DaemonEvent::AgentsSnapshot(entries)
                if entries.iter().any(|(entry, _)| entry.id == agent) =>
            {
                Some(())
            }
            _ => None,
        });
        assert!(self.state.workspaces.contains_key(workspace));
        assert!(self.state.agents.get(agent).is_some());
    }

    fn prompt(&self, agent_id: &str, message_id: &str, text: &str) {
        self.send(UiCommand::SendMessage {
            agent_id: agent_id.into(),
            text: text.into(),
            client_message_id: message_id.into(),
            active_turn_behavior: "queue".into(),
            images: vec![],
        });
    }
}

fn terminals(session: &mut Session, cwd: &str, workspace: &str) {
    session.send(UiCommand::CreateTerminal {
        cwd: cwd.into(),
        workspace: Some(workspace.into()),
        rows: 24,
        cols: 80,
        colors: TerminalColors {
            foreground: 0xe0e0e0,
            background: 0x202020,
        },
        quick: None,
        install: None,
    });
    let terminal = session.receive("terminal create", |event| match event {
        DaemonEvent::TerminalCreated { result, .. } => Some(result.as_ref().unwrap().id.clone()),
        _ => None,
    });
    session.send(UiCommand::ObserveTerminal {
        slot: TerminalSlot::Main,
        terminal_id: Some(terminal.clone()),
        generation: 10,
        rows: 24,
        cols: 80,
        resume: None,
    });
    session.receive("terminal subscribed", |event| match event {
        DaemonEvent::TerminalResumed { generation: 10, .. }
        | DaemonEvent::TerminalFrame { generation: 10, .. } => Some(()),
        DaemonEvent::TerminalEnded {
            generation: 10,
            error,
        } => panic!("terminal subscription: {error:?}"),
        _ => None,
    });
    session.send(UiCommand::ResizeTerminal {
        terminal_id: terminal.clone(),
        rows: 33,
        cols: 101,
        claim: true,
    });
    session.send(UiCommand::SendTerminalInput {
        terminal_id: terminal.clone(),
        // The shell echo cannot match the unescaped output token.
        data: "stty size; printf 'interop-%s\\n' 'terminal-output'\r".into(),
    });
    let mut output = Vec::new();
    session.receive("terminal input, output and resize", |event| match event {
        DaemonEvent::TerminalFrame {
            generation: 10,
            frame: TerminalFrame::Output(bytes),
        } => {
            output.extend(bytes);
            let text = String::from_utf8_lossy(&output);
            (text.contains("33 101") && text.contains("interop-terminal-output")).then_some(())
        }
        _ => None,
    });
    session.send(UiCommand::ListTerminals {
        cwd: Some(cwd.into()),
    });
    session.receive("terminal list", |event| match event {
        DaemonEvent::TerminalsListed { terminals, .. }
            if terminals.iter().any(|entry| entry.id == terminal) =>
        {
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::CloseTerminal {
        terminal_id: terminal.clone(),
    });
    session.receive("terminal close", |event| match event {
        DaemonEvent::TerminalClosed {
            terminal_id,
            success,
        } if *terminal_id == terminal => {
            assert!(success);
            Some(())
        }
        _ => None,
    });
}

fn git_and_files(session: &mut Session, cwd: &str) {
    session.send(UiCommand::FetchCheckoutStatus { cwd: cwd.into() });
    session.receive("checkout status", |event| match event {
        DaemonEvent::CheckoutStatus(status) if status.cwd == cwd => {
            assert!(status.is_git);
            assert_eq!(status.current_branch.as_deref(), Some("main"));
            assert_eq!(status.is_dirty, Some(true));
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::FetchDiff {
        cwd: cwd.into(),
        compare: DiffCompare::uncommitted(),
        ignore_whitespace: false,
        force: true,
        epoch: 73,
    });
    session.receive("diff file list", |event| match event {
        DaemonEvent::DiffListed {
            epoch: 73, files, ..
        } => {
            assert!(files.iter().any(|file| file.path == "fixture.txt"));
            Some(())
        }
        DaemonEvent::DiffLoaded {
            epoch: 73,
            error: Some(error),
            ..
        } => panic!("diff: {error}"),
        _ => None,
    });
    session.receive("diff file body", |event| match event {
        DaemonEvent::DiffBodies {
            epoch: 73, updates, ..
        } => {
            assert!(updates.iter().any(|(path, hunks)| path == "fixture.txt"
                && hunks.iter().flat_map(|hunk| &hunk.lines).any(
                    |line| line.kind == "add" && line.content.contains("updated for interop")
                )));
            Some(())
        }
        _ => None,
    });
    session.receive("completed diff", |event| match event {
        DaemonEvent::DiffFinished {
            epoch: 73,
            omitted,
            error,
            ..
        } => {
            assert!(omitted.is_empty());
            assert_eq!(error, &None);
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::ReleaseDiff);
    session.send(UiCommand::ReadFile {
        request_id: "interop-read".into(),
        cwd: cwd.into(),
        path: "fixture.txt".into(),
    });
    session.receive("file read", |event| match event {
        DaemonEvent::FileContentLoaded {
            request_id,
            content,
            error,
            ..
        } if request_id.as_deref() == Some("interop-read") => {
            assert_eq!(error, &None);
            assert_eq!(content, "updated for interop\n");
            Some(())
        }
        _ => None,
    });
}

// Send the production hello with an obsolete version, then feed the actual
// rejection back through the same client decoder used during sign-in.
fn rejects_obsolete_protocol(url: &str) {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::Message;

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
            let mut hello: serde_json::Value = serde_json::from_str(&crate::protocol::build_hello(
                "upstream-interop-obsolete",
                None,
                None,
            ))
            .unwrap();
            hello["protocolVersion"] = json!(0);
            ws.send(Message::Text(hello.to_string().into()))
                .await
                .unwrap();
            let Message::Text(reply) = ws.next().await.unwrap().unwrap() else {
                panic!("expected the stock daemon to explain its handshake rejection");
            };
            let rejection: serde_json::Value = serde_json::from_str(&reply).unwrap();
            assert_eq!(rejection["type"], "hello.rejected");
            assert_eq!(rejection["reason"], "incompatible_protocol");
            let (tx, rx) = crossbeam_channel::unbounded();
            let mut requests = super::requests::Requests::default();
            super::inbound::handle_inbound_text(
                &reply,
                &tx,
                &egui::Context::default(),
                &mut requests,
            );
            assert_eq!(
                requests.handshake_failure.as_deref(),
                crate::protocol::hello_close_message(4003, "")
            );
            assert!(rx.try_recv().is_err());
            let Message::Close(Some(close)) = ws.next().await.unwrap().unwrap() else {
                panic!("expected the stock daemon to close the obsolete session");
            };
            assert_eq!(u16::from(close.code), 4003);
        })
        .await
        .expect("obsolete protocol rejection");
    });
}

#[test]
#[ignore = "run with bun scripts/test-upstream-paseo.ts"]
fn stock_upstream_paseo() {
    let url = std::env::var("UPSTREAM_INTEROP_URL").expect("use the interop runner");
    assert!(
        url.strip_prefix("ws://127.0.0.1:")
            .and_then(|url| url.strip_suffix("/ws"))
            .and_then(|port| port.parse::<u16>().ok())
            .is_some_and(|port| port >= 1024 && port != 6767)
    );
    rejects_obsolete_protocol(&url);
    let cwd = std::env::var("UPSTREAM_INTEROP_PROJECT").unwrap();
    let mut session = Session::new(&url);
    session.send(UiCommand::SetAlerts(false));
    session.send(UiCommand::SetClipboardSync(true));
    let info = session.receive("stock upstream handshake", |event| match event {
        DaemonEvent::Connected(info) => Some(info.clone()),
        _ => None,
    });
    assert!(!info.server_id.is_empty());
    assert!(!info.version.is_empty());
    assert_eq!(info.wire_protocol_version(), 0);
    assert!(!info.is_hexu_daemon());
    assert!(info.tp3_shm.is_none());
    assert!(info.features.plugin_registry);
    assert!(!info.features.workspace_board);
    assert!(!info.features.workspace_board_pins);
    assert!(matches!(
        session.state.connection,
        ConnectionState::Connected(_)
    ));
    session.receive("initial plugins directory", |event| match event {
        DaemonEvent::PluginsListed(list) => {
            for id in [
                "manager",
                "visual-ask",
                "cua-driver",
                "tailremote",
                "subscriptions",
                "sortie",
                "parquet",
                "workspace-board",
            ] {
                assert!(
                    !list.iter().any(|plugin| plugin.is_running(id)),
                    "{id} should be absent"
                );
            }
            Some(())
        }
        _ => None,
    });
    assert!(session.state.plugins_listed);
    assert!(!session.state.manager_available());

    let ws = session.create_workspace(
        WorkspaceSource::Directory {
            path: cwd.clone(),
            project_id: None,
        },
        "Interop workspace",
    );
    session.ask(Ask::Rename {
        target: RenameTarget::Workspace(ws.id.clone()),
        name: "Renamed interop workspace".into(),
    });
    session.receive("workspace rename broadcast", |event| match event {
        DaemonEvent::WorkspaceUpsert(entry)
            if entry.id == ws.id && entry.title.as_deref() == Some("Renamed interop workspace") =>
        {
            Some(())
        }
        _ => None,
    });
    let disposable =
        session.create_workspace(WorkspaceSource::ManagedDirectory, "Archive this workspace");
    session.ask(Ask::ArchiveWorkspace {
        workspace_id: disposable.id.clone(),
        force: false,
    });
    session.receive("archived workspace removed", |event| match event {
        DaemonEvent::WorkspaceRemove { id, .. } if *id == disposable.id => Some(()),
        _ => None,
    });
    println!("JSON negotiation, plugin discovery and workspace lifecycle passed");

    let agent = session.create_agent(&cwd, &ws.id, "Interop mock agent");
    session.send(UiCommand::RefreshAll);
    session.directory(&ws.id, &agent);
    session.send(UiCommand::SubscribeTimelines {
        agent_ids: vec![agent.clone()],
    });
    const PROMPT: &str = "emit synthetic permission with long options";
    session.prompt(&agent, "interop-allow", PROMPT);
    session.receive("prompt acknowledged", |event| match event {
        DaemonEvent::MessageAnswered {
            client_message_id,
            error,
            ..
        } if client_message_id == "interop-allow" => {
            // Upstream may accept a prompt into its durable queue before dispatch.
            // The live permission request below proves that it reached the mock provider.
            assert_eq!(error, &None);
            Some(())
        }
        _ => None,
    });
    let (request_id, action_id) = session.receive("live permission request", |event| match event {
        DaemonEvent::PermissionRequested { agent_id, request } if *agent_id == agent => {
            let action = request
                .actions
                .as_ref()
                .unwrap()
                .iter()
                .find(|action| action.behavior == "allow")
                .unwrap();
            Some((request.id.clone(), action.id.clone()))
        }
        _ => None,
    });
    session.send(UiCommand::RespondPermission {
        agent_id: agent.clone(),
        request_id: request_id.clone(),
        answer: PermissionAnswer::Allow {
            action_id: Some(action_id),
            updated_input: None,
        },
    });
    session.receive("permission resolved", |event| match event {
        DaemonEvent::PermissionResolved {
            agent_id,
            request_id: id,
        } if *agent_id == agent && *id == request_id => Some(()),
        _ => None,
    });
    session.receive("completed turn", |event| match event {
        DaemonEvent::TurnEnded {
            agent_id,
            outcome: TurnOutcome::Completed,
        } if *agent_id == agent => Some(()),
        _ => None,
    });
    // The permission fixture completes without streaming an assistant row.
    // A regular load-test turn streams assistant text until it is canceled.
    session.prompt(&agent, "interop-cancel", "Stream an interop test turn");
    session.receive("live assistant output", |event| match event {
        DaemonEvent::TimelineStreamItem { agent_id, live }
            if *agent_id == agent
                && matches!(&live.item,
                TimelineItem::AssistantMessage { text, .. } if !text.is_empty()) =>
        {
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::FetchAgent {
        agent_id: agent.clone(),
    });
    session.receive("running agent status", |event| match event {
        DaemonEvent::AgentUpsert(snapshot, _)
            if snapshot.id == agent && snapshot.status == "running" =>
        {
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::CancelAgent {
        agent_id: agent.clone(),
    });
    session.receive("canceled turn", |event| match event {
        DaemonEvent::TurnEnded {
            agent_id,
            outcome: TurnOutcome::Canceled,
        } if *agent_id == agent => Some(()),
        _ => None,
    });
    session.send(UiCommand::FetchTimeline {
        agent_id: agent.clone(),
        before: None,
        limit: 50,
        hover: false,
    });
    session.receive("timeline history", |event| match event {
        DaemonEvent::TimelineLoaded { agent_id, page, .. }
            if *agent_id == agent
                && page.entries.iter().any(|entry| {
                    matches!(&entry.item,
                TimelineItem::UserMessage { text, .. } if text == PROMPT)
                }) =>
        {
            Some(())
        }
        _ => None,
    });
    println!("Mock agent list, prompts, permission, stream, cancellation and history passed");

    git_and_files(&mut session, &cwd);
    terminals(&mut session, &cwd, &ws.id);
    println!("Git status, diff, file contents and terminal lifecycle passed");

    session.send(UiCommand::WatchBoard(Some((19, ws.id.clone()))));
    session.receive("missing board feed", |event| match event {
        DaemonEvent::BoardFeed { watch: 19, result } => {
            assert!(result.as_ref().unwrap_err().contains(crate::board::PLUGIN));
            Some(())
        }
        _ => None,
    });
    for (call, method, input) in [
        (
            20,
            "post",
            json!({ "workspaceId": ws.id, "text": "Interop test" }),
        ),
        (
            21,
            "pin",
            json!({ "workspaceId": ws.id, "postId": 1, "pinned": true }),
        ),
    ] {
        session.send(UiCommand::PluginCall {
            plugin_id: crate::board::PLUGIN.into(),
            method: method.into(),
            input,
            call,
        });
        session.receive("missing board produces an RPC error", |event| match event {
            DaemonEvent::PluginCallAnswered {
                call: answered,
                output,
                ..
            } if *answered == call => {
                assert!(output.as_ref().unwrap_err().contains(crate::board::PLUGIN));
                Some(())
            }
            _ => None,
        });
    }
    session.pending.clear();
    session.send(UiCommand::Reconnect {
        url: url.clone(),
        password: None,
    });
    session.receive("connected again", |event| match event {
        DaemonEvent::Connected(again) if again.server_id == info.server_id => Some(()),
        _ => None,
    });
    session.directory(&ws.id, &agent);
    assert!(!session.state.workspaces.contains_key(&disposable.id));
    assert_eq!(
        session.state.workspaces[&ws.id].title.as_deref(),
        Some("Renamed interop workspace")
    );

    let to_archive = session.create_agent(&cwd, &ws.id, "Archive this agent");
    session.send(UiCommand::Archive(ArchiveTarget::Agent(to_archive.clone())));
    session.receive("agent archive", |event| match event {
        DaemonEvent::ArchiveAnswered {
            target: ArchiveTarget::Agent(id),
            result,
        } if *id == to_archive => {
            assert_eq!(result, &Ok(()));
            Some(())
        }
        _ => None,
    });
    session.send(UiCommand::ListArchivedAgents { since: None });
    session.receive("archived agent directory", |event| match event {
        DaemonEvent::ArchivedAgentsListed { list, .. }
            if list.iter().any(|(entry, _)| entry.id == to_archive) =>
        {
            Some(())
        }
        _ => None,
    });
    println!("Missing-plugin error, reconnect/resync and agent archive passed");
    std::fs::write(
        std::env::var_os("UPSTREAM_INTEROP_SELECTION").unwrap(),
        json!({ "workspace": ws.id, "agent": agent }).to_string(),
    )
    .unwrap();
}
