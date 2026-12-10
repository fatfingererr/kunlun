//! Runtime counters and `/metrics` output in Prometheus text format (`kunlun_quote_*`).
//!
//! Plain counters are `AtomicU64` values updated with `fetch_add(Relaxed)`; counters with
//! labels use a small lock (a handful of label values each). Gauges (active symbols, the
//! breaker, subscriptions per subscriber, ...) are sampled by the caller at output time and
//! passed to [`QuoteMetrics::render`]. [`QuoteMetrics::summary`] formats the periodic log line.
//!
//! | Counter | Meaning |
//! |---|---|
//! | `fetch_total{market,outcome}` | Source requests by outcome: `ok`, `unknown`, `empty`, `anomaly`, `blocked` (history requests and every source of the chain included) |
//! | `source_fetch_total{market,source,outcome}` | The same per source (`tencent`, `eastmoney`, `sina`, `file`, ...) |
//! | `fallback_total{market,reason}` | Requests a fallback source took, each once however many fallbacks it reached: `primary_failed` (the primary's answer failed) or `primary_paused` (the primary's breaker was open) |
//! | `source_switch_total{market,to}` | Changes of the active source (the first of the chain whose breaker lets a request): to a later source when the ones before it pause, back when one of them takes requests again (`to` = the source's name) |
//! | `history_total{market,outcome}` | History fetches of newly active symbols: `covered` (the store held the window; no request), or the request's outcome |
//! | `history_bars_total` | Bars history fetches wrote to the store (new or revised) |
//! | `revise_bars_total{market,outcome}` | Bars the after-close revision changed: `changed` (other values), `relabeled` (the same values under the exchange's name), `inserted` |
//! | `revise_runs_total{market,state}` | Days the after-close revision finished: `done`, or `failed` (given up) |
//! | `fetch_latency_ms_sum` / `fetch_latency_ms_count` | Total duration and number of source requests |
//! | `http_status_total{code}` | HTTP statuses answered by the source |
//! | `round_overrun_total` | Regular rounds skipped because the previous round was still running |
//! | `rounds_total{kind}` | Rounds finished: `regular`, `break_sweep`, `close_sweep` |
//! | `bars_new_total` / `bars_changed_total` | Bars seen for the first time / bars whose content or completion changed |
//! | `final_bar_revised_total` | Complete bars whose content changed afterwards |
//! | `bars_rejected_total{reason}` | Source bars dropped by the checks: `price`, `ohlc`, `time` |
//! | `price_scale_mismatch_total` | Bars with a price finer than the instrument's scale |
//! | `breaker_trips_total` | Times a source breaker opened (any source of the chain) |
//! | `controls_total{op}` | Control requests answered: `sync`, `add`, `remove`, `list`, `invalid` |
//! | `controls_refused_total` | Control requests refused as a whole (subscriber not allowed, malformed) |
//! | `sync_removed_total{subscriber}` | Symbols unsubscribed because a `sync` left them out |
//! | `queries_total` | `0x14` queries answered |
//! | `admin_queries_total{outcome}` | `0x1A` admin queries answered: `ok`, or the error code (`invalid`, `disabled`, `not_allowed`, `unknown_kind`) |
//! | `rejected_peer_total` | Payloads from sources outside `[listener] allowed_peers` |
//! | `push_total{subscriber}` | Batches pushed |
//! | `push_dropped_total` | Batches dropped (queue full, or the session lost its connection) |
//! | `catch_up_bars_total` | Bars sent in control answers |
//! | `admin_removed_total` | Subscriptions removed through the administration interface |
//! | `db_writes_total{kind,target}` | Store writes done: kind `subscriptions`, `subscriber`, `bars`, `fetch_log`, `calendar` (a row of the trading calendar), `purge`; target `primary` or `buffer` |
//! | `db_write_errors_total{class}` | Failed store write attempts: `transient` (retried) or `permanent` (given up) |
//! | `db_dropped_total{kind}` | Store writes given up: queue full, refused for good, or fetch-log rows over the buffer limit |
//! | `db_replayed_rows_total` | Buffer rows copied to MySQL |
//! | `db_connect_attempts_total`, `db_connect_failures_total`, `db_health_checks_total`, `db_health_check_failures_total`, `db_disconnects_total`, `db_migration_checks_total` | MySQL connection supervisor |
//! | `calendar_fetch_total{kind,outcome}` | Requests of the trading calendar to the exchange sites: kind `sse_list`, `sse_notice`, `szse_month`; outcome `ok`, `unchanged`, `parse_failed`, `http_error`, `timeout` |
//! | `instrument_fetch_total{source,result}` | Attempts of the instrument master: `published` (source of the rows) or `failed` (the primary source) |
//! | `instrument_requests_total{source,outcome}` | Requests of the instrument master's sources (pages and the ex-dividend list): `ok`, `anomaly`, `blocked` |
//! | `instrument_fallback_total{to}` | Attempts the fallback source took over |
//! | `instrument_gave_up_total{step}` | Days whose `preopen` version or `confirm`ation gave up at the deadline |
//! | `instrument_industries_total{source,result}` | Readings of the industries: `read` or `failed` |
//! | `instrument_row_change_total` | Versions whose row count is further from the previous ready day's than `max_change_pct` |
//!
//! Gauges (sampled): `ready`, `active_symbols{market}`, `effective_cycle_s{market}`,
//! `breaker_open{market}` (the primary source's breaker), `fallback_active{market}` (with
//! fallbacks: 1 while a fallback is the active source), `clock_skew_ms{market}` (the primary
//! source's clock), `source_breaker_open{market,source}` and `source_clock_skew_ms{market,source}`
//! (every source of the chain), `symbol_stale{market}`, `history_pending{market}`,
//! `subscriptions{subscriber}`, `subscriber_online{subscriber}`,
//! `orphan_subscriptions{subscriber}`, `db_mode{mode}` (1 for the current store mode: `sqlite`,
//! `mysql`, `buffer`, `replay`), `db_buffer_rows`, `db_queue_ops`.
//!
//! Gauges of the trading calendar (with `[calendar] enabled = true`):
//!
//! | Gauge | Meaning |
//! |---|---|
//! | `calendar_version` | Version of the effective calendar |
//! | `calendar_year_applied{year}` | 1 when the year has an applied version; last year, this year, next year and every year with a version |
//! | `calendar_next_year_applied` | 1 when next year has an applied version |
//! | `calendar_pending` | Versions with the status `pending` |
//! | `calendar_alerts{level}` | Calendar alerts in force at `warn` and at `error` |
//!
//! Gauges of the instrument master (with `[markets.cna.instruments] enabled = true`):
//!
//! | Gauge | Meaning |
//! |---|---|
//! | `instrument_enabled` | 1 |
//! | `instrument_breaker_open` | 1 while the primary source's breaker is open or half-open |
//! | `instrument_day_status` | Status code of today's header (1 pending, 2 ready, 3 failed, 4 non_trading) |
//! | `instrument_attempts` | Attempts of today |
//! | `instrument_rows{board}` | Rows of today's version per collected board |
//! | `instrument_computed_rows` | Rows of today's version whose limits kunlun computed |
//! | `instrument_mismatch` | Differences the last confirmation of today found |
//! | `instrument_name_outside_gb2312` | Rows of today's version whose name has a character outside GB2312 |
//! | `instrument_last_publish_us` | Publication of today's version (UTC microseconds) |

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use kunlun_db::pool::{DbCounters, DbObserver};

