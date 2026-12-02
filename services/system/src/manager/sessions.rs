//! Logged-in sessions, one per manager connection.
//!
//! Each connection registers the sender of its outbound queue; the registry pushes events to
//! one session, the sessions of one user, or every session, and closes sessions (a disabled user,
//! a reset password, a logout, a resumed session elsewhere). Events are best effort: a session
//! whose queue is full misses them (they are hints; the client refetches on a `seq` gap).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use kunlun_common::manager::event::{EventBody, SessionRevokedEvent};
use kunlun_common::wire::manager::ManagerDownstream;
use tokio::sync::mpsc;
use tracing::{debug, info};

/// What a connection's writer sends.
#[derive(Debug, Clone)]
pub enum Outbound {
    /// A frame as it is.
    Frame(ManagerDownstream),
    /// An event; the writer numbers it.
    Event(EventBody),
    /// `session.revoked` with this reason, then close the connection.
    Revoke(String),
}

#[derive(Debug)]
struct Entry {
    user_id: u64,
    peer: SocketAddr,
    tx: mpsc::Sender<Outbound>,
}

/// The sessions.
#[derive(Debug, Default)]
pub struct SessionRegistry {
    next: AtomicU64,
    map: Mutex<HashMap<u64, Entry>>,
}

impl SessionRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// A new session id (from 1).
    pub fn next_id(&self) -> u64 {
        self.next.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Registers session `id` of `user_id`.
    pub fn register(&self, id: u64, user_id: u64, peer: SocketAddr, tx: mpsc::Sender<Outbound>) {
        self.map
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id, Entry { user_id, peer, tx });
    }

    /// Forgets session `id` (its connection closed).
    pub fn remove(&self, id: u64) {
        self.map.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
    }

    /// Open sessions.
    pub fn count(&self) -> usize {
        self.map.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    /// Closes session `id` with `reason`.
    pub fn revoke_session(&self, id: u64, reason: &str) {
        let g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(e) = g.get(&id) {
            info!(
                "system.manager: session.revoked session={id} user={} peer=\"{}\" reason={reason}",
                e.user_id, e.peer
            );
            let _ = e.tx.try_send(Outbound::Revoke(reason.to_string()));
        }
    }

    /// Closes every session of `user_id` with `reason`, except `keep`.
    pub fn revoke_user(&self, user_id: u64, reason: &str, keep: Option<u64>) {
        let g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        for (id, e) in g.iter().filter(|(id, e)| e.user_id == user_id && Some(**id) != keep) {
            info!(
                "system.manager: session.revoked session={id} user={user_id} peer=\"{}\" reason={reason}",
                e.peer
            );
            let _ = e.tx.try_send(Outbound::Revoke(reason.to_string()));
        }
    }

    /// Closes every session with `reason`.
    pub fn revoke_all(&self, reason: &str) {
        let g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        for e in g.values() {
            let _ = e.tx.try_send(Outbound::Revoke(reason.to_string()));
        }
    }

    /// Pushes `body` to every session; returns the sessions it was queued for.
    pub fn broadcast(&self, body: &EventBody) -> usize {
        let g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        let mut queued = 0;
        for (id, e) in g.iter() {
            if e.tx.try_send(Outbound::Event(body.clone())).is_err() {
                debug!("system.manager: event.dropped session={id} event={}", body.name());
            } else {
                queued += 1;
            }
        }
        queued
    }

    /// Pushes `body` to the sessions whose user `sees`.
    pub fn broadcast_where(&self, body: &EventBody, sees: impl Fn(u64) -> bool) {
        let g = self.map.lock().unwrap_or_else(|p| p.into_inner());
        for (id, e) in g.iter().filter(|(_, e)| sees(e.user_id)) {
            if e.tx.try_send(Outbound::Event(body.clone())).is_err() {
                debug!("system.manager: event.dropped session={id} event={}", body.name());
            }
        }
    }

    /// The `session.revoked` event of `reason`.
    pub fn revoked_event(reason: &str) -> EventBody {
        EventBody::SessionRevoked(SessionRevokedEvent {
            reason: reason.to_string(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sessions_get_events_and_revocations() {
        let r = SessionRegistry::new();
        let peer: SocketAddr = "127.0.0.1:1".parse().unwrap();
        let (a_tx, mut a) = mpsc::channel(4);
        let (b_tx, mut b) = mpsc::channel(4);
        let (ia, ib) = (r.next_id(), r.next_id());
        assert_eq!((ia, ib), (1, 2));
        r.register(ia, 7, peer, a_tx);
        r.register(ib, 8, peer, b_tx);
        r.broadcast(&SessionRegistry::revoked_event("x"));
        assert!(matches!(a.recv().await, Some(Outbound::Event(_))));
        assert!(matches!(b.recv().await, Some(Outbound::Event(_))));
        r.revoke_user(7, "user_disabled", None);
        assert!(matches!(a.recv().await, Some(Outbound::Revoke(r)) if r == "user_disabled"));
        r.revoke_user(8, "password_reset", Some(ib));
        assert!(b.try_recv().is_err(), "the kept session stays");
        r.remove(ia);
        assert_eq!(r.count(), 1);
    }
}
