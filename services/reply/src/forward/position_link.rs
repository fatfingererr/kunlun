//! K14 outbound copy from reply to position.
//!
//! [`PositionLink::offer`] sends the same `[0x06][Ver=11]` frame that went to dispatch over a
//! `RedundantChannel<TcpTransport>` labeled `reply_position`, with `send_bounded_with_ack`. The
//! copy is outside the K6a commit condition: the worker never waits for position's
//! acknowledgment, and one send waits at most `[position_link] send_deadline_ms` for the write
//! lock and outbox room. A refused send (no live connection) returns at once.
//!
//! # Circuit breaker
//!
//! | State | Behavior | Transition |
//! |---|---|---|
//! | Closed | every report is sent | `breaker_failures` consecutive failed or timed-out sends open it |
//! | Open | reports are skipped without touching the channel | after `breaker_cooldown_ms` the next report is a probe |
//! | Probe | one report is sent | success closes it; failure opens it again for another cooldown |
//!
//! A skipped or failed copy is not retried here: position recovers it from reply's fix-log. Log
//! lines are written on breaker transitions only, so an absent position does not flood the log.
//!
//! The acknowledgment tickets go to a background observer, in send order, which counts
//! acknowledged and dropped copies.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use kunlun_common::redundant_channel::{run_reconnect_loop, AckOutcome, AckTicket, RedundantChannel};
use kunlun_common::redundant_channel_config::ResolvedRedundantChannelConfig;
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

use crate::config::PositionLinkConfig;
use crate::metrics::ReplyMetrics;

/// What the breaker allows for the next report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Send it.
    Closed,
    /// The cooldown is over: send it as a probe.
    Probe,
    /// Skip it.
    Open,
}

/// Consecutive-failure circuit breaker. Time is passed in by the caller.
#[derive(Debug, Clone)]
pub struct Breaker {
    threshold: u32,
    cooldown: Duration,
    consecutive: u32,
    open_until: Option<Instant>,
}

impl Breaker {
    /// Breaker opening after `threshold` consecutive failures (at least 1) for `cooldown`.
    pub fn new(threshold: u32, cooldown: Duration) -> Self {
        Self {
            threshold: threshold.max(1),
            cooldown,
            consecutive: 0,
            open_until: None,
        }
    }

    /// What to do with a report at `now`.
    pub fn gate(&self, now: Instant) -> Gate {
        match self.open_until {
            None => Gate::Closed,
            Some(until) if now < until => Gate::Open,
            Some(_) => Gate::Probe,
        }
    }

    /// Record a successful send; returns `true` when this closed an open breaker.
    pub fn on_success(&mut self) -> bool {
        self.consecutive = 0;
        self.open_until.take().is_some()
    }

    /// Record a failed send at `now`; returns `true` when this opened the breaker (from closed,
    /// or again after a failed probe).
    pub fn on_failure(&mut self, now: Instant) -> bool {
        self.consecutive = self.consecutive.saturating_add(1);
        if self.open_until.is_some() || self.consecutive >= self.threshold {
            self.open_until = Some(now + self.cooldown);
            return true;
        }
        false
    }

    /// Consecutive failures so far.
    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive
    }
}

/// Result of one [`PositionLink::offer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Offer {
    /// Accepted by the channel.
    Sent,
    /// Refused by the channel.
    Failed,
    /// Not accepted within the deadline.
    TimedOut,
    /// Skipped because the breaker is open.
    Skipped,
}

/// K14 client.
pub struct PositionLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    deadline: Duration,
    breaker: Mutex<Breaker>,
    tickets: mpsc::UnboundedSender<AckTicket>,
    metrics: Arc<ReplyMetrics>,
    addr: String,
}

impl PositionLink {
    /// Build the channel, start connecting in the background without waiting, and start the
    /// acknowledgment observer.
    pub fn spawn(
        cfg: &PositionLinkConfig,
        resolved: &ResolvedRedundantChannelConfig,
        role: &str,
        metrics: Arc<ReplyMetrics>,
    ) -> Arc<Self> {
        let runtime = resolved.to_runtime(role, SHARD_ID_NONE);
        let slot_count = runtime.slot_count.max(1);
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(cfg.addr.clone())),
            runtime,
            None,
            None,
        );
        for slot in 0..slot_count {
            tokio::spawn(run_reconnect_loop(channel.clone(), slot));
        }
        let (tickets, rx) = mpsc::unbounded_channel();
        tokio::spawn(observe_acks(rx, metrics.clone()));
        info!(
            "reply.position: k14.start addr=\"{}\" slots={slot_count} deadline.ms={} breaker.failures={} breaker.cooldown.ms={} cid={}",
            cfg.addr,
            cfg.send_deadline().as_millis(),
            cfg.breaker_failures,
            cfg.breaker_cooldown_ms,
            channel.channel_id.short_hex()
        );
        Arc::new(Self {
            channel,
            deadline: cfg.send_deadline(),
            breaker: Mutex::new(Breaker::new(cfg.breaker_failures, cfg.breaker_cooldown())),
            tickets,
            metrics,
            addr: cfg.addr.clone(),
        })
    }

    fn breaker(&self) -> std::sync::MutexGuard<'_, Breaker> {
        self.breaker.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Offer one frame to position; returns within the send deadline whatever position does.
    pub async fn offer(&self, frame: Bytes) -> Offer {
        let gate = self.breaker().gate(Instant::now());
        if gate == Gate::Open {
            ReplyMetrics::inc(&self.metrics.position_skipped);
            return Offer::Skipped;
        }
        // The outer timeout also bounds the hand-off to the connection writer, which the
        // channel's own deadline does not cover.
        let sent = tokio::time::timeout(self.deadline, self.channel.send_bounded_with_ack(frame, self.deadline)).await;
        let (outcome, err) = match sent {
            Ok(Ok(ticket)) => {
                ReplyMetrics::inc(&self.metrics.position_sent);
                let _ = self.tickets.send(ticket);
                (Offer::Sent, None)
            }
            Ok(Err(e)) => {
                ReplyMetrics::inc(&self.metrics.position_failed);
                (Offer::Failed, Some(e.to_string()))
            }
            Err(_) => {
                ReplyMetrics::inc(&self.metrics.position_timeout);
                (
                    Offer::TimedOut,
                    Some(format!("not accepted within {} ms", self.deadline.as_millis())),
                )
            }
        };
        let mut breaker = self.breaker();
        match err {
            None => {
                if breaker.on_success() {
                    ReplyMetrics::inc(&self.metrics.position_breaker_close);
                    info!("reply.position: breaker.close addr=\"{}\"", self.addr);
                }
            }
            Some(err) => {
                let failures = breaker.consecutive_failures() + 1;
                if breaker.on_failure(Instant::now()) {
                    ReplyMetrics::inc(&self.metrics.position_breaker_open);
                    warn!(
                        "reply.position: breaker.open addr=\"{}\" failures={failures} probe={} err=\"{err}\"",
                        self.addr,
                        gate == Gate::Probe
                    );
                } else {
                    debug!(
                        "reply.position: send.failed addr=\"{}\" failures={failures} err=\"{err}\"",
                        self.addr
                    );
                }
            }
        }
        outcome
    }

    /// Whether any connection is online.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }

    /// Highest channel sequence acknowledged by position.
    pub fn last_acked(&self) -> u64 {
        self.channel.last_acked()
    }
}