/// A counter with labels, kept by its rendered label set (`market="cna",outcome="ok"`).
#[derive(Debug, Default)]
pub struct Labeled {
    values: Mutex<BTreeMap<String, u64>>,
}

impl Labeled {
    /// Add `n` to the counter of `labels`.
    pub fn add(&self, labels: &[(&str, &str)], n: u64) {
        let key = render_labels(labels);
        if let Ok(mut g) = self.values.lock() {
            *g.entry(key).or_insert(0) += n;
        }
    }

    /// Add one to the counter of `labels`.
    pub fn inc(&self, labels: &[(&str, &str)]) {
        self.add(labels, 1);
    }

    /// Value of `labels`.
    pub fn get(&self, labels: &[(&str, &str)]) -> u64 {
        let key = render_labels(labels);
        self.values.lock().ok().and_then(|g| g.get(&key).copied()).unwrap_or(0)
    }

    /// Sum over every label set.
    pub fn total(&self) -> u64 {
        self.values.lock().map(|g| g.values().sum()).unwrap_or(0)
    }

    fn snapshot(&self) -> BTreeMap<String, u64> {
        self.values.lock().map(|g| g.clone()).unwrap_or_default()
    }
}

/// `k1="v1",k2="v2"` with `"` and `\` escaped.
pub fn render_labels(labels: &[(&str, &str)]) -> String {
    labels
        .iter()
        .map(|(k, v)| format!("{k}=\"{}\"", v.replace('\\', "\\\\").replace('"', "\\\"")))
        .collect::<Vec<_>>()
        .join(",")
}

