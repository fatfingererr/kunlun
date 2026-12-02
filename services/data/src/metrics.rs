//! Runtime counters and `/metrics` output in Prometheus text format.
//!
//! All counters are monotonically increasing `AtomicU64` values updated with
//! `fetch_add(Relaxed)`. Gauges such as the connection state are sampled by the caller at output
//! time. Dead-letter counts by reason use a small lock because that path is rare.
//! [`DataMetrics::summary`] formats the periodic one-line log.
//!
//! | Counter | Meaning |
//! |---|---|
//! | `ingest_payloads_total` | K11 payloads from allowed sources |
//! | `ingest_rejected_peer_total` | K11 payloads from sources outside `[ingest] allowed_peers` |
//! | `ingest_received_total` | Log events and audit records decoded |
//! | `ingest_truncated_total` | Log rows whose `text` or `context` was cut to `[ingest] max_text_bytes` |
//! | `ingest_committed_total` | K11 payloads acknowledged |
//! | `log_inserted_total`, `audit_inserted_total` | Rows stored |
//! | `log_duplicates_total`, `audit_duplicates_total` | Rows skipped because their `(boot_id, seq)` was already stored |
//! | `dead_letter_total` | Dead-letter records (payloads and rows); by reason in `dead_letter_reason_total` |
//! | `writer_batches_total`, `writer_batch_duration_us_total` | Batches stored and their total time from first attempt to stored, including retries |
//! | `writer_retries_total` | Failed store attempts that were retried |
//! | `writer_rejections_total` | Store calls the database rejected (each leads to a split or a dead-letter row) |
//! | `spool_batches_total`, `spool_rows_total`, `spool_bytes_written_total` | Batches, rows, and bytes written to the spool |
//! | `spool_full_total` | Batches the spool refused because `[spool] max_bytes` was reached (each one is retried) |
//! | `spool_write_failures_total` | Spool appends that failed with an I/O error |
//! | `spool_replayed_rows_total`, `spool_replayed_files_total` | Rows committed and files finished by the replayer (stored rows also count in `log_inserted_total` and the other row counters) |
//! | `spool_replay_retries_total` | Failed replay attempts that were retried |
//! | `spool_torn_lines_total` | Spool lines cut short by a crash and skipped |
//! | `spool_corrupt_lines_total`, `spool_corrupt_files_total` | Spool lines and files that did not parse and went to the dead-letter directory |
//! | `retention_runs_total`, `retention_skipped_total`, `retention_failures_total` | Retention passes, passes whose row purge was skipped or cut short because the database was not ready, and passes ended by a failure |
//! | `retention_log_purged_total`, `retention_audit_purged_total`, `retention_purge_batches_total` | Rows deleted by retention and the statements that deleted them |
//! | `retention_vacuum_runs_total`, `retention_vacuum_pages_total` | Passes that gave free SQLite pages back, and how many pages |
//! | `retention_files_removed_total` | Dead-letter directories and spool leftovers removed |
//! | `retention_position_history_purged_total` | `position_pnl_history` rows deleted by retention |
//! | `position_payloads_total` | K17 payloads (`PositionBatch`) decoded |
//! | `position_received_total` | Position records decoded |
//! | `position_inserted_total`, `position_duplicates_total` | Position rows stored, and rows skipped because they were already stored (or, for PnL nodes and marks, not newer); per table in `position_table_inserted_total` and `position_table_duplicates_total` |
//! | `position_dead_letter_total` | Dead-letter records of position input: rejected K17 payloads, invalid records, rows the database rejected |
//! | `query_total{kind,result}` | Data queries answered, by query kind and result (`cna_bars`: `ok`, `unknown_symbol`, `unsupported_period`, `invalid_range`, `unavailable`; `cna_instrument_days`: `ok`, `unavailable`; `cna_instruments`: `ok`, `unavailable`, `not_found`, `changed`, `invalid`; `cna_fills`: `ok`, `unavailable`, `invalid`; `position_fund_days`: `ok`, `unavailable`, `invalid`) |
//! | `query_refused_total{reason}` | `0x11` payloads answered with an error reply: `peer_not_allowed`, `disabled`, `malformed` |
//! | `query_latency_ms_sum`, `query_latency_ms_count` | Time from arrival to answer of the answered queries |
//!
//! Gauges of the queries: `query_latency_ms_max`, `query_inflight` (running), `query_waiting`
//! (waiting for a turn), `bars_source_ok` (1 while the bar store was last found usable), and
//! `instruments_source_ok` (1 while the instrument store was last found usable).
//!
//! The system store's counters (`system_store_*`) are listed at [`SystemStoreMetrics`]; its
//! gauges come from its state at output time (see [`crate::admin`]).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use kunlun_common::data_query::fills::FillsResult;
use kunlun_common::data_query::instrument::InstrumentsResult;
use kunlun_common::data_query::position::FundDaysResult;
use kunlun_common::data_query::BarsResult;

use crate::store::position::TABLES;
use crate::store::InsertOutcome;
pub use crate::system_store::status::SystemStoreMetrics;

/// Why a `0x11` payload got an error reply instead of an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryRefusal {
    /// From a source outside `[ingest] allowed_peers`.
    PeerNotAllowed,
    /// `[query] enabled = false`.
    Disabled,
    /// Not a data query this service understands.
    Malformed,
}

