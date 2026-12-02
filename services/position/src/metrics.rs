//! Runtime counters and `/metrics` output in Prometheus text format.
//!
//! All counters are monotonically increasing `AtomicU64` values updated with
//! `fetch_add(Relaxed)`; gauges are sampled by the caller at output time. Dead-letter counts by
//! reason use a small lock because that path is rare. [`PositionMetrics::summary`] formats the
//! periodic one-line log.
//!
//! | Counter | Meaning |
//! |---|---|
//! | `reports_received_total` | K14 payloads processed (allowed peers only) |
//! | `reports_applied_total` | Reports booked (fills, order events, and reports without position effect) |
//! | `reports_duplicate_total` | Reports whose (49,56,34) key of their trading day was already booked |
//! | `rejected_peer_total` | Payloads from sources outside `[intake] allowed_peers` |
//! | `dead_letter_total` | Dead-letter records written (see `dead_letter_reason_total`) |
//! | `fills_applied_total` | Fills booked |
//! | `fills_duplicate_total` | Fills whose ExecID was already booked |
//! | `fills_rejected_total` | Fills the ledger refused |
//! | `fills_out_of_order_total` | Fills that arrived after a fill of their track with a higher ExecID sequence; their track's day was rebuilt |
//! | `late_fills_total` | Fills of a trading day already rolled |
//! | `late_fills_recomputed_total` | Late fills applied to their kept day and carried forward to the current day |
//! | `late_fills_expired_total` | Late fills of a day no longer kept (beyond `[position] keep_fill_days`), dead-lettered; alert on any |
//! | `fifo_recalcs_total` | Track days rebuilt in ExecID order (out-of-order and late fills) |
//! | `eod_revisions_total` | End-of-day revisions written for corrected days |
//! | `remarks_total` | Closes of a kept day corrected after the rollover |
//! | `order_events_total` | Order status changes without a fill |
//! | `late_order_events_total` | Order status changes of a day already rolled, for orders no longer kept |
//! | `account_mismatch_total` | Reports whose FIX 57 + 1 differ from the Ver=11 header |
//! | `reply_seq_gap_total` | reply_seq jumps (a hint that copies were missed) |
//! | `cum_qty_gap_total` | Fills whose Tag 14 is not the order's known cumulative quantity plus Tag 32 |
//! | `mark_refused_total` | Trade prices refused as marks by `[marks] max_deviation_pct` |
//! | `rollovers_total` | Market day rollovers |
//! | `rollup_mismatch_total` | Rollup entries that differed from a recompute from the books |
//! | `invariant_violations_total` | Broken invariants found by verification |
//! | `charges_fallback_total` | Fills whose reported charges were unusable and were charged from the rules |
//! | `wal_append_failed_total` | WAL appends that failed (the state in memory still applies) |
//! | `snapshots_total` / `snapshot_failed_total` | Snapshots written / failed |
//! | `replayed_records_total` | WAL records replayed at startup |
//! | `export_payloads_sent_total` / `export_payloads_acked_total` / `export_payloads_resent_total` | K17 payloads handed to the channel / acknowledged by kunlun-data / handed again after the channel dropped them |
//! | `export_fills_sent_total`, `export_matches_sent_total`, `export_pnl_sent_total`, `export_history_sent_total`, `export_marks_sent_total`, `export_lots_sent_total`, `export_targets_sent_total` | Records sent, per kind (end-of-day PnL records count as `pnl`; target events as `targets`) |
//! | `export_history_dropped_total` | History records dropped because more than `[data_export] history_buffer_max` were waiting, or the exporter was not taking them |
//! | `export_backpressure_total` | Payloads the channel did not take (no connection, or the outbox full); they are offered again |
//! | `export_engine_deferred_total` | PnL flushes the engine postponed because the exporter was not taking them; the changes stay in the dirty set |
//! | `export_resyncs_total` | Full resends of the current trading days requested after a reconnect |
//! | `export_cursor_written_total` | Export cursor records written to the WAL |
//! | `export_failures_total` | WAL or end-of-day files the exporter could not read (retried) |
//! | `quote_polls_total` | Polls of a non-empty poll list |
//! | `quote_requests_total` / `quote_failures_total` / `quote_timeouts_total` | Quote requests sent / failed (timeouts included) / timed out |
//! | `quote_snapshots_total` | Quote snapshots handed to the engine |
//! | `quote_unknown_total` | Requested symbols the quote source reported unknown |
//! | `quote_dropped_total` | Quote snapshots dropped: invalid, or for a symbol not requested |
//! | `quote_marks_moved_total` | Quotes (and quote staleness changes) that moved a symbol's mark or previous close |
//! | `quote_pushes_total` | Answers handed in by a source on its own (the subscription at the quote service: pushed bars, notices, control answers) |
//! | `quote_stale_total` | Quotes that turned stale (past their freshness deadline, or without one not received for `[quote] stale_ms`) |
//! | `reconcile_passes_total` | Passes over reply's FIX log finished |
//! | `reconcile_lines_total` | FIX log lines read |
//! | `reconcile_recovered_total` | Reports from the FIX log that were booked (not seen before) |
//! | `reconcile_duplicates_total` | Reports from the FIX log already booked |
//! | `fixlog_unrecoverable_total` | FIX log lines whose message could not be rebuilt (checksum), dead-lettered |
//! | `reconcile_rejected_total` | FIX log messages that could not be decoded as reports, dead-lettered |
//! | `reconcile_failures_total` | FIX log reads that failed (retried at the next pass) |
//! | `reconcile_gap_triggers_total` / `reconcile_cum_triggers_total` | Passes requested for a reply_seq gap / a cumulative-quantity gap, the report held meanwhile |
//! | `reconcile_gap_timeouts_total` | Held reports released after `[reconcile] gap_wait_ms` without their pass |
//! | `rollovers_deferred_total` | Day checks that postponed a due rollover because a pass was running |
//! | `client_queries_total` | K15 client queries answered (any status) |
//! | `client_query_errors_total` | K15 client queries answered with an error status, or K15 payloads (queries and target changes) refused |
//! | `system_queries_total` | K27 queries of kunlun-system answered (any result) |
//! | `system_query_errors_total` | K27 queries answered `invalid` or `unavailable`, or refused |
//! | `target_writes_total` | Client target changes applied (a set or a clear written to the WAL) |
//! | `target_replays_total` | Client target changes answered without a record: a change applied before and sent again, or a clear without an active target |
//! | `target_conflicts_total` | Client target changes based on a version that is no longer current (status 5013) |
//! | `target_rejects_total` | Client target changes refused by the market, amount, or count limits (status 5014) |
//! | `target_expires_total` | Targets ended by a day rollover |
//! | `target_revisions_total` | Day totals of expired targets revised after their day |
//!
//! Gauges: `export_in_flight` (payloads not acknowledged yet), `export_buffered_records` (PnL,
//! mark, and history records waiting in the exporter), `quote_poll_symbols` (symbols on the poll
//! list), `quote_fresh_symbols` (symbols whose quote is fresh), `quote_subscription_up` (1 while
//! the quote service answers the subscription's control requests), `reconcile_running` (1 while a
//! pass runs), `reconcile_pending_bytes` (FIX log bytes of lines still being written at the last
//! pass), `targets_active` (active client targets), `calendar_version` (version of kunlun-quote's
//! trading calendar the target day is decided with; 0 while the holiday file or the trading
//! weekdays alone decide).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