/// A sampled gauge: name (without the `kunlun_quote_` prefix), rendered labels, value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gauge {
    /// Metric name.
    pub name: String,
    /// Rendered labels (may be empty).
    pub labels: String,
    /// Value.
    pub value: i64,
}

impl Gauge {
    /// Gauge `name{labels}` with `value`.
    pub fn new(name: &str, labels: &[(&str, &str)], value: i64) -> Self {
        Self {
            name: name.to_string(),
            labels: render_labels(labels),
            value,
        }
    }
}

/// Quote service counters.
#[derive(Debug, Default)]
pub struct QuoteMetrics {
    /// Source requests by market and outcome.
    pub fetch: Labeled,
    /// Source requests by market, source and outcome.
    pub source_fetch: Labeled,
    /// Requests a fallback source took, by market and reason.
    pub fallback: Labeled,
    /// Changes of the active source, by market and target.
    pub source_switch: Labeled,
    /// Total duration of source requests (milliseconds).
    pub fetch_latency_ms_sum: AtomicU64,
    /// Number of timed source requests.
    pub fetch_latency_count: AtomicU64,
    /// HTTP statuses of the source.
    pub http_status: Labeled,
    /// History fetches by market and outcome.
    pub history: Labeled,
    /// Bars written by history fetches.
    pub history_bars: AtomicU64,
    /// Bars the after-close revision changed, by market and outcome.
    pub revise_bars: Labeled,
    /// Days the after-close revision finished, by market and state.
    pub revise_runs: Labeled,
    /// Regular rounds skipped behind a running round.
    pub round_overrun: AtomicU64,
    /// Rounds finished by kind.
    pub rounds: Labeled,
    /// Bars seen for the first time.
    pub bars_new: AtomicU64,
    /// Bars whose content or completion changed.
    pub bars_changed: AtomicU64,
    /// Complete bars revised afterwards.
    pub final_bar_revised: AtomicU64,
    /// Source bars dropped by reason.
    pub bars_rejected: Labeled,
    /// Bars with a price finer than the instrument's scale.
    pub price_scale_mismatch: AtomicU64,
    /// Breaker openings.
    pub breaker_trips: AtomicU64,
    /// Control requests by operation.
    pub controls: Labeled,
    /// Control requests refused as a whole.
    pub controls_refused: AtomicU64,
    /// Symbols removed by `sync`, per subscriber.
    pub sync_removed: Labeled,
    /// `0x14` queries answered.
    pub queries: AtomicU64,
    /// Payloads from sources outside the allow-list.
    pub rejected_peer: AtomicU64,
    /// Batches pushed per subscriber.
    pub push: Labeled,
    /// Batches dropped.
    pub push_dropped: AtomicU64,
    /// Bars sent in control answers.
    pub catch_up_bars: AtomicU64,
    /// Subscriptions removed through the administration interface.
    pub admin_removed: AtomicU64,
    /// Store writes by kind and target.
    pub db_writes: Labeled,
    /// Failed store write attempts by class.
    pub db_write_errors: Labeled,
    /// Store writes given up, by kind.
    pub db_dropped: Labeled,
    /// Buffer rows copied to MySQL.
    pub db_replayed: AtomicU64,
    /// MySQL connection supervisor.
    pub db: DbCounters,
    /// Requests of the trading calendar by kind and outcome.
    pub calendar_fetch: Labeled,
    /// `0x1A` admin queries by outcome.
    pub admin_queries: Labeled,
    /// Attempts of the instrument master by source and result.
    pub instrument_fetch: Labeled,
    /// Requests of the instrument master by source and outcome.
    pub instrument_requests: Labeled,
    /// Attempts the instrument master's fallback took over, by source.
    pub instrument_fallback: Labeled,
    /// Steps of the instrument master given up at the deadline.
    pub instrument_gave_up: Labeled,
    /// Readings of the industries by source and result.
    pub instrument_industries: Labeled,
    /// Versions whose row count changed more than `max_change_pct`.
    pub instrument_row_change: AtomicU64,
}