impl QueryRefusal {
    /// Every refusal, in rendering order.
    pub const ALL: [QueryRefusal; 3] = [
        QueryRefusal::PeerNotAllowed,
        QueryRefusal::Disabled,
        QueryRefusal::Malformed,
    ];

    /// Label value.
    pub const fn as_str(self) -> &'static str {
        match self {
            QueryRefusal::PeerNotAllowed => "peer_not_allowed",
            QueryRefusal::Disabled => "disabled",
            QueryRefusal::Malformed => "malformed",
        }
    }
}

/// Counters and gauges of the data queries (`0x11`).
#[derive(Debug, Default)]
pub struct QueryMetrics {
    /// Bar queries answered, by result in the order of [`BarsResult::ALL`].
    bars: [AtomicU64; 6],
    /// `cna_instrument_days` queries answered, by result in the order of [`InstrumentsResult::ALL`].
    instrument_days: [AtomicU64; 6],
    /// `cna_instruments` queries answered, by result in the order of [`InstrumentsResult::ALL`].
    instruments: [AtomicU64; 6],
    /// `cna_fills` queries answered, by result in the order of [`FillsResult::ALL`].
    fills: [AtomicU64; 4],
    /// `position_fund_days` queries answered, by result in the order of [`FundDaysResult::ALL`].
    fund_days: [AtomicU64; 3],
    /// Error replies, by reason in the order of [`QueryRefusal::ALL`].
    refused: [AtomicU64; 3],
    /// Total time from arrival to answer (milliseconds) of the answered queries.
    latency_ms_sum: AtomicU64,
    /// Answered queries.
    latency_count: AtomicU64,
    /// Longest time from arrival to answer (milliseconds).
    latency_ms_max: AtomicU64,
    /// Queries running now.
    inflight: AtomicU64,
    /// Queries waiting for a turn now.
    waiting: AtomicU64,
    /// Whether the bar store was last found usable.
    bars_source_ok: AtomicBool,
    /// Whether the instrument store was last found usable.
    instruments_source_ok: AtomicBool,
}

/// The two instrument master query kinds, for the counters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstrumentQueryKind {
    /// `cna_instrument_days`
    Days,
    /// `cna_instruments`
    Page,
}

impl InstrumentQueryKind {
    /// Label value: the query kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            InstrumentQueryKind::Days => "cna_instrument_days",
            InstrumentQueryKind::Page => "cna_instruments",
        }
    }
}

fn result_index(result: BarsResult) -> usize {
    BarsResult::ALL.iter().position(|r| *r == result).unwrap_or(0)
}

fn instruments_index(result: InstrumentsResult) -> usize {
    InstrumentsResult::ALL.iter().position(|r| *r == result).unwrap_or(0)
}

fn refusal_index(why: QueryRefusal) -> usize {
    QueryRefusal::ALL.iter().position(|r| *r == why).unwrap_or(0)
}

impl QueryMetrics {
    /// One bar query answered with `result` after `elapsed`.
    pub fn answered(&self, result: BarsResult, elapsed: Duration) {
        DataMetrics::inc(&self.bars[result_index(result)]);
        self.latency(elapsed);
    }

    /// One instrument master query of `kind` answered with `result` after `elapsed`.
    pub fn answered_instruments(&self, kind: InstrumentQueryKind, result: InstrumentsResult, elapsed: Duration) {
        DataMetrics::inc(&self.instrument_counters(kind)[instruments_index(result)]);
        self.latency(elapsed);
    }

    /// One fill query answered with `result` after `elapsed`.
    pub fn answered_fills(&self, result: FillsResult, elapsed: Duration) {
        DataMetrics::inc(&self.fills[result.as_u8() as usize % 4]);
        self.latency(elapsed);
    }

    /// Fill queries answered with `result`.
    pub fn fills_answered(&self, result: FillsResult) -> u64 {
        DataMetrics::get(&self.fills[result.as_u8() as usize % 4])
    }

    /// One fund days query answered with `result` after `elapsed`.
    pub fn answered_fund_days(&self, result: FundDaysResult, elapsed: Duration) {
        DataMetrics::inc(&self.fund_days[result.as_u8() as usize % 3]);
        self.latency(elapsed);
    }

    /// Fund days queries answered with `result`.
    pub fn fund_days_answered(&self, result: FundDaysResult) -> u64 {
        DataMetrics::get(&self.fund_days[result.as_u8() as usize % 3])
    }

    fn latency(&self, elapsed: Duration) {
        let ms = elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
        DataMetrics::add(&self.latency_ms_sum, ms);
        DataMetrics::inc(&self.latency_count);
        self.latency_ms_max.fetch_max(ms, Ordering::Relaxed);
    }

    fn instrument_counters(&self, kind: InstrumentQueryKind) -> &[AtomicU64; 6] {
        match kind {
            InstrumentQueryKind::Days => &self.instrument_days,
            InstrumentQueryKind::Page => &self.instruments,
        }
    }

    /// Instrument master queries of `kind` answered with `result`.
    pub fn instruments_answered(&self, kind: InstrumentQueryKind, result: InstrumentsResult) -> u64 {
        DataMetrics::get(&self.instrument_counters(kind)[instruments_index(result)])
    }

    /// One payload answered with an error reply.
    pub fn refused(&self, why: QueryRefusal) {
        DataMetrics::inc(&self.refused[refusal_index(why)]);
    }

    /// Bar queries answered with `result`.
    pub fn bars_answered(&self, result: BarsResult) -> u64 {
        DataMetrics::get(&self.bars[result_index(result)])
    }

