//! Counters and `/metrics` output in Prometheus text format.
//!
//! All counters use `AtomicU64`, with only `fetch_add(Relaxed)` on the hot path. Callers sample
//! gauges such as session count and account-link state at output time.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

/// Cumulative dispatch counters.
#[derive(Debug, Default)]
pub struct Metrics {
    /// Connections accepted by the relay listener.
    pub relay_accepted: AtomicU64,
    /// Connections accepted by the DMA listener.
    pub dma_accepted: AtomicU64,
    /// Connections rejected at accept by allowlist, blocklist, or limits.
    pub accept_rejected: AtomicU64,
    /// Invalid relay headers.
    pub relay_header_errors: AtomicU64,
    /// Handshake timeouts, including TLS.
    pub handshake_timeouts: AtomicU64,
    /// Successful logins.
    pub login_ok: AtomicU64,
    /// Failed logins.
    pub login_failed: AtomicU64,
    /// Password logins that waited for the account backoff before their check.
    pub login_delayed: AtomicU64,
    /// Uplink frames after login.
    pub upstream_frames: AtomicU64,
    /// Order uplink messages forwarded to account.
    pub upstream_forwarded: AtomicU64,
    /// Uplink messages rejected by dispatch.
    pub upstream_rejected: AtomicU64,
    /// Account and session mismatches.
    pub account_mismatch: AtomicU64,
    /// Order rate-limit violations (new orders, cancels, replaces and target changes).
    pub rate_limited: AtomicU64,
    /// Orders rejected because account is unavailable.
    pub link_unavailable_rejects: AtomicU64,
    /// Protocol errors.
    pub protocol_errors: AtomicU64,
    /// Downlink frames delivered to sessions, counted once per session.
    pub downlink_frames: AtomicU64,
    /// Downlink messages from account.
    pub link_down_messages: AtomicU64,
    /// Account downlink parse failures.
    pub link_down_decode_errors: AtomicU64,
    /// Downlink messages with no target session.
    pub downlink_no_target: AtomicU64,
    /// Hello messages sent on the account link.
    pub link_hello_sent: AtomicU64,
    /// HelloAck messages received.
    pub link_hello_acked: AtomicU64,
    /// SessionOpened messages sent to account.
    pub session_opened_sent: AtomicU64,
    /// SessionClosed messages sent to account.
    pub session_closed_sent: AtomicU64,
    /// K6b reports received.
    pub reply_received: AtomicU64,
    /// K6b report parse failures, still committed.
    pub reply_parse_errors: AtomicU64,
    /// Report copies pushed to clients.
    pub reply_pushed: AtomicU64,
    /// Reports with no connected session.
    pub reply_no_session: AtomicU64,
    /// Reports forwarded to account with ReplyForward.
    pub reply_forwarded: AtomicU64,
    /// Report-forwarding retries after failure.
    pub reply_forward_retries: AtomicU64,
    /// K6b reports committed after account acknowledgment.
    pub reply_committed: AtomicU64,
    /// Client position queries (kinds 5–9) received.
    pub position_queries: AtomicU64,
    /// Client position queries answered by kunlun-position.
    pub position_query_answered: AtomicU64,
    /// Client position queries dispatch answered itself with an error status (link disabled or
    /// down, no answer in time, invalid answer, too many in flight).
    pub position_query_failed: AtomicU64,
    /// Client target changes past the account and rate checks, sent on to kunlun-position.
    pub target_requests: AtomicU64,
    /// Client target changes answered by kunlun-position, whatever the status of its answer.
    pub target_answered: AtomicU64,
    /// Client target changes dispatch answered itself with an error status (link disabled or
    /// down, no answer in time, refused, invalid answer, too many in flight).
    pub target_failed: AtomicU64,
    /// Announcements of a set queued for sessions (new items and new revisions), per session.
    pub announce_set_frames: AtomicU64,
    /// Ends of announcements queued for sessions, per session.
    pub announce_ended_frames: AtomicU64,
    /// Instant announcements queued for sessions, per session.
    pub announce_flash_frames: AtomicU64,
    /// Announcements sent to sessions at their login.
    pub announce_replay_frames: AtomicU64,
}

impl Metrics {
    /// Increment by one.
    pub fn inc(&self, c: &AtomicU64) {
        c.fetch_add(1, Ordering::Relaxed);
    }

