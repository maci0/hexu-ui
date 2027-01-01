use crate::toast::Toast;
use super::{ActiveView, AppState, ConnectionState};

impl AppState {
    /// True when the active daemon connection is on this local machine.
    pub fn is_local_host(&self) -> bool {
        let url = self.daemon_url.trim();
        let local_url = crate::local_diff::is_local_daemon(url)
            || url.starts_with("tp3+unix://")
            || url.starts_with("tp3+shm://");
        if !local_url {
            return false;
        }
        match &self.connection {
            ConnectionState::Connected(info) if !info.hostname.is_empty() => {
                self.processes.runs_here(&info.hostname)
            }
            _ => true,
        }
    }

    pub fn ensure_port_forward_manager(&mut self, ctx: &egui::Context) {
        if self.port_forwards.handle.is_some() {
            return;
        }
        let (handle, rx) = crate::port_forward::spawn_port_forward_manager(ctx.clone());
        self.port_forwards.handle = Some(handle);
        self.port_forwards.events = Some(rx);
        self.sync_port_forward_connection();
    }

    pub fn sync_port_forward_connection(&mut self) {
        let Some(handle) = &self.port_forwards.handle else {
            return;
        };
        let (connected, server_id, supports_tunnel, supports_reverse) = match &self.connection {
            ConnectionState::Connected(info) => (
                true,
                (!info.server_id.is_empty()).then(|| info.server_id.clone()),
                info.features.network_tunnel,
                info.features.reverse_network_tunnel,
            ),
            _ => (false, None, false, false),
        };
        if !connected {
            self.port_forwards.ticket_in_flight = false;
        }
        handle.send(crate::port_forward::PortForwardCommand::DaemonConnectionChanged {
            connected,
            daemon_url: self.daemon_url.clone(),
            server_id,
            supports_tunnel,
            supports_reverse,
        });
    }

    pub fn start_forward_port(
        &mut self,
        ctx: &egui::Context,
        remote_port: u16,
        open_in_browser: bool,
        label: Option<String>,
    ) {
        if let Some(existing) = self.port_forwards.find_forward_for_remote_port(remote_port) {
            if open_in_browser
                && matches!(existing.status, crate::port_forward::PortForwardStatus::Active)
            {
                let url = existing.local_http_url();
                self.open_in_hexu_browser(url);
                return;
            }
        }
        if !self.features().network_tunnel {
            self.show_toast(Toast::warning("The daemon of this host cannot forward ports"));
            return;
        }
        self.ensure_port_forward_manager(ctx);
        if let Some(handle) = &self.port_forwards.handle {
            handle.send(crate::port_forward::PortForwardCommand::StartForward {
                remote_port,
                local_port: None,
                open_in_browser,
                label,
            });
        }
    }

    pub fn start_reverse_port(
        &mut self,
        ctx: &egui::Context,
        local_port: u16,
        remote_port: u16,
        label: Option<String>,
    ) {
        if !self.features().reverse_network_tunnel {
            self.show_toast(Toast::warning("Reverse forwarding needs hexu on the remote host"));
            return;
        }
        self.ensure_port_forward_manager(ctx);
        if let Some(handle) = &self.port_forwards.handle {
            handle.send(crate::port_forward::PortForwardCommand::StartReverse {
                local_port,
                remote_port,
                label,
            });
        }
    }

    pub fn stop_port_forward(&mut self, id: u64) {
        if let Some(handle) = &self.port_forwards.handle {
            handle.send(crate::port_forward::PortForwardCommand::Stop { id });
        }
    }

    pub(super) fn poll_port_forward_events(&mut self, _ctx: &egui::Context) -> bool {
        let mut events = Vec::new();
        if let Some(rx) = &self.port_forwards.events {
            while let Ok(ev) = rx.try_recv() {
                events.push(ev);
            }
        }
        if events.is_empty() {
            return false;
        }
        for ev in events {
            match ev {
                crate::port_forward::PortForwardEvent::Changed(list) => {
                    self.port_forwards.forwards = list;
                    self.port_forwards.version = self.port_forwards.version.wrapping_add(1);
                    self.changes.pane(crate::pane::Pane::Explorer);
                    if self.active_view == ActiveView::Processes {
                        self.changes.everything();
                    }
                }
                crate::port_forward::PortForwardEvent::RequestTicket => {
                    if !self.port_forwards.ticket_in_flight
                        && matches!(self.connection, ConnectionState::Connected(_))
                    {
                        self.port_forwards.ticket_in_flight = true;
                        self.ask(crate::ask::Ask::NetworkTunnelTicket);
                    }
                }
                crate::port_forward::PortForwardEvent::ReadyToOpen { url, .. } => {
                    self.open_in_hexu_browser(url);
                }
                crate::port_forward::PortForwardEvent::Toast(msg) => {
                    self.show_toast(msg);
                }
            }
        }
        true
    }
}
