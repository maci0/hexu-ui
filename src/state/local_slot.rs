//! A host change must never retarget the existing local socket.
use super::{AppState, ConnectionState, DaemonClientHandle};
use crate::client::{DaemonEvent, UiCommand};

#[derive(Default)]
pub(crate) struct LocalSlot {
    pub ctx: Option<egui::Context>,
    parked: Option<(String, DaemonClientHandle, ConnectionState)>,
    pub restored: Option<DaemonEvent>,
}

fn observe(status: &mut ConnectionState, event: DaemonEvent) {
    match event {
        DaemonEvent::Connected(info) => *status = ConnectionState::Connected(info),
        DaemonEvent::Disconnected { reason } => *status = ConnectionState::Disconnected(reason),
        DaemonEvent::Connecting { url } => *status = ConnectionState::Connecting(url),
        DaemonEvent::Batch(events) => {
            for event in events {
                observe(status, event);
            }
        }
        _ => {}
    }
}

impl LocalSlot {
    pub fn drain(&mut self, ctx: &egui::Context) {
        if let Some((_, client, status)) = &mut self.parked {
            for event in client.event_rx.try_iter().take(256) {
                observe(status, event);
            }
            if !client.event_rx.is_empty() {
                ctx.request_repaint();
            }
        }
    }
}

impl AppState {
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn switch_local_client(&mut self, url: &str, password: Option<String>) -> bool {
        self.local_slot.restored = None;
        if self.daemon_url == url || self.client.is_none() {
            return false;
        }
        // The parked socket stays online but cannot answer commands for a hidden layout.
        self.send_cmd(UiCommand::WatchManager(None));
        self.manager.disconnect();
        if self
            .local_slot
            .parked
            .as_ref()
            .is_some_and(|(old, _, _)| old == url)
        {
            let (_, client, status) = self.local_slot.parked.take().unwrap();
            self.client = Some(client);
            if matches!(status, ConnectionState::Connecting(_)) {
                return true;
            }
            if let ConnectionState::Connected(info) = status {
                self.local_slot.restored = Some(DaemonEvent::Connected(info));
                self.send_cmd(UiCommand::RefreshAll);
                return true;
            }
            return false;
        }
        let Some(ctx) = self.local_slot.ctx.clone() else {
            return false;
        };
        if self.local_slot.parked.is_none()
            && crate::cua::shm::is_local_daemon_url(&self.daemon_url)
        {
            let remote = crate::client::spawn_daemon_client(
                url.to_owned(),
                password,
                ctx,
                self.browser.handle.clone(),
            );
            let local = self.client.replace(remote).unwrap();
            self.local_slot.parked =
                Some((self.daemon_url.clone(), local, self.connection.clone()));
            return true;
        }
        false
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[test]
fn remote_failure_keeps_local_transport() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
    let (events, event_rx) = crossbeam_channel::unbounded();
    let local = "ws://127.0.0.1:6767/ws";
    state.daemon_url = local.into();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    state.connection = ConnectionState::Connected(Default::default());
    state.local_slot.ctx = Some(ctx.clone());
    assert!(state.switch_local_client("invalid://remote", None));
    state.daemon_url = "invalid://remote".into();
    state.connection = ConnectionState::Disconnected("password required".into());
    assert!(matches!(commands.try_recv(), Ok(UiCommand::WatchManager(None))));
    assert!(commands.try_recv().is_err());
    events
        .send(DaemonEvent::Connected(Default::default()))
        .unwrap();
    state.local_slot.drain(&ctx);
    assert!(state.switch_local_client(local, None));
    assert!(matches!(commands.try_recv(), Ok(UiCommand::RefreshAll)));
    assert!(matches!(
        state.local_slot.restored,
        Some(DaemonEvent::Connected(_))
    ));
}
