//! Service assembly and lifecycle.
//!
//! [`run`] builds fix-log, dead-letter, the persistent K10 system link and reply_seq generator,
//! K6b outbound path and acknowledgment tracking, the K14 copy to position when
//! `[position_link] enabled = true`, K6a listener and worker, and counter logging. It then waits
//! for shutdown and calls [`shutdown::graceful`].
//!
//! Unavailable downstream services (system or dispatch) do not block startup. Connections retry
//! in the background; the worker waits for an ID range or dispatch availability, while order's
//! pending queue holds inbound reports.

pub mod bootstrap;
pub mod error;
pub mod shutdown;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::redundant_tcp_server::InboundPayload;
use kunlun_common::system_redundant_client::SystemClient;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tracing::{error, info, warn};

pub use error::ReplyError;
pub use shutdown::ShutdownReport;

use crate::config::{ReplyConfig, LABEL_DISPATCH, LABEL_INTAKE, LABEL_POSITION, LABEL_SYSTEM};
use crate::dead_letter::DeadLetterWriter;
use crate::fix_log;
use crate::forward::{AckTracker, DispatchLink, PositionLink};
use crate::intake::{spawn_listener, IntakeWorker};
use crate::metrics::ReplyMetrics;
use crate::resolve::InlineTagResolver;
use crate::seq::{ReplySeqGenerator, SeqParams, SystemRangeSource};
use crate::{ROLE, SERVICE_NAME};

/// Start and run until `shutdown_signal` completes; return a shutdown summary.
///
/// Also shut down if the K6a listener exits unexpectedly, such as on bind failure, and return [`ReplyError::Listener`].
pub async fn run<F>(cfg: ReplyConfig, shutdown_signal: F) -> Result<ShutdownReport, ReplyError>
where
    F: Future<Output = ()>,
{
    let metrics = Arc::new(ReplyMetrics::default());
    let rc = &cfg.redundant_channel;

    // Persist raw FIX and dead-letter records.
    let (fix_log, fix_log_writer) = fix_log::start(&cfg.fix_log, cfg.fix_log_dir(), metrics.clone());
    let dead_letter = Arc::new(DeadLetterWriter::new(cfg.dead_letter_dir(), cfg.dead_letter.fsync));

    // K10 reply_seq ranges.
    let system = SystemClient::spawn(cfg.reply_seq.system_addr.clone(), ROLE, rc.resolve(LABEL_SYSTEM));
    let source = Arc::new(SystemRangeSource::new(
        system,
        SERVICE_NAME,
        cfg.reply_seq.request_timeout(),
    ));
    let seqgen = ReplySeqGenerator::new(
        source,
        SeqParams {
            increment_max: cfg.reply_seq.increment_max,
            refill_threshold_pct: cfg.reply_seq.refill_threshold_pct,
            retry_backoff: cfg.reply_seq.retry_backoff(),
            log_dir: Some(cfg.seq_log_dir().to_path_buf()),
        },
        metrics.clone(),
    );
    seqgen.start();

    // K6b outbound path and acknowledgment tracking.
    let link = DispatchLink::spawn(
        &cfg.dispatch_link.addr,
        &rc.resolve(LABEL_DISPATCH),
        ROLE,
        cfg.dispatch_link.send_retry_backoff(),
        metrics.clone(),
    );
    let tracker = AckTracker::spawn(cfg.dispatch_link.max_inflight, metrics.clone());

    // K14 copy to position: bounded sends behind a breaker, outside the K6a commit condition.
    let position = cfg
        .position_link
        .enabled
        .then(|| PositionLink::spawn(&cfg.position_link, &rc.resolve(LABEL_POSITION), ROLE, metrics.clone()));

    // K6a listener and sequential worker.
    let intake_rc = rc.resolve(LABEL_INTAKE);
    let (tx, rx) = mpsc::channel::<InboundPayload>(cfg.intake.queue_capacity);
    let mut listener = spawn_listener(
        cfg.intake.bind.clone(),
        tx,
        intake_rc.ack_batch_size,
        intake_rc.ack_batch_interval_ms,
    );
    if cfg.intake.allowed_peers.is_empty() {
        warn!("reply.app: intake.peers.unrestricted hint=\"[intake] allowed_peers is empty; any source can connect\"");
    }
    let (stop_tx, stop_rx) = watch::channel(false);
    let worker = IntakeWorker {
        allowed_peers: cfg.intake.allowed_peers.clone(),
        fix_log: fix_log.clone(),
        dead_letter,
        resolver: Arc::new(InlineTagResolver),
        seqgen: seqgen.clone(),
        link: link.clone(),
        position: position.clone(),
        tracker: tracker.clone(),
        metrics: metrics.clone(),
    };
    let worker = tokio::spawn(worker.run(rx, stop_rx));

    let mut background = Vec::new();
    if cfg.reply.metrics_interval_ms > 0 {
        background.push(spawn_metrics_reporter(
            Duration::from_millis(cfg.reply.metrics_interval_ms),
            metrics.clone(),
            link.clone(),
            position.clone(),
            tracker.clone(),
            seqgen.clone(),
        ));
    }

    info!(
        "reply.app: ready intake=\"{}\" dispatch=\"{}\" position=\"{}\" system=\"{}\" step={} fixlog.dir=\"{}\"",
        cfg.intake.bind,
        cfg.dispatch_link.addr,
        if cfg.position_link.enabled {
            cfg.position_link.addr.as_str()
        } else {
            "-"
        },
        cfg.reply_seq.system_addr,
        cfg.reply_seq.increment_max,
        cfg.fix_log_dir().display()
    );

    tokio::pin!(shutdown_signal);
    let listener_failure = tokio::select! {
        _ = &mut shutdown_signal => None,
        r = &mut listener => Some(match r {
            Ok(Ok(())) => "listener exited".to_string(),
            Ok(Err(e)) => e.to_string(),
            Err(e) => e.to_string(),
        }),
    };
    if let Some(reason) = &listener_failure {
        error!(
            "reply.app: intake.listener.failed addr=\"{}\" err=\"{reason}\"",
            cfg.intake.bind
        );
    } else {
        info!("reply.app: shutdown.signal");
    }

    let report = shutdown::graceful(
        shutdown::ShutdownParts {
            listener,
            stop_tx,
            worker,
            tracker,
            link,
            fix_log,
            fix_log_writer,
            background,
            metrics,
        },
        &cfg.shutdown,
    )
    .await;

    match listener_failure {
        Some(reason) => Err(ReplyError::Listener(reason)),
        None => Ok(report),
    }
}