/// Position service counters.
#[derive(Debug, Default)]
pub struct PositionMetrics {
    /// K14 payloads processed.
    pub reports_received: AtomicU64,
    /// Reports booked.
    pub reports_applied: AtomicU64,
    /// Duplicate reports.
    pub reports_duplicate: AtomicU64,
    /// Payloads from sources outside the allow-list.
    pub rejected_peer: AtomicU64,
    /// Dead-letter records written.
    pub dead_letter: AtomicU64,
    /// Fills booked.
    pub fills_applied: AtomicU64,
    /// Fills whose ExecID was already booked.
    pub fills_duplicate: AtomicU64,
    /// Fills the ledger refused.
    pub fills_rejected: AtomicU64,
    /// Fills applied out of ExecID order.
    pub fills_out_of_order: AtomicU64,
    /// Fills of a trading day already rolled.
    pub late_fills: AtomicU64,
    /// Late fills applied to their kept day.
    pub late_fills_recomputed: AtomicU64,
    /// Late fills of a day no longer kept.
    pub late_fills_expired: AtomicU64,
    /// Track days rebuilt in ExecID order.
    pub fifo_recalcs: AtomicU64,
    /// End-of-day revisions written.
    pub eod_revisions: AtomicU64,
    /// Corrected closes of kept days.
    pub remarks: AtomicU64,
    /// Order status changes without a fill.
    pub order_events: AtomicU64,
    /// Order status changes of a day already rolled.
    pub late_order_events: AtomicU64,
    /// Reports whose FIX account differs from the header.
    pub account_mismatch: AtomicU64,
    /// reply_seq jumps.
    pub reply_seq_gap: AtomicU64,
    /// Cumulative-quantity gaps.
    pub cum_qty_gap: AtomicU64,
    /// Trade prices refused as marks.
    pub mark_refused: AtomicU64,
    /// Market day rollovers.
    pub rollovers: AtomicU64,
    /// Rollup entries that differed from a recompute.
    pub rollup_mismatch: AtomicU64,
    /// Broken invariants found by verification.
    pub invariant_violations: AtomicU64,
    /// Fills charged from the rules because their reported charges were unusable.
    pub charges_fallback: AtomicU64,
    /// Failed WAL appends.
    pub wal_append_failed: AtomicU64,
    /// Snapshots written.
    pub snapshots: AtomicU64,
    /// Snapshots that failed.
    pub snapshot_failed: AtomicU64,
    /// WAL records replayed at startup.
    pub replayed_records: AtomicU64,
    /// K17 payloads handed to the channel.
    pub export_payloads_sent: AtomicU64,
    /// K17 payloads acknowledged.
    pub export_payloads_acked: AtomicU64,
    /// K17 payloads handed again after the channel dropped them.
    pub export_payloads_resent: AtomicU64,
    /// Fill records sent.
    pub export_fills_sent: AtomicU64,
    /// FIFO match records sent.
    pub export_matches_sent: AtomicU64,
    /// PnL records sent.
    pub export_pnl_sent: AtomicU64,
    /// History records sent.
    pub export_history_sent: AtomicU64,
    /// Mark records sent.
    pub export_marks_sent: AtomicU64,
    /// End-of-day lot records sent.
    pub export_lots_sent: AtomicU64,
    /// Target event records sent.
    pub export_targets_sent: AtomicU64,
    /// History records dropped.
    pub export_history_dropped: AtomicU64,
    /// Payloads the channel did not take.
    pub export_backpressure: AtomicU64,
    /// PnL flushes postponed by the engine.
    pub export_engine_deferred: AtomicU64,
    /// Full resends after a reconnect.
    pub export_resyncs: AtomicU64,
    /// Export cursor records written.
    pub export_cursor_written: AtomicU64,
    /// Files the exporter could not read.
    pub export_failures: AtomicU64,
    /// Payloads not acknowledged yet (gauge).
    pub export_in_flight: AtomicU64,
    /// Records waiting in the exporter (gauge).
    pub export_buffered: AtomicU64,
    /// Polls of a non-empty poll list.
    pub quote_polls: AtomicU64,
    /// Quote requests sent.
    pub quote_requests: AtomicU64,
    /// Quote requests that failed or timed out.
    pub quote_failures: AtomicU64,
    /// Quote requests that timed out.
    pub quote_timeouts: AtomicU64,
    /// Quote snapshots handed to the engine.
    pub quote_snapshots: AtomicU64,
    /// Symbols reported unknown.
    pub quote_unknown: AtomicU64,
    /// Quote snapshots dropped.
    pub quote_dropped: AtomicU64,
    /// Marks moved by quotes.
    pub quote_marks_moved: AtomicU64,
    /// Quotes that turned stale.
    pub quote_stale: AtomicU64,
    /// Answers a source handed in on its own.
    pub quote_pushes: AtomicU64,
    /// 1 while the subscription at the quote service is answered (gauge).
    pub quote_subscription_up: AtomicU64,
    /// Symbols on the poll list (gauge).
    pub quote_poll_symbols: AtomicU64,
    /// Symbols with a fresh quote (gauge).
    pub quote_fresh_symbols: AtomicU64,
    /// Passes over the FIX log finished.
    pub reconcile_passes: AtomicU64,
    /// FIX log lines read.
    pub reconcile_lines: AtomicU64,
    /// Reports from the FIX log booked.
    pub reconcile_recovered: AtomicU64,
    /// Reports from the FIX log already booked.
    pub reconcile_duplicates: AtomicU64,
    /// FIX log lines whose message could not be rebuilt.
    pub fixlog_unrecoverable: AtomicU64,
    /// FIX log messages that could not be decoded.
    pub reconcile_rejected: AtomicU64,
    /// FIX log reads that failed.
    pub reconcile_failures: AtomicU64,
    /// Passes requested for a reply_seq gap.
    pub reconcile_gap_triggers: AtomicU64,
    /// Passes requested for a cumulative-quantity gap.
    pub reconcile_cum_triggers: AtomicU64,
    /// Held reports released without their pass.
    pub reconcile_gap_timeouts: AtomicU64,
    /// Day checks that postponed a rollover.
    pub rollovers_deferred: AtomicU64,
    /// 1 while a pass runs (gauge).
    pub reconcile_running: AtomicU64,
    /// FIX log bytes still being written at the last pass (gauge).
    pub reconcile_pending_bytes: AtomicU64,
    /// K15 client queries answered.
    pub client_queries: AtomicU64,
    /// K15 client queries answered with an error status, or refused.
    pub client_query_errors: AtomicU64,
    /// K27 queries of kunlun-system answered.
    pub system_queries: AtomicU64,
    /// K27 queries answered `invalid` or `unavailable`, or refused.
    pub system_query_errors: AtomicU64,
    /// Client target changes applied.
    pub target_writes: AtomicU64,
    /// Client target changes answered without a record.
    pub target_replays: AtomicU64,
    /// Client target changes based on an old version.
    pub target_conflicts: AtomicU64,
    /// Client target changes refused by a limit.
    pub target_rejects: AtomicU64,
    /// Targets ended by a rollover.
    pub target_expires: AtomicU64,
    /// Revisions of expired targets' day totals.
    pub target_revisions: AtomicU64,
    /// Active client targets (gauge).
    pub targets_active: AtomicU64,
    /// Version of kunlun-quote's trading calendar in use; 0 without one (gauge).
    pub calendar_version: AtomicU64,
    dead_letter_by_reason: Mutex<BTreeMap<String, u64>>,
}