    /// Increment by `n`.
    pub fn add(&self, c: &AtomicU64, n: u64) {
        if n > 0 {
            c.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// Read a counter.
    pub fn get(c: &AtomicU64) -> u64 {
        c.load(Ordering::Relaxed)
    }

    fn counters(&self) -> [(&'static str, &AtomicU64); 36] {
        [
            ("relay_accepted_total", &self.relay_accepted),
            ("dma_accepted_total", &self.dma_accepted),
            ("accept_rejected_total", &self.accept_rejected),
            ("relay_header_errors_total", &self.relay_header_errors),
            ("handshake_timeouts_total", &self.handshake_timeouts),
            ("login_ok_total", &self.login_ok),
            ("login_failed_total", &self.login_failed),
            ("login_delayed_total", &self.login_delayed),
            ("upstream_frames_total", &self.upstream_frames),
            ("upstream_forwarded_total", &self.upstream_forwarded),
            ("upstream_rejected_total", &self.upstream_rejected),
            ("account_mismatch_total", &self.account_mismatch),
            ("rate_limited_total", &self.rate_limited),
            ("link_unavailable_rejects_total", &self.link_unavailable_rejects),
            ("protocol_errors_total", &self.protocol_errors),
            ("downlink_frames_total", &self.downlink_frames),
            ("link_down_messages_total", &self.link_down_messages),
            ("link_down_decode_errors_total", &self.link_down_decode_errors),
            ("downlink_no_target_total", &self.downlink_no_target),
            ("link_hello_sent_total", &self.link_hello_sent),
            ("link_hello_acked_total", &self.link_hello_acked),
            ("session_opened_sent_total", &self.session_opened_sent),
            ("session_closed_sent_total", &self.session_closed_sent),
            ("reply_received_total", &self.reply_received),
            ("reply_parse_errors_total", &self.reply_parse_errors),
            ("reply_pushed_total", &self.reply_pushed),
            ("reply_no_session_total", &self.reply_no_session),
            ("reply_forwarded_total", &self.reply_forwarded),
            ("reply_forward_retries_total", &self.reply_forward_retries),
            ("reply_committed_total", &self.reply_committed),
            ("position_queries_total", &self.position_queries),
            ("position_query_answered_total", &self.position_query_answered),
            ("position_query_failed_total", &self.position_query_failed),
            ("target_requests_total", &self.target_requests),
            ("target_answered_total", &self.target_answered),
            ("target_failed_total", &self.target_failed),
        ]
    }

    /// Output Prometheus text format with `gauges` sampled by the caller; the announcement frames
    /// are one family `kunlun_dispatch_announce_frames_total{kind=set|ended|flash|replay}`.
    pub fn render(&self, gauges: &[(&str, u64)]) -> String {
        let mut out = String::with_capacity(4096);
        for (name, c) in self.counters() {
            let _ = writeln!(out, "# TYPE kunlun_dispatch_{name} counter");
            let _ = writeln!(out, "kunlun_dispatch_{name} {}", Self::get(c));
        }
        let _ = writeln!(out, "# TYPE kunlun_dispatch_announce_frames_total counter");
        for (kind, c) in [
            ("set", &self.announce_set_frames),
            ("ended", &self.announce_ended_frames),
            ("flash", &self.announce_flash_frames),
            ("replay", &self.announce_replay_frames),
        ] {
            let _ = writeln!(
                out,
                "kunlun_dispatch_announce_frames_total{{kind=\"{kind}\"}} {}",
                Self::get(c)
            );
        }
        for (name, v) in gauges {
            let _ = writeln!(out, "# TYPE kunlun_dispatch_{name} gauge");
            let _ = writeln!(out, "kunlun_dispatch_{name} {v}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_counters_and_gauges() {
        let m = Metrics::default();
        m.inc(&m.login_ok);
        m.add(&m.downlink_frames, 3);
        let text = m.render(&[("sessions", 2)]);
        assert!(text.contains("kunlun_dispatch_login_ok_total 1"));
        assert!(text.contains("kunlun_dispatch_downlink_frames_total 3"));
        assert!(text.contains("# TYPE kunlun_dispatch_sessions gauge"));
        assert!(text.contains("kunlun_dispatch_sessions 2"));
        m.inc(&m.announce_replay_frames);
        assert!(m
            .render(&[])
            .contains("kunlun_dispatch_announce_frames_total{kind=\"replay\"} 1"));
    }
}