    /// Error replies for `why`.
    pub fn refusals(&self, why: QueryRefusal) -> u64 {
        DataMetrics::get(&self.refused[refusal_index(why)])
    }

    /// A query started waiting for a turn.
    pub fn wait_begin(&self) {
        self.waiting.fetch_add(1, Ordering::Relaxed);
    }

    /// A query stopped waiting (it runs now, or it gave up).
    // `fetch_update` (named `try_update` in newer Rust) keeps the minimum supported Rust version.
    #[allow(deprecated)]
    pub fn wait_end(&self) {
        let _ = self
            .waiting
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)));
    }

    /// A query started running.
    pub fn run_begin(&self) {
        self.inflight.fetch_add(1, Ordering::Relaxed);
    }

    /// A query stopped running.
    // `fetch_update` (named `try_update` in newer Rust) keeps the minimum supported Rust version.
    #[allow(deprecated)]
    pub fn run_end(&self) {
        let _ = self
            .inflight
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| Some(n.saturating_sub(1)));
    }

    /// Queries running now.
    pub fn inflight(&self) -> u64 {
        DataMetrics::get(&self.inflight)
    }

    /// Queries waiting for a turn now.
    pub fn waiting(&self) -> u64 {
        DataMetrics::get(&self.waiting)
    }

    /// Record whether the bar store is usable.
    pub fn set_bars_source_ok(&self, ok: bool) {
        self.bars_source_ok.store(ok, Ordering::Relaxed);
    }

    /// Whether the bar store was last found usable.
    pub fn bars_source_ok(&self) -> bool {
        self.bars_source_ok.load(Ordering::Relaxed)
    }

    /// Record whether the instrument store is usable.
    pub fn set_instruments_source_ok(&self, ok: bool) {
        self.instruments_source_ok.store(ok, Ordering::Relaxed);
    }

    /// Whether the instrument store was last found usable.
    pub fn instruments_source_ok(&self) -> bool {
        self.instruments_source_ok.load(Ordering::Relaxed)
    }

    /// The results a data service answers `kind` with (`rate_limited` is the gateway's own).
    fn instrument_results(kind: InstrumentQueryKind) -> impl Iterator<Item = InstrumentsResult> {
        InstrumentsResult::ALL.into_iter().filter(move |r| {
            *r != InstrumentsResult::RateLimited
                && (kind == InstrumentQueryKind::Page
                    || matches!(r, InstrumentsResult::Ok | InstrumentsResult::Unavailable))
        })
    }

    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "# TYPE kunlun_data_query_total counter");
        for r in BarsResult::ALL {
            if r == BarsResult::RateLimited {
                continue;
            }
            let _ = writeln!(
                out,
                "kunlun_data_query_total{{kind=\"cna_bars\",result=\"{}\"}} {}",
                r.as_str(),
                self.bars_answered(r)
            );
        }
        for kind in [InstrumentQueryKind::Days, InstrumentQueryKind::Page] {
            for r in Self::instrument_results(kind) {
                let _ = writeln!(
                    out,
                    "kunlun_data_query_total{{kind=\"{}\",result=\"{}\"}} {}",
                    kind.as_str(),
                    r.as_str(),
                    self.instruments_answered(kind, r)
                );
            }
        }
        for r in FillsResult::ALL.into_iter().filter(|r| *r != FillsResult::RateLimited) {
            let _ = writeln!(
                out,
                "kunlun_data_query_total{{kind=\"cna_fills\",result=\"{}\"}} {}",
                r.as_str(),
                self.fills_answered(r)
            );
        }
        for r in FundDaysResult::ALL {
            let _ = writeln!(
                out,
                "kunlun_data_query_total{{kind=\"position_fund_days\",result=\"{}\"}} {}",
                r.as_str(),
                self.fund_days_answered(r)
            );
        }
        let _ = writeln!(out, "# TYPE kunlun_data_query_refused_total counter");
        for why in QueryRefusal::ALL {
            let _ = writeln!(
                out,
                "kunlun_data_query_refused_total{{reason=\"{}\"}} {}",
                why.as_str(),
                self.refusals(why)
            );
        }
        let _ = writeln!(out, "# TYPE kunlun_data_query_latency_ms_sum counter");
        let _ = writeln!(
            out,
            "kunlun_data_query_latency_ms_sum {}",
            DataMetrics::get(&self.latency_ms_sum)
        );
        let _ = writeln!(out, "# TYPE kunlun_data_query_latency_ms_count counter");
        let _ = writeln!(
            out,
            "kunlun_data_query_latency_ms_count {}",
            DataMetrics::get(&self.latency_count)
        );
        for (name, v) in [
            ("query_latency_ms_max", DataMetrics::get(&self.latency_ms_max)),
            ("query_inflight", self.inflight()),
            ("query_waiting", self.waiting()),
            ("bars_source_ok", u64::from(self.bars_source_ok())),
            ("instruments_source_ok", u64::from(self.instruments_source_ok())),
        ] {
            let _ = writeln!(out, "# TYPE kunlun_data_{name} gauge");
            let _ = writeln!(out, "kunlun_data_{name} {v}");
        }
    }

    /// Query part of [`DataMetrics::summary`].
    pub fn summary(&self) -> String {
        let bars = BarsResult::ALL
            .iter()
            .filter(|r| **r != BarsResult::RateLimited)
            .map(|r| format!("{}:{}", r.as_str(), self.bars_answered(*r)))
            .collect::<Vec<_>>()
            .join(",");
        let refused: u64 = QueryRefusal::ALL.iter().map(|w| self.refusals(*w)).sum();
        let count = DataMetrics::get(&self.latency_count);
        let avg = DataMetrics::get(&self.latency_ms_sum).checked_div(count).unwrap_or(0);
        let instruments = Self::instrument_results(InstrumentQueryKind::Page)
            .map(|r| {
                format!(
                    "{}:{}",
                    r.as_str(),
                    self.instruments_answered(InstrumentQueryKind::Page, r)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        let days: u64 = Self::instrument_results(InstrumentQueryKind::Days)
            .map(|r| self.instruments_answered(InstrumentQueryKind::Days, r))
            .sum();
        format!(
            "q.bars=[{bars}] q.refused={refused} q.inflight={} q.waiting={} q.avg.ms={avg} q.max.ms={} bars.source.ok={} q.instruments=[{instruments}] q.instrument.days={days} instruments.source.ok={}",
            self.inflight(),
            self.waiting(),
            DataMetrics::get(&self.latency_ms_max),
            u8::from(self.bars_source_ok()),
            u8::from(self.instruments_source_ok())
        )
    }
}

/// Data service counters.
#[derive(Debug, Default)]
pub struct DataMetrics {
    /// Connection attempts, including reconnects.
    pub db_connect_attempts: AtomicU64,
    /// Failed connection attempts.
    pub db_connect_failures: AtomicU64,
    /// Health checks run while connected.
    pub db_health_checks: AtomicU64,
    /// Failed health checks.
    pub db_health_check_failures: AtomicU64,
    /// Transitions from ready to disconnected.
    pub db_disconnects: AtomicU64,
    /// Migration runs or checks completed successfully.
    pub db_migration_checks: AtomicU64,
    /// K11 payloads from allowed sources.
    pub ingest_payloads: AtomicU64,
    /// K11 payloads from sources outside `[ingest] allowed_peers`.
    pub ingest_rejected_peer: AtomicU64,
    /// Log events and audit records decoded.
    pub ingest_received: AtomicU64,
    /// Log rows whose text or context was cut.
    pub ingest_truncated: AtomicU64,
    /// K11 payloads acknowledged.
    pub ingest_committed: AtomicU64,
    /// Log rows stored.
    pub log_inserted: AtomicU64,
    /// Log rows skipped as duplicates.
    pub log_duplicates: AtomicU64,
    /// Audit rows stored.
    pub audit_inserted: AtomicU64,
    /// Audit rows skipped as duplicates.
    pub audit_duplicates: AtomicU64,
    /// Dead-letter records written.
    pub dead_letter: AtomicU64,
    /// Dead-letter records that could not be written.
    pub dead_letter_write_failed: AtomicU64,
    /// Batches stored.
    pub writer_batches: AtomicU64,
    /// Total batch time in microseconds.
    pub writer_batch_us: AtomicU64,
    /// Longest batch time in microseconds.
    pub writer_batch_us_max: AtomicU64,
    /// Failed store attempts that were retried.
    pub writer_retries: AtomicU64,
    /// Store calls rejected by the database.
    pub writer_rejections: AtomicU64,
    /// Batches written to the spool.
    pub spool_batches: AtomicU64,
    /// Rows written to the spool.
    pub spool_rows: AtomicU64,
    /// Bytes written to the spool.
    pub spool_bytes_written: AtomicU64,
    /// Batches refused because the spool is full.
    pub spool_full: AtomicU64,
    /// Spool appends that failed.
    pub spool_write_failures: AtomicU64,
    /// Rows committed by the replayer.
    pub spool_replayed_rows: AtomicU64,
    /// Spool files the replayer finished.
    pub spool_replayed_files: AtomicU64,
    /// Failed replay attempts that were retried.
    pub spool_replay_retries: AtomicU64,
    /// Torn spool lines skipped.
    pub spool_torn_lines: AtomicU64,
    /// Spool lines that did not parse.
    pub spool_corrupt_lines: AtomicU64,
    /// Spool files without a valid header (or unreadable) moved aside.
    pub spool_corrupt_files: AtomicU64,
    /// Retention passes.
    pub retention_runs: AtomicU64,
    /// Passes whose row purge was skipped or cut short because the database was not ready.
    pub retention_skipped: AtomicU64,
    /// Passes ended by a failure.
    pub retention_failures: AtomicU64,
    /// `log_event` rows deleted by retention.
    pub retention_log_purged: AtomicU64,
    /// `audit_event` rows deleted by retention.
    pub retention_audit_purged: AtomicU64,
    /// Purge statements run.
    pub retention_purge_batches: AtomicU64,
    /// Longest purge statement in microseconds.
    pub retention_purge_batch_us_max: AtomicU64,
    /// Passes that gave free SQLite pages back.
    pub retention_vacuum_runs: AtomicU64,
    /// Free SQLite pages given back.
    pub retention_vacuum_pages: AtomicU64,
    /// Dead-letter directories and spool leftovers removed.
    pub retention_files_removed: AtomicU64,
    /// `position_pnl_history` rows deleted by retention.
    pub retention_position_history_purged: AtomicU64,
    /// K17 payloads decoded.
    pub position_payloads: AtomicU64,
    /// Position records decoded.
    pub position_received: AtomicU64,
    /// Position rows stored, per table in the order of [`TABLES`].
    pub position_inserted: [AtomicU64; TABLES.len()],
    /// Position rows skipped as already stored or not newer, per table in the order of [`TABLES`].
    pub position_duplicates: [AtomicU64; TABLES.len()],
    /// Dead-letter records of position input.
    pub position_dead_letter: AtomicU64,
    /// Data queries.
    pub query: QueryMetrics,
    /// The system store (see [`SystemStoreMetrics`]).
    pub system_store: SystemStoreMetrics,
    dead_letter_by_reason: Mutex<BTreeMap<String, u64>>,
}

impl DataMetrics {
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

    /// Record one dead-letter record, including its reason bucket.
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

    /// Record one stored batch and the time it took.
    pub fn record_batch(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u128::from(u64::MAX)) as u64;
        Self::inc(&self.writer_batches);
        Self::add(&self.writer_batch_us, us);
        self.writer_batch_us_max.fetch_max(us, Ordering::Relaxed);
    }

    /// Add the outcome of each position table (in the order of [`TABLES`]).
    pub fn record_position_outcomes(&self, outcomes: &[InsertOutcome; TABLES.len()]) {
        for (i, o) in outcomes.iter().enumerate() {
            Self::add(&self.position_inserted[i], o.inserted);
            Self::add(&self.position_duplicates[i], o.duplicates);
        }
    }

    /// Position rows stored and skipped, every table together.
    pub fn position_totals(&self) -> (u64, u64) {
        let sum = |a: &[AtomicU64; TABLES.len()]| a.iter().map(Self::get).sum();
        (sum(&self.position_inserted), sum(&self.position_duplicates))
    }

    /// Stored and skipped position rows by table name.
    pub fn position_by_table(&self) -> Vec<(&'static str, u64, u64)> {
        TABLES
            .iter()
            .enumerate()
            .map(|(i, t)| {
                (
                    *t,
                    Self::get(&self.position_inserted[i]),
                    Self::get(&self.position_duplicates[i]),
                )
            })
            .collect()
    }

    /// Record one purge statement and the time it took.
    pub fn record_purge_batch(&self, elapsed: Duration) {
        let us = elapsed.as_micros().min(u128::from(u64::MAX)) as u64;
        Self::inc(&self.retention_purge_batches);
        self.retention_purge_batch_us_max.fetch_max(us, Ordering::Relaxed);
    }

    fn counters(&self) -> [(&'static str, &AtomicU64); 45] {
        [
            ("db_connect_attempts_total", &self.db_connect_attempts),
            ("db_connect_failures_total", &self.db_connect_failures),
            ("db_health_checks_total", &self.db_health_checks),
            ("db_health_check_failures_total", &self.db_health_check_failures),
            ("db_disconnects_total", &self.db_disconnects),
            ("db_migration_checks_total", &self.db_migration_checks),
            ("ingest_payloads_total", &self.ingest_payloads),
            ("ingest_rejected_peer_total", &self.ingest_rejected_peer),
            ("ingest_received_total", &self.ingest_received),
            ("ingest_truncated_total", &self.ingest_truncated),
            ("ingest_committed_total", &self.ingest_committed),
            ("log_inserted_total", &self.log_inserted),
            ("log_duplicates_total", &self.log_duplicates),
            ("audit_inserted_total", &self.audit_inserted),
            ("audit_duplicates_total", &self.audit_duplicates),
            ("dead_letter_total", &self.dead_letter),
            ("dead_letter_write_failed_total", &self.dead_letter_write_failed),
            ("writer_batches_total", &self.writer_batches),
            ("writer_batch_duration_us_total", &self.writer_batch_us),
            ("writer_retries_total", &self.writer_retries),
            ("writer_rejections_total", &self.writer_rejections),
            ("spool_batches_total", &self.spool_batches),
            ("spool_rows_total", &self.spool_rows),
            ("spool_bytes_written_total", &self.spool_bytes_written),
            ("spool_full_total", &self.spool_full),
            ("spool_write_failures_total", &self.spool_write_failures),
            ("spool_replayed_rows_total", &self.spool_replayed_rows),
            ("spool_replayed_files_total", &self.spool_replayed_files),
            ("spool_replay_retries_total", &self.spool_replay_retries),
            ("spool_torn_lines_total", &self.spool_torn_lines),
            ("spool_corrupt_lines_total", &self.spool_corrupt_lines),
            ("spool_corrupt_files_total", &self.spool_corrupt_files),
            ("retention_runs_total", &self.retention_runs),
            ("retention_skipped_total", &self.retention_skipped),
            ("retention_failures_total", &self.retention_failures),
            ("retention_log_purged_total", &self.retention_log_purged),
            ("retention_audit_purged_total", &self.retention_audit_purged),
            ("retention_purge_batches_total", &self.retention_purge_batches),
            ("retention_vacuum_runs_total", &self.retention_vacuum_runs),
            ("retention_vacuum_pages_total", &self.retention_vacuum_pages),
            ("retention_files_removed_total", &self.retention_files_removed),
            (
                "retention_position_history_purged_total",
                &self.retention_position_history_purged,
            ),
            ("position_payloads_total", &self.position_payloads),
            ("position_received_total", &self.position_received),
            ("position_dead_letter_total", &self.position_dead_letter),
        ]
    }

    /// Prometheus text format with `gauges` sampled by the caller.
    pub fn render(&self, gauges: &[(&str, i64)]) -> String {
        let mut out = String::with_capacity(4096);
        for (name, c) in self.counters() {
            let _ = writeln!(out, "# TYPE kunlun_data_{name} counter");
            let _ = writeln!(out, "kunlun_data_{name} {}", Self::get(c));
        }
        let (inserted, duplicates) = self.position_totals();
        let _ = writeln!(out, "# TYPE kunlun_data_position_inserted_total counter");
        let _ = writeln!(out, "kunlun_data_position_inserted_total {inserted}");
        let _ = writeln!(out, "# TYPE kunlun_data_position_duplicates_total counter");
        let _ = writeln!(out, "kunlun_data_position_duplicates_total {duplicates}");
        let tables = self.position_by_table();
        let _ = writeln!(out, "# TYPE kunlun_data_position_table_inserted_total counter");
        for (t, n, _) in &tables {
            let _ = writeln!(out, "kunlun_data_position_table_inserted_total{{table=\"{t}\"}} {n}");
        }
        let _ = writeln!(out, "# TYPE kunlun_data_position_table_duplicates_total counter");
        for (t, _, n) in &tables {
            let _ = writeln!(out, "kunlun_data_position_table_duplicates_total{{table=\"{t}\"}} {n}");
        }
        let _ = writeln!(out, "# TYPE kunlun_data_writer_batch_duration_us_max gauge");
        let _ = writeln!(
            out,
            "kunlun_data_writer_batch_duration_us_max {}",
            Self::get(&self.writer_batch_us_max)
        );
        let _ = writeln!(out, "# TYPE kunlun_data_retention_purge_batch_us_max gauge");
        let _ = writeln!(
            out,
            "kunlun_data_retention_purge_batch_us_max {}",
            Self::get(&self.retention_purge_batch_us_max)
        );
        for (name, v) in gauges {
            let _ = writeln!(out, "# TYPE kunlun_data_{name} gauge");
            let _ = writeln!(out, "kunlun_data_{name} {v}");
        }
        let _ = writeln!(out, "# TYPE kunlun_data_dead_letter_reason_total counter");
        for (reason, n) in self.dead_letter_by_reason() {
            let _ = writeln!(out, "kunlun_data_dead_letter_reason_total{{reason=\"{reason}\"}} {n}");
        }
        self.query.render(&mut out);
        self.system_store.render(&mut out);
        out
    }

    /// Intake part of [`Self::summary`].
    pub fn ingest_summary(&self) -> String {
        format!(
            "in.payloads={} in.rej.peer={} in.recv={} in.trunc={} in.commit={}",
            Self::get(&self.ingest_payloads),
            Self::get(&self.ingest_rejected_peer),
            Self::get(&self.ingest_received),
            Self::get(&self.ingest_truncated),
            Self::get(&self.ingest_committed)
        )
    }

    /// Writer part of [`Self::summary`].
    pub fn writer_summary(&self) -> String {
        let reasons = self
            .dead_letter_by_reason()
            .into_iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(",");
        let batches = Self::get(&self.writer_batches);
        let avg_us = Self::get(&self.writer_batch_us).checked_div(batches).unwrap_or(0);
        format!(
            "log.ins={} log.dup={} audit.ins={} audit.dup={} dl={} dl.reasons=[{reasons}] dl.write.fail={} wr.batches={batches} wr.avg.us={avg_us} wr.max.us={} wr.retries={} wr.rejections={}",
            Self::get(&self.log_inserted),
            Self::get(&self.log_duplicates),
            Self::get(&self.audit_inserted),
            Self::get(&self.audit_duplicates),
            Self::get(&self.dead_letter),
            Self::get(&self.dead_letter_write_failed),
            Self::get(&self.writer_batch_us_max),
            Self::get(&self.writer_retries),
            Self::get(&self.writer_rejections)
        )
    }

    /// Position part of [`Self::summary`].
    pub fn position_summary(&self) -> String {
        let (inserted, duplicates) = self.position_totals();
        format!(
            "pos.payloads={} pos.recv={} pos.ins={inserted} pos.dup={duplicates} pos.dl={}",
            Self::get(&self.position_payloads),
            Self::get(&self.position_received),
            Self::get(&self.position_dead_letter)
        )
    }

    /// Spool and replay part of [`Self::summary`].
    pub fn replay_summary(&self) -> String {
        format!(
            "sp.batches={} sp.rows={} sp.full={} sp.write.fail={} rp.rows={} rp.files={} rp.retries={} sp.torn={} sp.corrupt.lines={} sp.corrupt.files={}",
            Self::get(&self.spool_batches),
            Self::get(&self.spool_rows),
            Self::get(&self.spool_full),
            Self::get(&self.spool_write_failures),
            Self::get(&self.spool_replayed_rows),
            Self::get(&self.spool_replayed_files),
            Self::get(&self.spool_replay_retries),
            Self::get(&self.spool_torn_lines),
            Self::get(&self.spool_corrupt_lines),
            Self::get(&self.spool_corrupt_files)
        )
    }

    /// Retention part of [`Self::summary`].
    pub fn retention_summary(&self) -> String {
        format!(
            "rt.runs={} rt.skipped={} rt.fail={} rt.log={} rt.audit={} rt.pos.history={} rt.batches={} rt.batch.max.us={} rt.vacuum={} rt.vacuum.pages={} rt.files={}",
            Self::get(&self.retention_runs),
            Self::get(&self.retention_skipped),
            Self::get(&self.retention_failures),
            Self::get(&self.retention_log_purged),
            Self::get(&self.retention_audit_purged),
            Self::get(&self.retention_position_history_purged),
            Self::get(&self.retention_purge_batches),
            Self::get(&self.retention_purge_batch_us_max),
            Self::get(&self.retention_vacuum_runs),
            Self::get(&self.retention_vacuum_pages),
            Self::get(&self.retention_files_removed)
        )
    }

    /// One-line `key=value` summary for periodic logs.
    pub fn summary(&self) -> String {
        format!(
            "db.connect={} db.connect.fail={} db.health={} db.health.fail={} db.disconnects={} db.migration.checks={} {} {} {} {} {} {} {}",
            Self::get(&self.db_connect_attempts),
            Self::get(&self.db_connect_failures),
            Self::get(&self.db_health_checks),
            Self::get(&self.db_health_check_failures),
            Self::get(&self.db_disconnects),
            Self::get(&self.db_migration_checks),
            self.ingest_summary(),
            self.writer_summary(),
            self.position_summary(),
            self.replay_summary(),
            self.retention_summary(),
            self.query.summary(),
            self.system_store.summary()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_includes_counters_and_gauges() {
        let m = DataMetrics::default();
        DataMetrics::inc(&m.db_connect_attempts);
        DataMetrics::inc(&m.db_connect_attempts);
        DataMetrics::inc(&m.db_connect_failures);
        let text = m.render(&[("db_ready", 0), ("db_migration_version", -1)]);
        assert!(text.contains("# TYPE kunlun_data_db_connect_attempts_total counter"));
        assert!(text.contains("kunlun_data_db_connect_attempts_total 2"));
        assert!(text.contains("kunlun_data_db_connect_failures_total 1"));
        assert!(text.contains("# TYPE kunlun_data_db_ready gauge"));
        assert!(text.contains("kunlun_data_db_ready 0"));
        assert!(text.contains("kunlun_data_db_migration_version -1"));
        assert!(m.summary().contains("db.connect=2 db.connect.fail=1"));
    }

    #[test]
    fn intake_and_writer_counters_render() {
        let m = DataMetrics::default();
        DataMetrics::add(&m.ingest_received, 500);
        DataMetrics::add(&m.ingest_received, 0);
        DataMetrics::add(&m.log_inserted, 490);
        DataMetrics::add(&m.log_duplicates, 10);
        DataMetrics::inc(&m.ingest_truncated);
        m.record_dead_letter("bad_json");
        m.record_dead_letter("bad_json");
        m.record_dead_letter("db_rejected");
        m.record_batch(Duration::from_micros(300));
        m.record_batch(Duration::from_micros(100));
        let text = m.render(&[("writer_queue_rows", 7)]);
        for line in [
            "kunlun_data_ingest_received_total 500",
            "kunlun_data_log_inserted_total 490",
            "kunlun_data_log_duplicates_total 10",
            "kunlun_data_ingest_truncated_total 1",
            "kunlun_data_dead_letter_total 3",
            "kunlun_data_dead_letter_reason_total{reason=\"bad_json\"} 2",
            "kunlun_data_dead_letter_reason_total{reason=\"db_rejected\"} 1",
            "kunlun_data_writer_batches_total 2",
            "kunlun_data_writer_batch_duration_us_total 400",
            "kunlun_data_writer_batch_duration_us_max 300",
            "kunlun_data_writer_queue_rows 7",
        ] {
            assert!(text.contains(line), "missing {line}:\n{text}");
        }
        let summary = m.summary();
        assert!(summary.contains("in.recv=500"), "{summary}");
        assert!(summary.contains("dl.reasons=[bad_json:2,db_rejected:1]"), "{summary}");
        assert!(summary.contains("wr.avg.us=200 wr.max.us=300"), "{summary}");
    }

    #[test]
    fn spool_and_retention_counters_render() {
        let m = DataMetrics::default();
        DataMetrics::add(&m.spool_rows, 1_200);
        DataMetrics::inc(&m.spool_full);
        DataMetrics::add(&m.spool_replayed_rows, 1_200);
        DataMetrics::add(&m.retention_log_purged, 30_000);
        m.record_purge_batch(Duration::from_micros(900));
        m.record_purge_batch(Duration::from_micros(400));
        DataMetrics::inc(&m.retention_vacuum_runs);
        let text = m.render(&[("spool_bytes", 4_096)]);
        for line in [
            "kunlun_data_spool_rows_total 1200",
            "kunlun_data_spool_full_total 1",
            "kunlun_data_spool_replayed_rows_total 1200",
            "kunlun_data_spool_torn_lines_total 0",
            "kunlun_data_retention_log_purged_total 30000",
            "kunlun_data_retention_audit_purged_total 0",
            "kunlun_data_retention_purge_batches_total 2",
            "kunlun_data_retention_purge_batch_us_max 900",
            "kunlun_data_retention_vacuum_runs_total 1",
            "kunlun_data_spool_bytes 4096",
        ] {
            assert!(text.contains(line), "missing {line}:\n{text}");
        }
        let summary = m.summary();
        assert!(summary.contains("sp.rows=1200 sp.full=1"), "{summary}");
        assert!(
            summary.contains("rt.log=30000 rt.audit=0 rt.pos.history=0 rt.batches=2 rt.batch.max.us=900"),
            "{summary}"
        );
    }

    #[test]
    fn query_counters_render_by_result_and_reason() {
        let m = DataMetrics::default();
        m.query.answered(BarsResult::Ok, Duration::from_millis(12));
        m.query.answered(BarsResult::Ok, Duration::from_millis(4));
        m.query.answered(BarsResult::Unavailable, Duration::from_millis(30));
        m.query.refused(QueryRefusal::PeerNotAllowed);
        m.query.run_begin();
        m.query.wait_begin();
        m.query.wait_end();
        m.query.wait_end();
        m.query.set_bars_source_ok(true);
        let text = m.render(&[]);
        for line in [
            "kunlun_data_query_total{kind=\"cna_bars\",result=\"ok\"} 2",
            "kunlun_data_query_total{kind=\"cna_bars\",result=\"unavailable\"} 1",
            "kunlun_data_query_total{kind=\"cna_bars\",result=\"invalid_range\"} 0",
            "kunlun_data_query_refused_total{reason=\"peer_not_allowed\"} 1",
            "kunlun_data_query_refused_total{reason=\"malformed\"} 0",
            "kunlun_data_query_latency_ms_sum 46",
            "kunlun_data_query_latency_ms_count 3",
            "kunlun_data_query_latency_ms_max 30",
            "kunlun_data_query_inflight 1",
            "kunlun_data_query_waiting 0",
            "kunlun_data_bars_source_ok 1",
        ] {
            assert!(text.contains(line), "missing {line}:\n{text}");
        }
        assert!(!text.contains("rate_limited"), "the gateway alone limits the rate");
        let summary = m.summary();
        assert!(
            summary.contains(
                "q.bars=[ok:2,unknown_symbol:0,unsupported_period:0,invalid_range:0,unavailable:1] q.refused=1 q.inflight=1 q.waiting=0 q.avg.ms=15 q.max.ms=30 bars.source.ok=1"
            ),
            "{summary}"
        );
    }

    #[test]
    fn instrument_queries_count_by_kind_and_result() {
        let m = DataMetrics::default();
        m.query.answered_instruments(
            InstrumentQueryKind::Days,
            InstrumentsResult::Ok,
            Duration::from_millis(2),
        );
        m.query.answered_instruments(
            InstrumentQueryKind::Page,
            InstrumentsResult::Ok,
            Duration::from_millis(4),
        );
        m.query.answered_instruments(
            InstrumentQueryKind::Page,
            InstrumentsResult::Changed,
            Duration::from_millis(6),
        );
        m.query.set_instruments_source_ok(true);
        let text = m.render(&[]);
        for line in [
            "kunlun_data_query_total{kind=\"cna_instrument_days\",result=\"ok\"} 1",
            "kunlun_data_query_total{kind=\"cna_instrument_days\",result=\"unavailable\"} 0",
            "kunlun_data_query_total{kind=\"cna_instruments\",result=\"ok\"} 1",
            "kunlun_data_query_total{kind=\"cna_instruments\",result=\"changed\"} 1",
            "kunlun_data_query_total{kind=\"cna_instruments\",result=\"not_found\"} 0",
            "kunlun_data_query_total{kind=\"cna_instruments\",result=\"invalid\"} 0",
            "kunlun_data_query_latency_ms_count 3",
            "kunlun_data_instruments_source_ok 1",
        ] {
            assert!(text.contains(line), "missing {line}:\n{text}");
        }
        assert!(
            !text.contains("kind=\"cna_instrument_days\",result=\"changed\""),
            "the days answer ok or unavailable only"
        );
        assert!(!text.contains("rate_limited"));
        let summary = m.summary();
        assert!(
            summary.contains("q.instruments=[ok:1,unavailable:0,not_found:0,changed:1,invalid:0] q.instrument.days=1 instruments.source.ok=1"),
            "{summary}"
        );
    }

    #[test]
    fn position_counters_render_per_table_and_in_total() {
        let m = DataMetrics::default();
        DataMetrics::inc(&m.position_payloads);
        DataMetrics::add(&m.position_received, 7);
        DataMetrics::inc(&m.position_dead_letter);
        let mut outcomes = [InsertOutcome::default(); TABLES.len()];
        outcomes[0] = InsertOutcome {
            inserted: 3,
            duplicates: 1,
        };
        outcomes[2] = InsertOutcome {
            inserted: 2,
            duplicates: 4,
        };
        m.record_position_outcomes(&outcomes);
        m.record_position_outcomes(&outcomes);
        assert_eq!(m.position_totals(), (10, 10));
        let text = m.render(&[]);
        for line in [
            "kunlun_data_position_payloads_total 1",
            "kunlun_data_position_received_total 7",
            "kunlun_data_position_dead_letter_total 1",
            "kunlun_data_position_inserted_total 10",
            "kunlun_data_position_duplicates_total 10",
            "kunlun_data_position_table_inserted_total{table=\"position_fill\"} 6",
            "kunlun_data_position_table_duplicates_total{table=\"position_pnl\"} 8",
            "kunlun_data_position_table_inserted_total{table=\"position_lot_eod\"} 0",
            "kunlun_data_position_table_duplicates_total{table=\"position_target_event\"} 0",
        ] {
            assert!(text.contains(line), "missing {line}:\n{text}");
        }
        assert!(
            m.summary()
                .contains("pos.payloads=1 pos.recv=7 pos.ins=10 pos.dup=10 pos.dl=1"),
            "{}",
            m.summary()
        );
    }
}