impl PositionMetrics {
    /// Increment a counter.
    #[inline]
    pub fn inc(counter: &AtomicU64) {
        counter.fetch_add(1, Ordering::Relaxed);
    }

    /// Add to a counter.
    #[inline]
    pub fn add(counter: &AtomicU64, n: u64) {
        if n > 0 {
            counter.fetch_add(n, Ordering::Relaxed);
        }
    }

    /// Read a counter.
    #[inline]
    pub fn get(counter: &AtomicU64) -> u64 {
        counter.load(Ordering::Relaxed)
    }

    /// Record a dead-letter entry with its reason.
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

    fn counters(&self) -> [(&'static str, &AtomicU64); 76] {
        [
            ("reports_received_total", &self.reports_received),
            ("reports_applied_total", &self.reports_applied),
            ("reports_duplicate_total", &self.reports_duplicate),
            ("rejected_peer_total", &self.rejected_peer),
            ("dead_letter_total", &self.dead_letter),
            ("fills_applied_total", &self.fills_applied),
            ("fills_duplicate_total", &self.fills_duplicate),
            ("fills_rejected_total", &self.fills_rejected),
            ("fills_out_of_order_total", &self.fills_out_of_order),
            ("late_fills_total", &self.late_fills),
            ("late_fills_recomputed_total", &self.late_fills_recomputed),
            ("late_fills_expired_total", &self.late_fills_expired),
            ("fifo_recalcs_total", &self.fifo_recalcs),
            ("eod_revisions_total", &self.eod_revisions),
            ("remarks_total", &self.remarks),
            ("order_events_total", &self.order_events),
            ("late_order_events_total", &self.late_order_events),
            ("account_mismatch_total", &self.account_mismatch),
            ("reply_seq_gap_total", &self.reply_seq_gap),
            ("cum_qty_gap_total", &self.cum_qty_gap),
            ("mark_refused_total", &self.mark_refused),
            ("rollovers_total", &self.rollovers),
            ("rollup_mismatch_total", &self.rollup_mismatch),
            ("invariant_violations_total", &self.invariant_violations),
            ("charges_fallback_total", &self.charges_fallback),
            ("wal_append_failed_total", &self.wal_append_failed),
            ("snapshots_total", &self.snapshots),
            ("snapshot_failed_total", &self.snapshot_failed),
            ("replayed_records_total", &self.replayed_records),
            ("export_payloads_sent_total", &self.export_payloads_sent),
            ("export_payloads_acked_total", &self.export_payloads_acked),
            ("export_payloads_resent_total", &self.export_payloads_resent),
            ("export_fills_sent_total", &self.export_fills_sent),
            ("export_matches_sent_total", &self.export_matches_sent),
            ("export_pnl_sent_total", &self.export_pnl_sent),
            ("export_history_sent_total", &self.export_history_sent),
            ("export_marks_sent_total", &self.export_marks_sent),
            ("export_lots_sent_total", &self.export_lots_sent),
            ("export_targets_sent_total", &self.export_targets_sent),
            ("export_history_dropped_total", &self.export_history_dropped),
            ("export_backpressure_total", &self.export_backpressure),
            ("export_engine_deferred_total", &self.export_engine_deferred),
            ("export_resyncs_total", &self.export_resyncs),
            ("export_cursor_written_total", &self.export_cursor_written),
            ("export_failures_total", &self.export_failures),
            ("quote_polls_total", &self.quote_polls),
            ("quote_requests_total", &self.quote_requests),
            ("quote_failures_total", &self.quote_failures),
            ("quote_timeouts_total", &self.quote_timeouts),
            ("quote_snapshots_total", &self.quote_snapshots),
            ("quote_unknown_total", &self.quote_unknown),
            ("quote_dropped_total", &self.quote_dropped),
            ("quote_marks_moved_total", &self.quote_marks_moved),
            ("quote_stale_total", &self.quote_stale),
            ("quote_pushes_total", &self.quote_pushes),
            ("reconcile_passes_total", &self.reconcile_passes),
            ("reconcile_lines_total", &self.reconcile_lines),
            ("reconcile_recovered_total", &self.reconcile_recovered),
            ("reconcile_duplicates_total", &self.reconcile_duplicates),
            ("fixlog_unrecoverable_total", &self.fixlog_unrecoverable),
            ("reconcile_rejected_total", &self.reconcile_rejected),
            ("reconcile_failures_total", &self.reconcile_failures),
            ("reconcile_gap_triggers_total", &self.reconcile_gap_triggers),
            ("reconcile_cum_triggers_total", &self.reconcile_cum_triggers),
            ("reconcile_gap_timeouts_total", &self.reconcile_gap_timeouts),
            ("rollovers_deferred_total", &self.rollovers_deferred),
            ("client_queries_total", &self.client_queries),
            ("client_query_errors_total", &self.client_query_errors),
            ("system_queries_total", &self.system_queries),
            ("system_query_errors_total", &self.system_query_errors),
            ("target_writes_total", &self.target_writes),
            ("target_replays_total", &self.target_replays),
            ("target_conflicts_total", &self.target_conflicts),
            ("target_rejects_total", &self.target_rejects),
            ("target_expires_total", &self.target_expires),
            ("target_revisions_total", &self.target_revisions),
        ]
    }

    /// Set a gauge.
    #[inline]
    pub fn set(gauge: &AtomicU64, v: u64) {
        gauge.store(v, Ordering::Relaxed);
    }

    /// Export part of [`Self::summary`].
    pub fn export_summary(&self) -> String {
        format!(
            "exp.sent={} exp.acked={} exp.resent={} exp.fills={} exp.matches={} exp.pnl={} exp.history={} exp.marks={} exp.lots={} exp.targets={} exp.history.dropped={} exp.backpressure={} exp.deferred={} exp.resyncs={} exp.in.flight={} exp.buffered={}",
            Self::get(&self.export_payloads_sent),
            Self::get(&self.export_payloads_acked),
            Self::get(&self.export_payloads_resent),
            Self::get(&self.export_fills_sent),
            Self::get(&self.export_matches_sent),
            Self::get(&self.export_pnl_sent),
            Self::get(&self.export_history_sent),
            Self::get(&self.export_marks_sent),
            Self::get(&self.export_lots_sent),
            Self::get(&self.export_targets_sent),
            Self::get(&self.export_history_dropped),
            Self::get(&self.export_backpressure),
            Self::get(&self.export_engine_deferred),
            Self::get(&self.export_resyncs),
            Self::get(&self.export_in_flight),
            Self::get(&self.export_buffered)
        )
    }

    /// Reconciliation and correction part of [`Self::summary`].
    pub fn reconcile_summary(&self) -> String {
        format!(
            "rc.passes={} rc.lines={} rc.recovered={} rc.dup={} rc.unrecoverable={} rc.rejected={} rc.fail={} rc.gap={} rc.cum={} rc.timeouts={} rc.deferred={} ooo={} late={} late.recomputed={} late.expired={} recalcs={} eod.revisions={} remarks={}",
            Self::get(&self.reconcile_passes),
            Self::get(&self.reconcile_lines),
            Self::get(&self.reconcile_recovered),
            Self::get(&self.reconcile_duplicates),
            Self::get(&self.fixlog_unrecoverable),
            Self::get(&self.reconcile_rejected),
            Self::get(&self.reconcile_failures),
            Self::get(&self.reconcile_gap_triggers),
            Self::get(&self.reconcile_cum_triggers),
            Self::get(&self.reconcile_gap_timeouts),
            Self::get(&self.rollovers_deferred),
            Self::get(&self.fills_out_of_order),
            Self::get(&self.late_fills),
            Self::get(&self.late_fills_recomputed),
            Self::get(&self.late_fills_expired),
            Self::get(&self.fifo_recalcs),
            Self::get(&self.eod_revisions),
            Self::get(&self.remarks)
        )
    }

    /// Quote part of [`Self::summary`].
    pub fn quote_summary(&self) -> String {
        format!(
            "q.polls={} q.req={} q.fail={} q.timeout={} q.pushes={} q.sub.up={} q.snap={} q.unknown={} q.dropped={} q.moved={} q.stale={} q.list={} q.fresh={}",
            Self::get(&self.quote_polls),
            Self::get(&self.quote_requests),
            Self::get(&self.quote_failures),
            Self::get(&self.quote_timeouts),
            Self::get(&self.quote_pushes),
            Self::get(&self.quote_subscription_up),
            Self::get(&self.quote_snapshots),
            Self::get(&self.quote_unknown),
            Self::get(&self.quote_dropped),
            Self::get(&self.quote_marks_moved),
            Self::get(&self.quote_stale),
            Self::get(&self.quote_poll_symbols),
            Self::get(&self.quote_fresh_symbols)
        )
    }

    /// Prometheus text format with `gauges` sampled by the caller.
    pub fn render(&self, gauges: &[(&str, i64)]) -> String {
        let mut out = String::with_capacity(4096);
        for (name, c) in self.counters() {
            let _ = writeln!(out, "# TYPE kunlun_position_{name} counter");
            let _ = writeln!(out, "kunlun_position_{name} {}", Self::get(c));
        }
        let reasons = self.dead_letter_by_reason();
        if !reasons.is_empty() {
            let _ = writeln!(out, "# TYPE kunlun_position_dead_letter_reason_total counter");
            for (reason, n) in reasons {
                let _ = writeln!(
                    out,
                    "kunlun_position_dead_letter_reason_total{{reason=\"{reason}\"}} {n}"
                );
            }
        }
        for (name, v) in gauges {
            let _ = writeln!(out, "# TYPE kunlun_position_{name} gauge");
            let _ = writeln!(out, "kunlun_position_{name} {v}");
        }
        for (name, g) in [
            ("export_in_flight", &self.export_in_flight),
            ("export_buffered_records", &self.export_buffered),
            ("quote_poll_symbols", &self.quote_poll_symbols),
            ("quote_fresh_symbols", &self.quote_fresh_symbols),
            ("quote_subscription_up", &self.quote_subscription_up),
            ("reconcile_running", &self.reconcile_running),
            ("reconcile_pending_bytes", &self.reconcile_pending_bytes),
            ("targets_active", &self.targets_active),
            ("calendar_version", &self.calendar_version),
        ] {
            let _ = writeln!(out, "# TYPE kunlun_position_{name} gauge");
            let _ = writeln!(out, "kunlun_position_{name} {}", Self::get(g));
        }
        out
    }

    /// One-line summary for the periodic log.
    pub fn summary(&self) -> String {
        let reasons = self
            .dead_letter_by_reason()
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "recv={} applied={} dup={} rej.peer={} dl={} dl.reasons=[{reasons}] fills.applied={} fills.dup={} fills.rej={} fills.late={} order.events={} acct.mismatch={} seq.gap={} cum.gap={} mark.refused={} rollovers={} rollup.mismatch={} invariant.violations={} charges.fallback={} wal.fail={} snapshots={} snapshot.fail={} queries={} query.err={} system.queries={} system.query.err={} tgt.writes={} tgt.replays={} tgt.conflicts={} tgt.rejects={} tgt.expires={} tgt.revisions={} tgt.active={}",
            Self::get(&self.reports_received),
            Self::get(&self.reports_applied),
            Self::get(&self.reports_duplicate),
            Self::get(&self.rejected_peer),
            Self::get(&self.dead_letter),
            Self::get(&self.fills_applied),
            Self::get(&self.fills_duplicate),
            Self::get(&self.fills_rejected),
            Self::get(&self.late_fills),
            Self::get(&self.order_events),
            Self::get(&self.account_mismatch),
            Self::get(&self.reply_seq_gap),
            Self::get(&self.cum_qty_gap),
            Self::get(&self.mark_refused),
            Self::get(&self.rollovers),
            Self::get(&self.rollup_mismatch),
            Self::get(&self.invariant_violations),
            Self::get(&self.charges_fallback),
            Self::get(&self.wal_append_failed),
            Self::get(&self.snapshots),
            Self::get(&self.snapshot_failed),
            Self::get(&self.client_queries),
            Self::get(&self.client_query_errors),
            Self::get(&self.system_queries),
            Self::get(&self.system_query_errors),
            Self::get(&self.target_writes),
            Self::get(&self.target_replays),
            Self::get(&self.target_conflicts),
            Self::get(&self.target_rejects),
            Self::get(&self.target_expires),
            Self::get(&self.target_revisions),
            Self::get(&self.targets_active)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_and_summary() {
        let m = PositionMetrics::default();
        PositionMetrics::inc(&m.fills_applied);
        PositionMetrics::add(&m.fills_duplicate, 2);
        PositionMetrics::add(&m.fills_rejected, 0);
        m.record_dead_letter("late_fill");
        m.record_dead_letter("late_fill");
        let text = m.render(&[("ready", 1)]);
        assert!(text.contains("kunlun_position_fills_applied_total 1"), "{text}");
        assert!(text.contains("kunlun_position_fills_duplicate_total 2"), "{text}");
        assert!(text.contains("kunlun_position_rollup_mismatch_total 0"), "{text}");
        assert!(text.contains("kunlun_position_dead_letter_total 2"), "{text}");
        assert!(
            text.contains("kunlun_position_dead_letter_reason_total{reason=\"late_fill\"} 2"),
            "{text}"
        );
        assert!(
            text.contains("# TYPE kunlun_position_ready gauge\nkunlun_position_ready 1"),
            "{text}"
        );
        let s = m.summary();
        assert!(s.contains("fills.applied=1 fills.dup=2 fills.rej=0"), "{s}");
        assert!(s.contains("dl.reasons=[late_fill:2]"), "{s}");
        PositionMetrics::add(&m.export_fills_sent, 3);
        PositionMetrics::set(&m.export_in_flight, 2);
        let text = m.render(&[]);
        assert!(text.contains("kunlun_position_export_fills_sent_total 3"), "{text}");
        assert!(
            text.contains(
                "# TYPE kunlun_position_export_in_flight gauge
kunlun_position_export_in_flight 2"
            ),
            "{text}"
        );
        assert!(m.export_summary().contains("exp.fills=3"), "{}", m.export_summary());
        PositionMetrics::add(&m.quote_requests, 4);
        PositionMetrics::set(&m.quote_poll_symbols, 2);
        let text = m.render(&[]);
        assert!(text.contains("kunlun_position_quote_requests_total 4"), "{text}");
        assert!(
            text.contains("# TYPE kunlun_position_quote_poll_symbols gauge\nkunlun_position_quote_poll_symbols 2"),
            "{text}"
        );
        assert!(
            m.quote_summary().contains("q.req=4") && m.quote_summary().contains("q.list=2"),
            "{}",
            m.quote_summary()
        );
        PositionMetrics::add(&m.reconcile_recovered, 9);
        PositionMetrics::set(&m.reconcile_running, 1);
        let text = m.render(&[]);
        assert!(text.contains("kunlun_position_reconcile_recovered_total 9"), "{text}");
        assert!(text.contains("kunlun_position_late_fills_expired_total 0"), "{text}");
        assert!(
            text.contains("# TYPE kunlun_position_reconcile_running gauge\nkunlun_position_reconcile_running 1"),
            "{text}"
        );
        assert!(
            m.reconcile_summary().contains("rc.recovered=9"),
            "{}",
            m.reconcile_summary()
        );
        PositionMetrics::add(&m.target_writes, 2);
        PositionMetrics::inc(&m.target_conflicts);
        PositionMetrics::set(&m.targets_active, 1);
        let text = m.render(&[]);
        assert!(text.contains("kunlun_position_target_writes_total 2"), "{text}");
        assert!(text.contains("kunlun_position_target_expires_total 0"), "{text}");
        assert!(
            text.contains("# TYPE kunlun_position_targets_active gauge\nkunlun_position_targets_active 1"),
            "{text}"
        );
        assert!(
            m.summary().contains(
                "tgt.writes=2 tgt.replays=0 tgt.conflicts=1 tgt.rejects=0 tgt.expires=0 tgt.revisions=0 tgt.active=1"
            ),
            "{}",
            m.summary()
        );
        PositionMetrics::set(&m.calendar_version, 3);
        let text = m.render(&[]);
        assert!(
            text.contains(
                "# TYPE kunlun_position_calendar_version gauge
kunlun_position_calendar_version 3"
            ),
            "{text}"
        );
    }
}
