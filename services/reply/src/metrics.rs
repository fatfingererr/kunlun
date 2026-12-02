//! Runtime counters.
//!
//! All counters are monotonically increasing `AtomicU64` values, with only `fetch_add` in the
//! processing path. Dead-letter counts by reason use a small lock because that path is rare.
//! [`ReplyMetrics::summary`] periodically formats a one-line log.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Reply service counters.
#[derive(Debug, Default)]
pub struct ReplyMetrics {
    /// K6a messages processed, excluding disallowed peers.
    pub received: AtomicU64,
    /// Messages skipped because source IP was not allowed.
    pub rejected_peer: AtomicU64,
    /// Reports submitted to the K6b channel.
    pub forwarded: AtomicU64,
    /// K6a messages committed.
    pub committed: AtomicU64,
    /// Failed K6a commits, usually after order disconnected; order resends on reconnect.
    pub commit_failed: AtomicU64,
    /// Dead-letter records written.
    pub dead_letter: AtomicU64,
    /// Failed dead-letter writes.
    pub dead_letter_write_failed: AtomicU64,
    /// K6b send retries after failure.
    pub send_retry: AtomicU64,
    /// Frames dropped by the K6b channel, including sequence rebasing.
    pub dispatch_dropped: AtomicU64,
    /// Fix-log lines written.
    pub fix_log_written: AtomicU64,
    /// Fix-log lines written to stderr after a file-write failure.
    pub fix_log_lost: AtomicU64,
    /// Times processing waited for a full fix-log queue.
    pub fix_log_backpressure: AtomicU64,
    /// Reply-sequence ranges acquired.
    pub seq_ranges: AtomicU64,
    /// Report copies accepted by the K14 channel to position.
    pub position_sent: AtomicU64,
    /// Report copies the K14 channel refused (no live connection, desynchronized channel).
    pub position_failed: AtomicU64,
    /// Report copies abandoned at the send deadline.
    pub position_timeout: AtomicU64,
    /// Report copies skipped while the breaker was open.
    pub position_skipped: AtomicU64,
    /// Times the position breaker opened.
    pub position_breaker_open: AtomicU64,
    /// Times the position breaker closed after a successful probe.
    pub position_breaker_close: AtomicU64,
    /// Report copies acknowledged by position.
    pub position_acked: AtomicU64,
    /// Report copies the K14 channel dropped or position rejected after sending.
    pub position_dropped: AtomicU64,
    dead_letter_by_reason: Mutex<BTreeMap<String, u64>>,
}

impl ReplyMetrics {
    /// Increment a counter.
    #[inline]
    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Read a counter.
    #[inline]
    pub fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }

    /// Record a dead-letter entry, including its reason bucket.
    pub fn record_dead_letter(&self, reason: &str) {
        Self::inc(&self.dead_letter);
        if let Ok(mut g) = self.dead_letter_by_reason.lock() {
            *g.entry(reason.to_string()).or_insert(0) += 1;
        }
    }

    /// Dead-letter counts by reason.
    pub fn dead_letter_by_reason(&self) -> BTreeMap<String, u64> {
        self.dead_letter_by_reason.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// One-line `key=value` summary for periodic logs.
    pub fn summary(&self) -> String {
        let reasons = self
            .dead_letter_by_reason()
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "recv={} rej.peer={} fwd={} commit={} commit.fail={} dl={} dl.reasons=[{}] dl.write.fail={} send.retry={} dispatch.dropped={} fixlog.ok={} fixlog.lost={} fixlog.bp={} seq.ranges={}",
            Self::get(&self.received),
            Self::get(&self.rejected_peer),
            Self::get(&self.forwarded),
            Self::get(&self.committed),
            Self::get(&self.commit_failed),
            Self::get(&self.dead_letter),
            reasons,
            Self::get(&self.dead_letter_write_failed),
            Self::get(&self.send_retry),
            Self::get(&self.dispatch_dropped),
            Self::get(&self.fix_log_written),
            Self::get(&self.fix_log_lost),
            Self::get(&self.fix_log_backpressure),
            Self::get(&self.seq_ranges)
        )
    }

    /// One-line `key=value` summary of the K14 copies to position.
    pub fn position_summary(&self) -> String {
        format!(
            "pos.sent={} pos.fail={} pos.tmo={} pos.skip={} pos.brk.open={} pos.brk.close={} pos.acked={} pos.dropped={}",
            Self::get(&self.position_sent),
            Self::get(&self.position_failed),
            Self::get(&self.position_timeout),
            Self::get(&self.position_skipped),
            Self::get(&self.position_breaker_open),
            Self::get(&self.position_breaker_close),
            Self::get(&self.position_acked),
            Self::get(&self.position_dropped)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dead_letter_reasons_are_bucketed() {
        let m = ReplyMetrics::default();
        m.record_dead_letter("parse_error");
        m.record_dead_letter("parse_error");
        m.record_dead_letter("missing_57_or_1");
        assert_eq!(ReplyMetrics::get(&m.dead_letter), 3);
        let by = m.dead_letter_by_reason();
        assert_eq!(by.get("parse_error"), Some(&2));
        assert!(m.summary().contains("dl=3"));
        assert!(m.summary().contains("parse_error:2"));
        assert!(
            !m.summary().contains("pos."),
            "the general summary leaves out the position copies"
        );
    }

    #[test]
    fn position_summary_lists_every_counter() {
        let m = ReplyMetrics::default();
        ReplyMetrics::inc(&m.position_sent);
        ReplyMetrics::inc(&m.position_breaker_open);
        assert_eq!(
            m.position_summary(),
            "pos.sent=1 pos.fail=0 pos.tmo=0 pos.skip=0 pos.brk.open=1 pos.brk.close=0 pos.acked=0 pos.dropped=0"
        );
    }
}
