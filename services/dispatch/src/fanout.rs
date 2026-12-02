//! Downstream fanout: hands an already-encoded client frame to the target sessions.
//!
//! - `Target::Session`: point-to-point (query responses, order rejects).
//! - `Target::Account`: all sessions bound to that account (order states, execution reports).
//! - `Target::All`: all sessions (system notifications).
//!
//! Each frame is encoded once and shared with every session as `Bytes`; it is never
//! re-encoded per connection. Each session's downstream queue and slow-consumer handling
//! are in [`crate::session`]; the fanout side never blocks.
//!
//! Execution reports (ExecReport) have an extra `dma_priority` switch: by default a report
//! is pushed to all of the account's sessions; when enabled, "if the account has a DMA
//! session, push only to DMA".

use std::sync::Arc;

use bytes::Bytes;
use kunlun_common::account_id::FullAccount;
use kunlun_common::wire::link::Target;

use crate::metrics::Metrics;
use crate::session::{SessionHandle, SessionTable};

/// Downstream fanout dispatcher.
#[derive(Debug, Clone)]
pub struct Fanout {
    sessions: Arc<SessionTable>,
    metrics: Arc<Metrics>,
}

impl Fanout {
    /// Create the fanout dispatcher.
    pub fn new(sessions: Arc<SessionTable>, metrics: Arc<Metrics>) -> Self {
        Self { sessions, metrics }
    }

    /// Session table.
    pub fn sessions(&self) -> &Arc<SessionTable> {
        &self.sessions
    }

    /// Fan out by K4 downlink target and return the number of sessions reached.
    pub fn deliver(&self, target: &Target, frame: Bytes) -> usize {
        let targets: Vec<Arc<SessionHandle>> = match target {
            Target::Session(id) => self.sessions.get(*id).into_iter().collect(),
            Target::Account(fa) => self.sessions.by_account(fa),
            Target::All => self.sessions.all(),
        };
        let n = self.send_all(&targets, &frame);
        if n == 0 {
            self.metrics.inc(&self.metrics.downlink_no_target);
        }
        n
    }

    /// Fan out a report; with `dma_priority`, send only to DMA sessions if the account has any.
    pub fn exec_report(&self, fa: &FullAccount, frame: Bytes, dma_priority: bool) -> usize {
        let mut targets = self.sessions.by_account(fa);
        if dma_priority && targets.iter().any(|s| s.is_dma()) {
            targets.retain(|s| s.is_dma());
        }
        self.send_all(&targets, &frame)
    }

    fn send_all(&self, targets: &[Arc<SessionHandle>], frame: &Bytes) -> usize {
        let mut n = 0;
        for s in targets {
            if s.deliver(frame.clone()) {
                n += 1;
            }
        }
        self.metrics.add(&self.metrics.downlink_frames, n as u64);
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::{SessionGuard, SessionMeta, SessionOutbound, SessionTableConfig};
    use kunlun_common::wire::link::SessionOrigin;
    use std::time::Duration;

    fn fa(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    struct Opened {
        _guard: SessionGuard,
        handle: Arc<SessionHandle>,
        out: SessionOutbound,
    }

    fn open(t: &Arc<SessionTable>, account: &str, origin: SessionOrigin) -> Opened {
        let (guard, handle, out) = t.open(SessionMeta {
            origin,
            full_account: fa(account),
            peer: "127.0.0.1:1".parse().unwrap(),
            user_id: String::new(),
            opened_ms: 0,
            rate_limit_per_sec: None,
        });
        Opened {
            _guard: guard,
            handle,
            out,
        }
    }

    fn setup() -> (Arc<SessionTable>, Fanout) {
        let t = SessionTable::new(SessionTableConfig {
            id_base: 0,
            queue_capacity: 16,
            slow_consumer_grace: Duration::from_millis(100),
        });
        let f = Fanout::new(t.clone(), Arc::new(Metrics::default()));
        (t, f)
    }

    async fn got(o: &mut Opened) -> Option<Bytes> {
        tokio::time::timeout(Duration::from_millis(200), o.out.recv())
            .await
            .ok()
            .flatten()
    }

    #[tokio::test]
    async fn exec_report_goes_to_all_sessions_by_default() {
        let (t, f) = setup();
        let mut dma = open(&t, "A0010000001", SessionOrigin::Dma);
        let mut web = open(&t, "A0010000001", SessionOrigin::Relay);
        let mut other = open(&t, "B0010000002", SessionOrigin::Relay);

        let n = f.exec_report(&fa("A0010000001"), Bytes::from_static(b"er"), false);
        assert_eq!(n, 2);
        assert_eq!(got(&mut dma).await.unwrap(), Bytes::from_static(b"er"));
        assert_eq!(got(&mut web).await.unwrap(), Bytes::from_static(b"er"));
        assert!(got(&mut other).await.is_none());
    }

    #[tokio::test]
    async fn exec_report_dma_priority_only_dma_when_present() {
        let (t, f) = setup();
        let mut dma = open(&t, "A0010000001", SessionOrigin::Dma);
        let mut web = open(&t, "A0010000001", SessionOrigin::Relay);
        let mut web_only = open(&t, "B0010000002", SessionOrigin::Relay);

        assert_eq!(f.exec_report(&fa("A0010000001"), Bytes::from_static(b"x"), true), 1);
        assert!(got(&mut dma).await.is_some());
        assert!(got(&mut web).await.is_none());

        // Accounts without DMA sessions still receive reports through Internet sessions.
        assert_eq!(f.exec_report(&fa("B0010000002"), Bytes::from_static(b"y"), true), 1);
        assert!(got(&mut web_only).await.is_some());
        drop(dma);
    }

    #[tokio::test]
    async fn targets_session_account_all() {
        let (t, f) = setup();
        let mut a1 = open(&t, "A0010000001", SessionOrigin::Relay);
        let mut a2 = open(&t, "A0010000001", SessionOrigin::Dma);
        let mut b1 = open(&t, "B0010000002", SessionOrigin::Relay);

        assert_eq!(f.deliver(&Target::Session(a2.handle.id()), Bytes::from_static(b"s")), 1);
        assert!(got(&mut a2).await.is_some());
        assert!(got(&mut a1).await.is_none());

        assert_eq!(
            f.deliver(&Target::Account(fa("A0010000001")), Bytes::from_static(b"a")),
            2
        );
        assert!(got(&mut a1).await.is_some());
        assert!(got(&mut a2).await.is_some());
        assert!(got(&mut b1).await.is_none());

        assert_eq!(f.deliver(&Target::All, Bytes::from_static(b"all")), 3);
        assert!(got(&mut a1).await.is_some());
        assert!(got(&mut a2).await.is_some());
        assert!(got(&mut b1).await.is_some());

        assert_eq!(f.deliver(&Target::Session(999), Bytes::from_static(b"none")), 0);
    }
}
