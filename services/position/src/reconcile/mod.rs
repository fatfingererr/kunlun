//! Recovery of the reports position missed, from reply's FIX log.
//!
//! reply copies every report to position with a short deadline behind a circuit breaker (K14), so
//! copies can be missed while position is down, slow, or behind an open breaker. reply also writes
//! every FIX message it receives to its FIX log before anything else; reading that log back and
//! booking every message through the same path as the K14 copies (decode, (49,56,34) dedup, ExecID
//! dedup, FIFO) recovers whatever was missed, and repeats are harmless.
//!
//! ```text
//! triggers: startup (inside recovery, before K14 binds) ─┐
//!           every [reconcile] interval_ms ───────────────┤
//!           a K14 report whose reply_seq skips numbers ──┤ (the report waits; see below)
//!           a fill whose Tag 14 is not the order's       │
//!           known cumulative quantity plus Tag 32 ───────┘
//!                                     ▼
//! Reconciler task: complete lines after each file's offset ─► rebuild SOH ─► checksum
//!   ─► decode ─► ReconcileMsg::Batch ─► engine: book each report (source fix_log), then the
//!   new offsets (WAL record 0x08)
//! unrecoverable lines (checksum) and undecodable messages ─► dead letter, counted
//! ```
//!
//! **Order.** FIFO follows the ExecID order, which is the order reply received the reports in,
//! and the FIX log keeps that order. When a K14 report reveals a gap (its reply_seq skips numbers,
//! or a fill's cumulative quantity does not follow the order's), the engine holds that report and
//! asks for a pass; the missing reports are booked from the log first, then the held report (a
//! duplicate when the log already had it). The held report is released once a pass that started
//! after the request has finished, or when its own copy is read from the log, or after
//! `[reconcile] gap_wait_ms` at the latest; whatever still arrives out of ExecID order rebuilds its
//! track ([`crate::engine::book`]).
//!
//! **Rollover.** While a pass runs, the clock does not roll any market: reports of the ending day
//! read from the log still belong to it. A report of a later day still rolls its market at once.
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`fixlog`] | FIX log lines: SOH rebuild, checksum, incremental reading per UTC date |

pub mod fixlog;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};

use self::fixlog::{parse_line, FileProgress, FixLogReader, CHUNK_BYTES};
use crate::engine::actor::{micros, Clock};
use crate::engine::FillSource;
use crate::intake::decode::{self, DecodeCtx, Report};
use crate::metrics::PositionMetrics;
use crate::store::dead_letter::{DeadLetter, DeadLetterWriter};

/// Dead-letter reason of a FIX log line whose message cannot be rebuilt.
pub const REASON_UNRECOVERABLE: &str = "fixlog_unrecoverable";

/// Batches that may wait for the engine.
pub const LANE_CAPACITY: usize = 4;

/// `[reconcile]` in the form the engine and the reconciler use.
#[derive(Clone, Debug)]
pub struct ReconcileSettings {
    /// reply's FIX log root directory.
    pub dir: PathBuf,
    /// Interval between periodic passes.
    pub interval: Duration,
    /// UTC dates read back from today.
    pub window_days: u32,
    /// Longest wait of a held report for its pass.
    pub gap_wait: Duration,
    /// Whether a reply_seq gap starts a pass.
    pub on_reply_seq_gap: bool,
    /// Whether a cumulative-quantity gap starts a pass.
    pub on_cum_gap: bool,
}

/// Result of one pass over the FIX log.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct PassStats {
    /// Highest request the pass answers (it started after that request).
    pub covers: u64,
    /// Start (microseconds since the Unix epoch).
    pub started_us: i64,
    /// End.
    pub finished_us: i64,
    /// Complete lines read.
    pub lines: u64,
    /// Messages handed to the engine.
    pub reports: u64,
    /// Lines whose message could not be rebuilt.
    pub unrecoverable: u64,
    /// Messages that could not be decoded as reports.
    pub rejected: u64,
    /// Bytes of lines still being written when the pass ended.
    pub pending_bytes: u64,
    /// Why the pass stopped early, when it did.
    pub failed: Option<String>,
}