/// Count the outcome of every sent copy, in send order.
async fn observe_acks(mut rx: mpsc::UnboundedReceiver<AckTicket>, metrics: Arc<ReplyMetrics>) {
    while let Some(ticket) = rx.recv().await {
        let seq = ticket.seq();
        match ticket.await {
            AckOutcome::Acked => ReplyMetrics::inc(&metrics.position_acked),
            AckOutcome::Rejected => {
                ReplyMetrics::inc(&metrics.position_dropped);
                debug!("reply.position: k14.rejected seq={seq}");
            }
            AckOutcome::Dropped(reason) => {
                ReplyMetrics::inc(&metrics.position_dropped);
                debug!("reply.position: k14.dropped seq={seq} reason={reason}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn breaker_opens_after_consecutive_failures_and_probes_after_cooldown() {
        let t0 = Instant::now();
        let ms = Duration::from_millis;
        let mut b = Breaker::new(3, ms(100));
        assert_eq!(b.gate(t0), Gate::Closed);
        assert!(!b.on_failure(t0));
        assert!(!b.on_failure(t0));
        // A success in between resets the count.
        assert!(!b.on_success());
        assert!(!b.on_failure(t0));
        assert!(!b.on_failure(t0));
        assert!(b.on_failure(t0), "third consecutive failure opens");
        assert_eq!(b.gate(t0 + ms(99)), Gate::Open);
        assert_eq!(b.gate(t0 + ms(100)), Gate::Probe);
        // A failed probe opens it again for a full cooldown.
        assert!(b.on_failure(t0 + ms(100)));
        assert_eq!(b.gate(t0 + ms(150)), Gate::Open);
        assert_eq!(b.gate(t0 + ms(200)), Gate::Probe);
        // A successful probe closes it.
        assert!(b.on_success());
        assert_eq!(b.gate(t0 + ms(200)), Gate::Closed);
        assert_eq!(b.consecutive_failures(), 0);
        assert!(!b.on_success(), "closing a closed breaker is not a transition");
    }

    #[test]
    fn threshold_is_at_least_one() {
        let t0 = Instant::now();
        let mut b = Breaker::new(0, Duration::from_millis(10));
        assert!(b.on_failure(t0));
        assert_eq!(b.gate(t0), Gate::Open);
    }

    #[tokio::test]
    async fn absent_position_fails_fast_then_skips() {
        // Nothing listens on the reserved port: every send is refused at once, the third opens
        // the breaker, and later reports are skipped without touching the channel.
        let reserved = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = reserved.local_addr().unwrap().to_string();
        drop(reserved);
        let cfg = PositionLinkConfig {
            enabled: true,
            addr,
            send_deadline_ms: 50,
            breaker_failures: 3,
            breaker_cooldown_ms: 60_000,
        };
        let resolved = kunlun_common::redundant_channel_config::RedundantChannelTomlRoot::default()
            .resolve(crate::config::LABEL_POSITION);
        let metrics = Arc::new(ReplyMetrics::default());
        let link = PositionLink::spawn(&cfg, &resolved, crate::ROLE, metrics.clone());
        let began = Instant::now();
        let mut outcomes = Vec::new();
        for _ in 0..10 {
            outcomes.push(link.offer(Bytes::from_static(b"\x06frame")).await);
        }
        assert!(
            began.elapsed() < Duration::from_millis(500),
            "took {:?}",
            began.elapsed()
        );
        assert!(
            outcomes[..3]
                .iter()
                .all(|o| matches!(o, Offer::Failed | Offer::TimedOut)),
            "{outcomes:?}"
        );
        assert!(outcomes[3..].iter().all(|o| *o == Offer::Skipped), "{outcomes:?}");
        assert_eq!(ReplyMetrics::get(&metrics.position_breaker_open), 1);
        assert_eq!(ReplyMetrics::get(&metrics.position_skipped), 7);
        assert_eq!(ReplyMetrics::get(&metrics.position_sent), 0);
        assert!(!link.is_up().await);
    }
}