impl DbObserver for QuoteMetrics {
    fn connect_attempt(&self) {
        self.db.connect_attempt();
    }
    fn connect_failure(&self) {
        self.db.connect_failure();
    }
    fn health_check(&self) {
        self.db.health_check();
    }
    fn health_check_failure(&self) {
        self.db.health_check_failure();
    }
    fn disconnect(&self) {
        self.db.disconnect();
    }
    fn migration_check(&self) {
        self.db.migration_check();
    }
}

impl QuoteMetrics {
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

    /// Record the duration of one source request.
    pub fn record_latency(&self, ms: u64) {
        Self::add(&self.fetch_latency_ms_sum, ms);
        Self::inc(&self.fetch_latency_count);
    }

    fn counters(&self) -> [(&'static str, &AtomicU64); 14] {
        [
            ("fetch_latency_ms_sum", &self.fetch_latency_ms_sum),
            ("fetch_latency_ms_count", &self.fetch_latency_count),
            ("round_overrun_total", &self.round_overrun),
            ("bars_new_total", &self.bars_new),
            ("bars_changed_total", &self.bars_changed),
            ("final_bar_revised_total", &self.final_bar_revised),
            ("price_scale_mismatch_total", &self.price_scale_mismatch),
            ("breaker_trips_total", &self.breaker_trips),
            ("controls_refused_total", &self.controls_refused),
            ("queries_total", &self.queries),
            ("rejected_peer_total", &self.rejected_peer),
            ("push_dropped_total", &self.push_dropped),
            ("history_bars_total", &self.history_bars),
            ("instrument_row_change_total", &self.instrument_row_change),
        ]
    }

    fn labeled(&self) -> [(&'static str, &Labeled); 23] {
        [
            ("fetch_total", &self.fetch),
            ("source_fetch_total", &self.source_fetch),
            ("fallback_total", &self.fallback),
            ("source_switch_total", &self.source_switch),
            ("history_total", &self.history),
            ("revise_bars_total", &self.revise_bars),
            ("revise_runs_total", &self.revise_runs),
            ("http_status_total", &self.http_status),
            ("rounds_total", &self.rounds),
            ("bars_rejected_total", &self.bars_rejected),
            ("controls_total", &self.controls),
            ("sync_removed_total", &self.sync_removed),
            ("push_total", &self.push),
            ("db_writes_total", &self.db_writes),
            ("db_write_errors_total", &self.db_write_errors),
            ("db_dropped_total", &self.db_dropped),
            ("calendar_fetch_total", &self.calendar_fetch),
            ("admin_queries_total", &self.admin_queries),
            ("instrument_fetch_total", &self.instrument_fetch),
            ("instrument_requests_total", &self.instrument_requests),
            ("instrument_fallback_total", &self.instrument_fallback),
            ("instrument_gave_up_total", &self.instrument_gave_up),
            ("instrument_industries_total", &self.instrument_industries),
        ]
    }

    /// Prometheus text format with the `gauges` sampled by the caller.
    pub fn render(&self, gauges: &[Gauge]) -> String {
        let mut out = String::with_capacity(4096);
        for (name, c) in self.counters() {
            let kind = if name.ends_with("_sum") || name.ends_with("_count") {
                "untyped"
            } else {
                "counter"
            };
            let _ = writeln!(out, "# TYPE kunlun_quote_{name} {kind}");
            let _ = writeln!(out, "kunlun_quote_{name} {}", Self::get(c));
        }
        let db = &self.db;
        for (name, c) in [
            ("catch_up_bars_total", &self.catch_up_bars),
            ("admin_removed_total", &self.admin_removed),
            ("db_replayed_rows_total", &self.db_replayed),
            ("db_connect_attempts_total", &db.connect_attempts),
            ("db_connect_failures_total", &db.connect_failures),
            ("db_health_checks_total", &db.health_checks),
            ("db_health_check_failures_total", &db.health_check_failures),
            ("db_disconnects_total", &db.disconnects),
            ("db_migration_checks_total", &db.migration_checks),
        ] {
            let _ = writeln!(out, "# TYPE kunlun_quote_{name} counter");
            let _ = writeln!(out, "kunlun_quote_{name} {}", Self::get(c));
        }
        for (name, l) in self.labeled() {
            let _ = writeln!(out, "# TYPE kunlun_quote_{name} counter");
            for (labels, v) in l.snapshot() {
                let _ = writeln!(out, "kunlun_quote_{name}{{{labels}}} {v}");
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        for g in gauges {
            if seen.insert(g.name.clone()) {
                let _ = writeln!(out, "# TYPE kunlun_quote_{} gauge", g.name);
            }
            if g.labels.is_empty() {
                let _ = writeln!(out, "kunlun_quote_{} {}", g.name, g.value);
            } else {
                let _ = writeln!(out, "kunlun_quote_{}{{{}}} {}", g.name, g.labels, g.value);
            }
        }
        out
    }

    /// One-line summary for the periodic log.
    pub fn summary(&self) -> String {
        let f = |o: &str| self.fetch.get(&[("market", "cna"), ("outcome", o)]);
        format!(
            "fetch.ok={} fetch.unknown={} fetch.empty={} fetch.anomaly={} fetch.blocked={} fallback={} switches={} bars.new={} bars.changed={} bars.revised={} bars.rejected={} history={} history.bars={} overrun={} trips={} controls={} refused={} queries={} pushes={} push.dropped={} catch_up.bars={} rej.peer={} db.writes={} db.errors={} db.dropped={} db.replayed={}",
            f("ok"),
            f("unknown"),
            f("empty"),
            f("anomaly"),
            f("blocked"),
            self.fallback.total(),
            self.source_switch.total(),
            Self::get(&self.bars_new),
            Self::get(&self.bars_changed),
            Self::get(&self.final_bar_revised),
            self.bars_rejected.total(),
            self.history.total(),
            Self::get(&self.history_bars),
            Self::get(&self.round_overrun),
            Self::get(&self.breaker_trips),
            self.controls.total(),
            Self::get(&self.controls_refused),
            Self::get(&self.queries),
            self.push.total(),
            Self::get(&self.push_dropped),
            Self::get(&self.catch_up_bars),
            Self::get(&self.rejected_peer),
            self.db_writes.total(),
            self.db_write_errors.total(),
            self.db_dropped.total(),
            Self::get(&self.db_replayed)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn render_and_summary() {
        let m = QuoteMetrics::default();
        m.fetch.inc(&[("market", "cna"), ("outcome", "ok")]);
        m.fetch.add(&[("market", "cna"), ("outcome", "blocked")], 2);
        m.http_status.inc(&[("code", "456")]);
        m.push.inc(&[("subscriber", "order-cna")]);
        m.record_latency(40);
        QuoteMetrics::inc(&m.bars_new);
        let text = m.render(&[
            Gauge::new("ready", &[], 1),
            Gauge::new("active_symbols", &[("market", "cna")], 3),
            Gauge::new("active_symbols", &[("market", "fx")], 0),
        ]);
        assert!(
            text.contains("kunlun_quote_fetch_total{market=\"cna\",outcome=\"ok\"} 1"),
            "{text}"
        );
        assert!(
            text.contains("kunlun_quote_fetch_total{market=\"cna\",outcome=\"blocked\"} 2"),
            "{text}"
        );
        assert!(
            text.contains("kunlun_quote_http_status_total{code=\"456\"} 1"),
            "{text}"
        );
        assert!(text.contains("kunlun_quote_fetch_latency_ms_sum 40"), "{text}");
        assert!(text.contains("kunlun_quote_bars_new_total 1"), "{text}");
        assert!(
            text.contains("# TYPE kunlun_quote_ready gauge\nkunlun_quote_ready 1"),
            "{text}"
        );
        assert_eq!(
            text.matches("# TYPE kunlun_quote_active_symbols gauge").count(),
            1,
            "{text}"
        );
        assert!(text.contains("kunlun_quote_active_symbols{market=\"cna\"} 3"), "{text}");
        let s = m.summary();
        assert!(
            s.contains("fetch.ok=1") && s.contains("fetch.blocked=2") && s.contains("pushes=1"),
            "{s}"
        );
        assert_eq!(m.fetch.total(), 3);
        assert_eq!(render_labels(&[("a", "x\"y")]), "a=\"x\\\"y\"");
        // Store counters.
        m.db_writes.inc(&[("kind", "bars"), ("target", "buffer")]);
        m.connect_failure();
        QuoteMetrics::add(&m.db_replayed, 3);
        let text = m.render(&[]);
        assert!(
            text.contains("kunlun_quote_db_writes_total{kind=\"bars\",target=\"buffer\"} 1"),
            "{text}"
        );
        assert!(text.contains("kunlun_quote_db_connect_failures_total 1"), "{text}");
        assert!(text.contains("kunlun_quote_db_replayed_rows_total 3"), "{text}");
        assert!(m
            .summary()
            .contains("db.writes=1 db.errors=0 db.dropped=0 db.replayed=3"));
        // History counters.
        m.history.inc(&[("market", "cna"), ("outcome", "covered")]);
        QuoteMetrics::add(&m.history_bars, 480);
        let text = m.render(&[]);
        assert!(
            text.contains("kunlun_quote_history_total{market=\"cna\",outcome=\"covered\"} 1"),
            "{text}"
        );
        assert!(text.contains("kunlun_quote_history_bars_total 480"), "{text}");
        assert!(m.summary().contains("history=1 history.bars=480"));
        // The after-close revision.
        m.revise_bars.add(&[("market", "cna"), ("outcome", "relabeled")], 48);
        m.revise_runs.inc(&[("market", "cna"), ("state", "done")]);
        let text = m.render(&[]);
        assert!(
            text.contains("kunlun_quote_revise_bars_total{market=\"cna\",outcome=\"relabeled\"} 48"),
            "{text}"
        );
        assert!(
            text.contains("kunlun_quote_revise_runs_total{market=\"cna\",state=\"done\"} 1"),
            "{text}"
        );
        // Sources and the fallback.
        m.source_fetch
            .inc(&[("market", "cna"), ("source", "eastmoney"), ("outcome", "anomaly")]);
        m.fallback.inc(&[("market", "cna"), ("reason", "primary_failed")]);
        m.source_switch.inc(&[("market", "cna"), ("to", "sina")]);
        let text = m.render(&[]);
        assert!(
            text.contains("kunlun_quote_source_fetch_total{market=\"cna\",source=\"eastmoney\",outcome=\"anomaly\"} 1"),
            "{text}"
        );
        assert!(
            text.contains("kunlun_quote_fallback_total{market=\"cna\",reason=\"primary_failed\"} 1"),
            "{text}"
        );
        assert!(
            text.contains("kunlun_quote_source_switch_total{market=\"cna\",to=\"sina\"} 1"),
            "{text}"
        );
        assert!(m.summary().contains("fallback=1 switches=1"), "{}", m.summary());
        // Requests of the trading calendar.
        m.calendar_fetch.inc(&[("kind", "sse_list"), ("outcome", "ok")]);
        let text = m.render(&[]);
        assert!(
            text.contains("kunlun_quote_calendar_fetch_total{kind=\"sse_list\",outcome=\"ok\"} 1"),
            "{text}"
        );
        // Admin queries.
        m.admin_queries.inc(&[("outcome", "not_allowed")]);
        assert!(m
            .render(&[])
            .contains("kunlun_quote_admin_queries_total{outcome=\"not_allowed\"} 1"));
        // The instrument master.
        m.instrument_fetch
            .inc(&[("source", "eastmoney"), ("result", "published")]);
        m.instrument_requests
            .add(&[("source", "eastmoney"), ("outcome", "ok")], 55);
        m.instrument_fallback.inc(&[("to", "sina")]);
        m.instrument_gave_up.inc(&[("step", "confirm")]);
        QuoteMetrics::inc(&m.instrument_row_change);
        let text = m.render(&[Gauge::new("instrument_rows", &[("board", "star")], 600)]);
        for line in [
            "kunlun_quote_instrument_fetch_total{source=\"eastmoney\",result=\"published\"} 1",
            "kunlun_quote_instrument_requests_total{source=\"eastmoney\",outcome=\"ok\"} 55",
            "kunlun_quote_instrument_fallback_total{to=\"sina\"} 1",
            "kunlun_quote_instrument_gave_up_total{step=\"confirm\"} 1",
            "kunlun_quote_instrument_row_change_total 1",
            "kunlun_quote_instrument_rows{board=\"star\"} 600",
        ] {
            assert!(text.contains(line), "{line}: {text}");
        }
    }
}
