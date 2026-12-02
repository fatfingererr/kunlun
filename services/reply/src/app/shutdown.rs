//! Graceful shutdown.
//!
//! Order:
//!
//! 1. **Stop intake:** close the K6a listener and tell the worker to stop taking new messages.
//!    Do not commit a message still processing but not yet forwarded; order resends on reconnect.
//! 2. **Wait for downstream acknowledgments:** within `[shutdown] grace_ms`, wait for dispatch
//!    to acknowledge forwarded reports and commit K6a. Keep the inbound receiver so existing
//!    connections can remain online long enough to receive commits.
//! 3. **Flush fix-log:** close its write queue and wait at least `drain_ms` for write and fsync.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::config::ShutdownConfig;
use kunlun_common::redundant_tcp_server::InboundPayload;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::fix_log::FixLogHandle;
use crate::forward::{AckTracker, DispatchLink};
use crate::metrics::ReplyMetrics;

/// Components needed for shutdown.
pub struct ShutdownParts {
    /// K6a listener
    pub listener: JoinHandle<anyhow::Result<()>>,
    /// Worker stop signal.
    pub stop_tx: watch::Sender<bool>,
    /// Worker, which returns the inbound receiver on exit.
    pub worker: JoinHandle<mpsc::Receiver<InboundPayload>>,
    /// K6a commit tracker.
    pub tracker: Arc<AckTracker>,
    /// K6b outbound link.
    pub link: Arc<DispatchLink>,
    /// Fix-log writer held by the main flow and dropped before shutdown.
    pub fix_log: FixLogHandle,
    /// fix-log writer
    pub fix_log_writer: Option<JoinHandle<()>>,
    /// Other background tasks, aborted directly.
    pub background: Vec<JoinHandle<()>>,
    /// Counters.
    pub metrics: Arc<ReplyMetrics>,
}

/// Shutdown summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Whether all forwarded reports were committed before the deadline.
    pub drained: bool,
    /// Reports still awaiting dispatch acknowledgment at the deadline.
    pub pending: usize,
    /// Whether fix-log finished writing and fsyncing.
    pub fix_log_flushed: bool,
}

/// Perform shutdown.
pub async fn graceful(parts: ShutdownParts, cfg: &ShutdownConfig) -> ShutdownReport {
    let began = tokio::time::Instant::now();
    let deadline = began + cfg.grace();
    info!(
        "reply.shutdown: begin grace.ms={} drain.ms={}",
        cfg.grace_ms, cfg.drain_ms
    );

    // 1. Stop intake.
    parts.listener.abort();
    let _ = parts.stop_tx.send(true);
    let rx_keep = match tokio::time::timeout_at(deadline, parts.worker).await {
        Ok(Ok(rx)) => Some(rx),
        Ok(Err(e)) => {
            warn!("reply.shutdown: worker.join.failed err=\"{e}\"");
            None
        }
        Err(_) => {
            warn!("reply.shutdown: worker.stop.timeout");
            None
        }
    };

    // 2. Wait for downstream acknowledgment.
    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
    let drained = parts.tracker.wait_drained(remaining).await;
    let pending = parts.tracker.pending();
    if drained {
        info!(
            "reply.shutdown: downstream.drained k6b.acked={}",
            parts.link.last_acked()
        );
    } else {
        warn!(
            "reply.shutdown: downstream.timeout pending={pending} k6b.acked={} k6b.assigned={} hint=\"order will resend uncommitted reports after reconnecting\"",
            parts.link.last_acked(),
            parts.link.last_assigned()
        );
    }
    drop(rx_keep);

    // 3. flush fix-log
    drop(parts.fix_log);
    let flush_budget = deadline
        .saturating_duration_since(tokio::time::Instant::now())
        .max(cfg.drain().max(Duration::from_millis(500)));
    let fix_log_flushed = match parts.fix_log_writer {
        None => true,
        Some(h) => match tokio::time::timeout(flush_budget, h).await {
            Ok(Ok(())) => true,
            Ok(Err(e)) => {
                warn!("reply.shutdown: fixlog.join.failed err=\"{e}\"");
                false
            }
            Err(_) => {
                warn!("reply.shutdown: fixlog.flush.timeout ms={}", flush_budget.as_millis());
                false
            }
        },
    };

    for h in parts.background {
        h.abort();
    }
    info!(
        "reply.shutdown: done e.ms={} drained={drained} pending={pending} fixlog.flushed={fix_log_flushed} {}",
        began.elapsed().as_millis(),
        parts.metrics.summary()
    );
    ShutdownReport {
        drained,
        pending,
        fix_log_flushed,
    }
}
