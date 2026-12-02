//! Per-kind event counters behind `expect` and `status`.
//!
//! The event printer advances a counter after printing each counted event. `expect` waits
//! until a counter has advanced by N since the previous `expect` of the same kind, and fails
//! when the timeout passes or the client has stopped.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tokio::sync::Notify;

use crate::commands::EventKind;

/// Event counts, the position consumed by `expect`, and the stopped flag.
#[derive(Debug, Default)]
pub struct Counters {
    counts: [AtomicU64; EventKind::ALL.len()],
    consumed: [AtomicU64; EventKind::ALL.len()],
    closed: AtomicBool,
    notify: Notify,
}

impl Counters {
    /// Events of `kind` received so far.
    pub fn get(&self, kind: EventKind) -> u64 {
        self.counts[kind.index()].load(Ordering::Acquire)
    }

    /// Counts one event of `kind`.
    pub fn bump(&self, kind: EventKind) {
        self.counts[kind.index()].fetch_add(1, Ordering::AcqRel);
        self.notify.notify_waiters();
    }

    /// Marks the client as stopped; pending and later waits fail once their target is not met.
    pub fn mark_closed(&self) {
        self.closed.store(true, Ordering::Release);
        self.notify.notify_waiters();
    }

    /// Whether the client has stopped.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Acquire)
    }

    /// Waits until `kind` has reached `target` events; `false` on timeout or when the client
    /// stopped first.
    pub async fn wait_until(&self, kind: EventKind, target: u64, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.get(kind) >= target {
                return true;
            }
            if self.is_closed() {
                return false;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.get(kind) >= target;
            }
        }
    }

    /// Waits for `count` more events of `kind` than the previous successful `expect` of that
    /// kind consumed.
    pub async fn expect(&self, kind: EventKind, count: u64, timeout: Duration) -> bool {
        let consumed = &self.consumed[kind.index()];
        let target = consumed.load(Ordering::Acquire) + count;
        let ok = self.wait_until(kind, target, timeout).await;
        if ok {
            consumed.store(target, Ordering::Release);
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[tokio::test]
    async fn counters_wait_and_close() {
        let c = Arc::new(Counters::default());
        let c2 = c.clone();
        let h = tokio::spawn(async move { c2.wait_until(EventKind::Exec, 2, Duration::from_secs(2)).await });
        c.bump(EventKind::Exec);
        c.bump(EventKind::Status);
        c.bump(EventKind::Exec);
        assert!(h.await.unwrap());
        assert!(!c.wait_until(EventKind::Reject, 1, Duration::from_millis(50)).await);
        c.mark_closed();
        assert!(!c.wait_until(EventKind::Reject, 1, Duration::from_secs(5)).await);
    }

    #[tokio::test]
    async fn expect_counts_from_the_previous_expect() {
        let c = Counters::default();
        c.bump(EventKind::Exec);
        c.bump(EventKind::Exec);
        assert!(c.expect(EventKind::Exec, 1, Duration::from_millis(10)).await);
        assert!(c.expect(EventKind::Exec, 1, Duration::from_millis(10)).await);
        assert!(!c.expect(EventKind::Exec, 1, Duration::from_millis(10)).await);
        c.bump(EventKind::Exec);
        assert!(c.expect(EventKind::Exec, 1, Duration::from_millis(10)).await);
    }
}