/// From the reconciler to the engine.
#[derive(Debug)]
pub enum ReconcileMsg {
    /// A pass starts; it answers every request up to `covers`.
    Started {
        /// Highest request answered.
        covers: u64,
        /// Start time.
        started_us: i64,
    },
    /// Reports read, in log order, and the offsets after them.
    Batch {
        /// Reports.
        reports: Vec<Report>,
        /// Offsets after the lines of these reports.
        progress: Vec<FileProgress>,
    },
    /// The pass ended.
    Finished(PassStats),
}

/// Book every line: rebuild and decode it; lines that yield no report are dead-lettered and
/// counted. Returns the reports in line order.
pub fn decode_lines(
    lines: &[String],
    ctx: &DecodeCtx,
    dead_letter: &DeadLetterWriter,
    metrics: &PositionMetrics,
    now_us: i64,
    stats: &mut PassStats,
) -> Vec<Report> {
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        stats.lines += 1;
        PositionMetrics::inc(&metrics.reconcile_lines);
        let fix = match parse_line(line) {
            Ok(f) => f,
            Err(e) => {
                stats.unrecoverable += 1;
                PositionMetrics::inc(&metrics.fixlog_unrecoverable);
                file(
                    dead_letter,
                    metrics,
                    now_us,
                    REASON_UNRECOVERABLE,
                    e.detail().to_string(),
                    line.clone(),
                );
                continue;
            }
        };
        match decode::decode_fix(&fix, ctx, FillSource::FixLog) {
            Ok(r) => {
                stats.reports += 1;
                out.push(r);
            }
            Err(e) => {
                stats.rejected += 1;
                PositionMetrics::inc(&metrics.reconcile_rejected);
                file(
                    dead_letter,
                    metrics,
                    now_us,
                    e.reason,
                    format!("from the FIX log: {}", e.detail),
                    String::from_utf8_lossy(&fix).into_owned(),
                );
            }
        }
    }
    out
}

fn file(
    dead_letter: &DeadLetterWriter,
    metrics: &PositionMetrics,
    ts_us: i64,
    reason: &str,
    detail: String,
    fix: String,
) {
    metrics.record_dead_letter(reason);
    let rec = DeadLetter {
        ts_us,
        reason: reason.to_string(),
        detail: detail.clone(),
        fix: Some(fix),
        ..DeadLetter::default()
    };
    match dead_letter.append(&rec) {
        Ok(p) => warn!(
            "position.reconcile: dead.letter reason={reason} detail=\"{detail}\" path=\"{}\"",
            p.display()
        ),
        Err(e) => warn!("position.reconcile: dead.letter.write.failed reason={reason} detail=\"{detail}\" err=\"{e}\""),
    }
}

/// The engine's end of the reconciliation.
#[derive(Debug)]
pub struct ReconcileLink {
    /// Settings.
    pub settings: ReconcileSettings,
    requests: watch::Sender<u64>,
    requested: u64,
    /// The pass running: (highest request it answers, start time).
    pub running: Option<(u64, i64)>,
    /// The last pass that finished.
    pub last: Option<PassStats>,
    /// Passes finished.
    pub passes: u64,
}

impl ReconcileLink {
    /// A link and the receiver of its requests, for the reconciler.
    pub fn new(settings: ReconcileSettings) -> (Self, watch::Receiver<u64>) {
        let (tx, rx) = watch::channel(0);
        (
            Self {
                settings,
                requests: tx,
                requested: 0,
                running: None,
                last: None,
                passes: 0,
            },
            rx,
        )
    }

    /// Ask for a pass now; returns the request number a finished pass must cover.
    pub fn request(&mut self) -> u64 {
        self.requested += 1;
        let _ = self.requests.send(self.requested);
        self.requested
    }

    /// Highest request made.
    pub fn requested(&self) -> u64 {
        self.requested
    }
}

/// The reconciliation task.
pub struct Reconciler {
    reader: Option<FixLogReader>,
    settings: ReconcileSettings,
    ctx: Arc<DecodeCtx>,
    lane: mpsc::Sender<ReconcileMsg>,
    requests: watch::Receiver<u64>,
    dead_letter: Arc<DeadLetterWriter>,
    metrics: Arc<PositionMetrics>,
    clock: Clock,
}

