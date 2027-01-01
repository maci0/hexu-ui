//! Consume only the handshake outcome of a candidate connection before handing it to the UI.

use super::DaemonEvent;
use crate::protocol::ServerInfo;
use crossbeam_channel::{Receiver, TryRecvError};

pub(crate) enum Outcome {
    Waiting,
    More,
    Failed,
    Authenticated(ServerInfo),
}

pub(crate) fn receive(events: &Receiver<DaemonEvent>) -> Outcome {
    for _ in 0..64 {
        match events.try_recv() {
            Ok(DaemonEvent::Connected(info)) => return Outcome::Authenticated(info),
            Ok(DaemonEvent::Disconnected { .. }) | Err(TryRecvError::Disconnected) => {
                return Outcome::Failed;
            }
            Err(TryRecvError::Empty) => return Outcome::Waiting,
            Ok(_) => {}
        }
    }
    Outcome::More
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    #[test]
    fn candidates_ignore_pre_auth_data_and_leave_later_events_for_the_ui() {
        let (tx, rx) = unbounded();
        tx.send(DaemonEvent::AgentsSnapshot(Vec::new())).unwrap();
        assert!(matches!(receive(&rx), Outcome::Waiting));
        tx.send(DaemonEvent::Connected(ServerInfo {
            server_id: "candidate".into(),
            ..Default::default()
        }))
        .unwrap();
        tx.send(DaemonEvent::AgentsSnapshot(Vec::new())).unwrap();
        let Outcome::Authenticated(info) = receive(&rx) else {
            panic!("expected authenticated daemon")
        };
        assert_eq!(info.server_id, "candidate");
        assert!(matches!(rx.try_recv(), Ok(DaemonEvent::AgentsSnapshot(_))));
    }

    #[test]
    fn rejected_candidate_cannot_authenticate_another_attempt() {
        let (old, replaced) = unbounded();
        let (current, candidate) = unbounded();
        old.send(DaemonEvent::Connected(ServerInfo::default()))
            .unwrap();
        drop(replaced);
        current
            .send(DaemonEvent::AgentsSnapshot(Vec::new()))
            .unwrap();
        current
            .send(DaemonEvent::Disconnected {
                reason: "rejected".into(),
            })
            .unwrap();
        assert!(matches!(receive(&candidate), Outcome::Failed));
    }
}