fn spawn_metrics_reporter(
    every: Duration,
    metrics: Arc<ReplyMetrics>,
    link: Arc<DispatchLink>,
    position: Option<Arc<PositionLink>>,
    tracker: Arc<AckTracker>,
    seqgen: Arc<ReplySeqGenerator>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(every);
        tick.tick().await;
        loop {
            tick.tick().await;
            let (cur, standby) = seqgen.snapshot();
            info!(
                "reply.metrics: {} k6b.up={} k6b.assigned={} k6b.acked={} k6b.outbox={} inflight={} seq.cur={} seq.standby={}",
                metrics.summary(),
                link.is_up().await,
                link.last_assigned(),
                link.last_acked(),
                link.outbox_depth().await,
                tracker.pending(),
                fmt_range(cur),
                // A standby range is still unused, so the next value it hands out is its start.
                fmt_range(standby.map(|(start, end)| (start, end, start)))
            );
            if let Some(p) = &position {
                info!(
                    "reply.metrics: {} k14.up={} k14.acked={}",
                    metrics.position_summary(),
                    p.is_up().await,
                    p.last_acked()
                );
            }
        }
    })
}

/// Formats a reply_seq range `(start, end, next)` for the metrics log as `start,end,next`;
/// `-` when there is no range.
fn fmt_range(r: Option<(u64, u64, u64)>) -> String {
    match r {
        Some((start, end, next)) => format!("{start},{end},{next}"),
        None => "-".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::fmt_range;

    #[test]
    fn range_is_printed_as_comma_joined_numbers() {
        assert_eq!(
            fmt_range(Some((1_000_001, 2_000_000, 1_000_005))),
            "1000001,2000000,1000005"
        );
        assert_eq!(fmt_range(Some((0, 0, 0))), "0,0,0");
        assert_eq!(fmt_range(None), "-");
    }
}