/// The engine is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Gone;

impl Reconciler {
    /// Task continuing with `reader`, sending to the engine's reconciliation lane.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        reader: FixLogReader,
        settings: ReconcileSettings,
        ctx: Arc<DecodeCtx>,
        lane: mpsc::Sender<ReconcileMsg>,
        requests: watch::Receiver<u64>,
        dead_letter: Arc<DeadLetterWriter>,
        metrics: Arc<PositionMetrics>,
        clock: Clock,
    ) -> Self {
        Self {
            reader: Some(reader),
            settings,
            ctx,
            lane,
            requests,
            dead_letter,
            metrics,
            clock,
        }
    }

    /// Run passes on every request and every `interval` until `stop` turns `true` or the engine
    /// is gone.
    pub async fn run(mut self, mut stop: watch::Receiver<bool>) {
        let every = self.settings.interval.max(Duration::from_millis(1));
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        info!(
            "position.reconcile: start dir=\"{}\" interval.ms={} window.days={}",
            self.settings.dir.display(),
            every.as_millis(),
            self.settings.window_days
        );
        loop {
            tokio::select! {
                biased;
                _ = stop.wait_for(|s| *s) => break,
                r = self.requests.changed() => {
                    if r.is_err() {
                        break;
                    }
                }
                _ = tick.tick() => {}
            }
            let covers = *self.requests.borrow_and_update();
            if self.pass(covers, &stop).await.is_err() {
                break;
            }
        }
        info!("position.reconcile: stop");
    }

    async fn pass(&mut self, covers: u64, stop: &watch::Receiver<bool>) -> Result<(), Gone> {
        let started_us = micros((self.clock)());
        let mut stats = PassStats {
            covers,
            started_us,
            ..PassStats::default()
        };
        self.lane
            .send(ReconcileMsg::Started { covers, started_us })
            .await
            .map_err(|_| Gone)?;
        let today = (self.clock)().date_naive();
        loop {
            if *stop.borrow() {
                stats.failed = Some("stopped".into());
                break;
            }
            let Some(mut reader) = self.reader.take() else {
                break;
            };
            let (ctx, dl, metrics) = (self.ctx.clone(), self.dead_letter.clone(), self.metrics.clone());
            let mut part = PassStats::default();
            let joined = tokio::task::spawn_blocking(move || {
                reader.prune(today);
                let dates = reader.dates(today);
                let read = reader.next_chunk(&dates, CHUNK_BYTES);
                let reports = match &read {
                    Ok(Some((_, lines))) => {
                        decode_lines(lines, &ctx, &dl, &metrics, micros(chrono::Utc::now()), &mut part)
                    }
                    _ => Vec::new(),
                };
                let pending = reader.pending_bytes(&dates);
                (reader, read.map(|r| r.is_some()), reports, part, pending)
            })
            .await;
            let Ok((reader, read, reports, part, pending)) = joined else {
                stats.failed = Some("the read task failed".into());
                break;
            };
            let progress = reader.progress();
            self.reader = Some(reader);
            stats.lines += part.lines;
            stats.reports += part.reports;
            stats.unrecoverable += part.unrecoverable;
            stats.rejected += part.rejected;
            stats.pending_bytes = pending;
            match read {
                Ok(true) => {
                    self.lane
                        .send(ReconcileMsg::Batch { reports, progress })
                        .await
                        .map_err(|_| Gone)?;
                }
                Ok(false) => break,
                Err(e) => {
                    PositionMetrics::inc(&self.metrics.reconcile_failures);
                    warn!(
                        "position.reconcile: read.failed dir=\"{}\" err=\"{e}\" hint=\"retried at the next pass\"",
                        self.settings.dir.display()
                    );
                    stats.failed = Some(e.to_string());
                    break;
                }
            }
        }
        stats.finished_us = micros((self.clock)());
        debug!(
            "position.reconcile: pass covers={covers} lines={} reports={}",
            stats.lines, stats.reports
        );
        self.lane.send(ReconcileMsg::Finished(stats)).await.map_err(|_| Gone)
    }
}
