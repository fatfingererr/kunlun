//! The daily after-close revision (`[markets.cna.revise]`): the vendor chain serves the session;
//! after the close the day's bars of the symbols the exchange source serves (Shanghai-listed,
//! `sse`) are fetched from the exchange and become the exchange's bars. Shenzhen publishes no
//! intraday bars, so the bars of Shenzhen symbols stay as the chain gave them.
//!
//! **When**: on a trading day (not a listed or detected holiday) at `at`, local time, which is
//! not before `close_sweep_deadline`, so the close sweep is over. A service that starts later on a
//! trading day, before `give_up_at`, runs the day's revision at once. Each run of a day is one
//! [`ReviseJob`]; a restart starts it again, which changes nothing that is already the
//! exchange's.
//!
//! **Which symbols**: every symbol whose bars of the day are in memory (each symbol fetched in
//! this run, every active symbol after a restart, whose stored bars are loaded at startup);
//! `symbols` counts them, `served` those the source serves
//! ([`super::source::CnaBarSource::serves`]). Only served symbols cause requests.
//!
//! **Requests**: one per symbol for the day's bars (48), with `history_timeout_ms`, beside the
//! runner like a history request: each takes the runner's pace token, one at a time, and waits
//! while a regular fetch is due within `min_interval_ms`. The chain's breakers do not hold it
//! back: the exchange source is not in the chain. Requests count in `source_fetch_total` and the
//! fetch log under the source's name, not in the chain's fetch statistics.
//!
//! **Per bar** ([`super::state::BarBook::authorize`]), complete bars of the day only:
//!
//! | The bar in memory | Result | Count |
//! |---|---|---|
//! | other values, or not complete | the exchange's values, the next revision, complete | `changed` |
//! | the same values, complete, from another source | the next revision, the values unchanged | `relabeled` |
//! | the same values, already the exchange's | nothing | - |
//! | none | the exchange's bar, revision 1 | `inserted` |
//!
//! Every bar that changes goes the runner's way: memory (under the exchange's rank, so no source
//! of the chain changes it afterwards), the store (`source = "sse"`), and one update per symbol
//! to the subscribers (order, position, gateway), which see ordinary higher revisions. The update
//! carries the symbol's freshness deadline after the close (the next session's first round plus a
//! cycle), never a shorter one.
//!
//! **A symbol fails** when its request fails (an anomaly, a timeout, an unknown symbol, no bars)
//! or the answer lacks a complete bar of the day that memory holds; the bars it brought are
//! applied all the same. When an attempt is over, the symbols that failed are asked again
//! `retry_s` later, and only they; an attempt that would start at or after `give_up_at` does not
//! start: the day is given up (`failed`, a warn log).
//!
//! | Log (`quote.cna:`) | When |
//! |---|---|
//! | `revise.start` (info) | An attempt starts: the day, the attempt, `symbols`, `served`, the symbols it asks for |
//! | `revise.failed` (info) | A symbol failed, with the reason |
//! | `revise.retry` (info) | An attempt ended with failures; the next one is due |
//! | `revise.done` (info) | Every served symbol is revised: the counts |
//! | `revise.give_up` (warn) | The day is given up: the symbols still failing and their reasons |
//!
//! Counters: `revise_bars_total{market,outcome}` (`changed`, `relabeled`, `inserted`) and
//! `revise_runs_total{market,state}` (`done`, `failed`, once per day's run). The fetch status
//! (`/admin/fetch`, K31) shows the job as `revise` ([`kunlun_common::quote::admin::FetchRevise`]).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime};
use kunlun_common::quote::admin::FetchRevise;
use kunlun_common::quote::cna::CnaBar;
use kunlun_common::quote::sub::MarketEvent;
use tracing::{debug, info, warn};

use super::runner::{anomaly_reason, Shared, FETCH_GRACE};
use super::source::{clock_now, normalize, AnomalyKind, BarFetch, CnaBarSource, FetchOutcome};
use super::state::Authorized;
use super::CnaModule;
use crate::metrics::QuoteMetrics;
use crate::store::rows::{day_number, BarRow};

/// The exchange source of the revision, with its label for the views and logs.
pub struct ReviseSource {
    /// The source; its name is that of an exchange source kind (`sse`).
    pub source: Arc<dyn CnaBarSource>,
    /// Kind and endpoint (`sse:http://...`).
    pub label: String,
}

/// Where the revision of its day stands.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RevisePhase {
    /// Not started for its day.
    #[default]
    Idle,
    /// An attempt runs: its symbols are asked for one at a time.
    Running,
    /// Symbols failed; the next attempt starts at this time (UTC unix microseconds).
    Waiting(i64),
    /// Every served symbol is revised.
    Done,
    /// Given up: symbols still failed when no attempt could start before `give_up_at`.
    Failed,
}

/// The revision of one trading day (see the module documentation).
#[derive(Debug, Clone, Default)]
pub struct ReviseJob {
    /// The trading day.
    pub day: Option<NaiveDate>,
    /// Where it stands.
    pub phase: RevisePhase,
    /// Symbols with bars of the day in memory when it started.
    pub symbols: u32,
    /// Those the source serves.
    pub served: u32,
    /// Bars revised with other values.
    pub changed: u64,
    /// Bars relabeled with the same values.
    pub relabeled: u64,
    /// Bars inserted.
    pub inserted: u64,
    /// Symbols whose last request failed, with the reason.
    pub failing: BTreeMap<String, String>,
    /// Attempts started.
    pub attempts: u32,
    /// Symbols of the running attempt still to ask for.
    pub queue: VecDeque<String>,
    /// The symbol whose request is on its way.
    pub in_flight: Option<String>,
    /// Start of the first attempt (UTC unix microseconds).
    pub started_us: i64,
    /// When it became done or failed.
    pub finished_us: Option<i64>,
}

/// The revision request that may start now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RevisePick {
    /// This symbol, now.
    Now(String),
    /// Nothing before this time (UTC unix microseconds).
    At(i64),
    /// Nothing.
    Nothing,
}

/// Name of the job's state in the views: `off`, `idle`, `waiting`, `running`, `done`, `failed`
/// (`done` and `failed` only on their day).
pub fn state_name(on: bool, job: &ReviseJob, today: NaiveDate) -> &'static str {
    if !on {
        return "off";
    }
    match job.phase {
        RevisePhase::Running => "running",
        RevisePhase::Waiting(_) => "waiting",
        RevisePhase::Done if job.day == Some(today) => "done",
        RevisePhase::Failed if job.day == Some(today) => "failed",
        _ => "idle",
    }
}

/// What one answer did to a symbol: the bars to send and their counts, and the failure if any.
#[derive(Debug, Default)]
struct Applied {
    bars: Vec<CnaBar>,
    changed: u64,
    relabeled: u64,
    inserted: u64,
    failure: Option<String>,
}

impl CnaModule {
    /// Whether the revision runs: enabled, with an exchange source.
    pub(crate) fn revise_on(&self) -> bool {
        self.cfg.revise.enabled && self.revise.is_some()
    }

    /// The revision's housekeeping at `now_us` (local `local`), under the lock: a day left open
    /// is closed out, a due retry starts, the day's first attempt starts at `at`, an attempt
    /// that is over is closed out.
    pub(crate) fn revise_tick(&self, sh: &mut Shared, now_us: i64, local: NaiveDateTime) {
        if !self.revise_on() {
            return;
        }
        let cfg = &self.cfg.revise;
        let today = local.date();
        let open = matches!(sh.revise.phase, RevisePhase::Running | RevisePhase::Waiting(_));
        if open && sh.revise.day != Some(today) && sh.revise.in_flight.is_none() {
            sh.revise.queue.clear();
            self.revise_give_up(sh, now_us);
        }
        if let RevisePhase::Waiting(at) = sh.revise.phase {
            if now_us >= at {
                let job = &mut sh.revise;
                job.phase = RevisePhase::Running;
                job.attempts += 1;
                job.queue = job.failing.keys().cloned().collect();
                info!(
                    "quote.cna: revise.start source={} day={} attempt={} symbols={} served={} asking={}",
                    self.revise_name(),
                    job.day.map_or(0, day_number),
                    job.attempts,
                    job.symbols,
                    job.served,
                    job.queue.len()
                );
            }
        }
        let trading = sh.day == Some(today) && sh.trading && !sh.closed_detected;
        let idle = matches!(
            sh.revise.phase,
            RevisePhase::Idle | RevisePhase::Done | RevisePhase::Failed
        );
        let t = local.time();
        if trading && idle && sh.revise.day != Some(today) && t >= cfg.at && t < cfg.give_up_at {
            self.revise_begin(sh, today, now_us);
        }
        if sh.revise.phase == RevisePhase::Running && sh.revise.queue.is_empty() && sh.revise.in_flight.is_none() {
            self.revise_end_attempt(sh, now_us);
        }
    }

    /// Name of the exchange source (`-` without one).
    fn revise_name(&self) -> &'static str {
        self.revise.as_ref().map_or("-", |r| r.source.name())
    }

    /// Start the revision of `today`: every symbol with bars of the day in memory, the served
    /// ones asked for.
    fn revise_begin(&self, sh: &mut Shared, today: NaiveDate, now_us: i64) {
        let Some(rv) = &self.revise else {
            return;
        };
        let day = day_number(today);
        let mut symbols = 0u32;
        let mut served = VecDeque::new();
        for (sym, st) in &sh.symbols {
            if st.bars.all().any(|b| b.trading_day == day) {
                symbols += 1;
                if rv.source.serves(st.exchange) {
                    served.push_back(sym.clone());
                }
            }
        }
        sh.revise = ReviseJob {
            day: Some(today),
            phase: RevisePhase::Running,
            symbols,
            served: u32::try_from(served.len()).unwrap_or(u32::MAX),
            attempts: 1,
            queue: served,
            started_us: now_us,
            ..ReviseJob::default()
        };
        info!(
            "quote.cna: revise.start source={} day={day} attempt=1 symbols={symbols} served={} asking={}",
            rv.source.name(),
            sh.revise.served,
            sh.revise.queue.len()
        );
    }

    /// Close out an attempt that is over: done without failures; else the next attempt
    /// `retry_s` later, or the day given up when that is not before `give_up_at`.
    fn revise_end_attempt(&self, sh: &mut Shared, now_us: i64) {
        let job = &mut sh.revise;
        if job.failing.is_empty() {
            job.phase = RevisePhase::Done;
            job.finished_us = Some(now_us);
            self.metrics.revise_runs.inc(&[("market", "cna"), ("state", "done")]);
            info!(
                "quote.cna: revise.done source={} day={} symbols={} served={} changed={} relabeled={} inserted={} attempts={} e.ms={}",
                self.revise_name(),
                job.day.map_or(0, day_number),
                job.symbols,
                job.served,
                job.changed,
                job.relabeled,
                job.inserted,
                job.attempts,
                (now_us - job.started_us).max(0) / 1_000
            );
            return;
        }
        let next = now_us.saturating_add(i64::from(self.cfg.revise.retry_s).saturating_mul(1_000_000));
        let give_up_us = job
            .day
            .map_or(now_us, |d| self.to_utc(d.and_time(self.cfg.revise.give_up_at)));
        if next < give_up_us {
            job.phase = RevisePhase::Waiting(next);
            info!(
                "quote.cna: revise.retry source={} day={} attempt={} failed={} retry_us={next} retry.s={}",
                self.revise_name(),
                job.day.map_or(0, day_number),
                job.attempts,
                job.failing.len(),
                self.cfg.revise.retry_s
            );
            return;
        }
        self.revise_give_up(sh, now_us);
    }

    /// Give the day up with the symbols still failing.
    fn revise_give_up(&self, sh: &mut Shared, now_us: i64) {
        let job = &mut sh.revise;
        job.phase = RevisePhase::Failed;
        job.finished_us = Some(now_us);
        self.metrics.revise_runs.inc(&[("market", "cna"), ("state", "failed")]);
        let failing: Vec<String> = job.failing.iter().map(|(s, why)| format!("{s}: {why}")).collect();
        warn!(
            "quote.cna: revise.give_up source={} day={} failed={} changed={} relabeled={} inserted={} attempts={} give_up_at={} reasons=\"{}\" hint=\"these symbols keep the chain's bars of the day; bars-refetch --source sse can revise them later\"",
            self.revise_name(),
            job.day.map_or(0, day_number),
            job.failing.len(),
            job.changed,
            job.relabeled,
            job.inserted,
            job.attempts,
            self.cfg.revise.give_up_at.format("%H:%M"),
            failing.join("; ").replace('"', "'")
        );
    }

    /// The revision request that may start at `now_us` (local `local`) when the next regular
    /// fetch is at `next_regular`; a symbol returned is marked as on its way.
    pub(crate) fn revise_pick(
        &self,
        sh: &mut Shared,
        now_us: i64,
        local: NaiveDateTime,
        next_regular: Option<i64>,
    ) -> RevisePick {
        if !self.revise_on() {
            return RevisePick::Nothing;
        }
        match sh.revise.phase {
            RevisePhase::Running => {
                if sh.revise.in_flight.is_some() || sh.revise.queue.is_empty() {
                    return RevisePick::Nothing;
                }
                let room = i64::try_from(self.cfg.schedule.min_interval_ms)
                    .unwrap_or(i64::MAX)
                    .saturating_mul(1_000);
                if next_regular.is_some_and(|t| t < now_us.saturating_add(room)) {
                    return RevisePick::Nothing;
                }
                let Some(symbol) = sh.revise.queue.pop_front() else {
                    return RevisePick::Nothing;
                };
                sh.revise.in_flight = Some(symbol.clone());
                RevisePick::Now(symbol)
            }
            RevisePhase::Waiting(at) => RevisePick::At(at),
            RevisePhase::Idle | RevisePhase::Done | RevisePhase::Failed => {
                let today = local.date();
                let trading = sh.day == Some(today) && sh.trading && !sh.closed_detected;
                if trading && sh.revise.day != Some(today) && local.time() < self.cfg.revise.at {
                    RevisePick::At(self.to_utc(today.and_time(self.cfg.revise.at)))
                } else {
                    RevisePick::Nothing
                }
            }
        }
    }

    /// Ask the exchange source for the day's bars of `symbol` and apply them (see the module
    /// documentation); returns the update to send.
    pub(crate) async fn revise_symbol(&self, symbol: &str) -> Vec<MarketEvent> {
        let Some(rv) = &self.revise else {
            return Vec::new();
        };
        let name = rv.source.name();
        let prepared = {
            let sh = self.lock();
            match (sh.revise.day, sh.symbols.get(symbol)) {
                (Some(day), Some(st)) => Some((day, st.exchange)),
                _ => None,
            }
        };
        let Some((day, exchange)) = prepared else {
            let mut sh = self.lock();
            self.revise_settle(
                &mut sh,
                symbol,
                Applied {
                    failure: Some("not in memory".into()),
                    ..Applied::default()
                },
                self.clock.now_us(),
            );
            return Vec::new();
        };
        let req = BarFetch {
            symbol: symbol.to_string(),
            exchange,
            period_s: self.cfg.schedule.bar_period_s,
            datalen: u32::try_from(self.plan.bars).unwrap_or(u32::MAX),
            timeout_ms: self.cfg.source.history_timeout_ms,
        };
        let started = self.clock.now_us();
        let limit = Duration::from_millis(req.timeout_ms) + FETCH_GRACE;
        let outcome = match tokio::time::timeout(limit, rv.source.fetch(&req)).await {
            Ok(o) => o,
            Err(_) => FetchOutcome::Anomaly {
                kind: AnomalyKind::Timeout,
                http_status: 0,
                detail: format!("no answer within {} ms", limit.as_millis()),
            },
        };
        let now = self.clock.now_us();
        self.record_named(name, &outcome, started, now);
        let label = outcome.label();
        let (http_status, elapsed_ms, returned) = match &outcome {
            FetchOutcome::Bars {
                bars,
                http_status,
                elapsed_ms,
                ..
            } => (*http_status, *elapsed_ms, bars.len()),
            FetchOutcome::Unknown { http_status }
            | FetchOutcome::Empty { http_status }
            | FetchOutcome::Anomaly { http_status, .. } => (
                *http_status,
                u32::try_from((now - started).max(0) / 1_000).unwrap_or(u32::MAX),
                0,
            ),
        };
        let mut sh = self.lock();
        let applied = self.revise_answer(&mut sh, symbol, day_number(day), outcome, now);
        let detail = applied.failure.clone();
        let (new, changed) = (
            u32::try_from(applied.inserted).unwrap_or(u32::MAX),
            u32::try_from(applied.changed + applied.relabeled).unwrap_or(u32::MAX),
        );
        self.fetch_log_named(
            name,
            symbol,
            started,
            (elapsed_ms, http_status, label),
            (u32::try_from(returned).unwrap_or(u32::MAX), new, changed),
            detail.as_deref(),
        );
        let mut out = Vec::new();
        if !applied.bars.is_empty() {
            let fresh = self.symbol_fresh_until(&sh, now).unwrap_or(0);
            if let Some(st) = sh.symbols.get(symbol) {
                let mut update = self.update(st, symbol, applied.bars.clone(), day_number(day), name);
                update.fresh_until_us = update.fresh_until_us.max(fresh);
                out.push(MarketEvent::Cna(update));
            }
            if let Some(store) = &self.store {
                store.bars(
                    applied
                        .bars
                        .iter()
                        .map(|b| BarRow {
                            symbol: symbol.to_string(),
                            period_s: req.period_s,
                            trading_day: day_number(day),
                            bar: b.clone(),
                            source: name.to_string(),
                            first_seen_us: now,
                            updated_us: now,
                        })
                        .collect(),
                );
            }
        }
        debug!(
            "quote.cna: revise.symbol symbol={symbol} source={name} outcome={label} changed={} relabeled={} inserted={} e.ms={}",
            applied.changed,
            applied.relabeled,
            applied.inserted,
            (now - started).max(0) / 1_000
        );
        self.revise_settle(&mut sh, symbol, applied, now);
        out
    }

    /// Apply one answer for `symbol` to its bars of trading day `day` in memory.
    fn revise_answer(&self, sh: &mut Shared, symbol: &str, day: u32, outcome: FetchOutcome, now: i64) -> Applied {
        let mut out = Applied::default();
        let bars = match outcome {
            FetchOutcome::Bars {
                bars, server_now_us, ..
            } => (bars, server_now_us),
            FetchOutcome::Unknown { http_status } => {
                out.failure = Some(format!(
                    "unknown http {http_status}: the source does not know the symbol"
                ));
                return out;
            }
            FetchOutcome::Empty { http_status } => {
                out.failure = Some(format!("empty http {http_status}: no bars"));
                return out;
            }
            FetchOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => {
                out.failure = Some(anomaly_reason(kind, http_status, &detail));
                return out;
            }
        };
        let (raw, server_now_us) = bars;
        let (judge_now, _) = clock_now(server_now_us, now);
        let Some(st) = sh.symbols.get_mut(symbol) else {
            out.failure = Some("not in memory".into());
            return out;
        };
        let mut rules = self.rules.clone();
        rules.price_scale = st.price_scale;
        let held: BTreeSet<i64> = st.bars.of_day(day).iter().map(|b| b.bar.bar_end_us).collect();
        let mut got = BTreeMap::new();
        for r in &raw {
            match normalize(r, &rules, judge_now) {
                Ok(n) if n.bar.is_final && n.trading_day == day => {
                    if n.scale_mismatch {
                        QuoteMetrics::inc(&self.metrics.price_scale_mismatch);
                    }
                    got.insert(n.bar.bar_end_us, n);
                }
                Ok(_) => {}
                Err(rej) => {
                    self.metrics.bars_rejected.inc(&[("reason", rej.reason())]);
                    debug!(
                        "quote.cna: bar.rejected symbol={symbol} job=revise reason={} detail=\"{rej:?}\"",
                        rej.reason()
                    );
                }
            }
        }
        let missing = held.iter().filter(|e| !got.contains_key(*e)).count();
        let complete = got.len();
        for n in got.into_values() {
            let (applied, bar) = st.bars.authorize(n);
            let Some(bar) = bar else {
                continue;
            };
            match applied {
                Authorized::Changed => out.changed += 1,
                Authorized::Relabeled => out.relabeled += 1,
                Authorized::Inserted => out.inserted += 1,
                Authorized::Same => {}
            }
            self.metrics
                .revise_bars
                .inc(&[("market", "cna"), ("outcome", applied.as_str())]);
            out.bars.push(bar);
        }
        if complete == 0 {
            out.failure = Some(format!("no complete bar of {day} in the answer"));
        } else if missing > 0 {
            out.failure = Some(format!(
                "the answer lacks {missing} of the {} complete bars of {day} held",
                held.len()
            ));
        }
        out
    }

    /// Book the result of `symbol`'s request: the day's counts, the failure or its end, and the
    /// attempt's end when it was the last one.
    fn revise_settle(&self, sh: &mut Shared, symbol: &str, applied: Applied, now: i64) {
        let job = &mut sh.revise;
        if job.in_flight.as_deref() == Some(symbol) {
            job.in_flight = None;
        }
        job.changed += applied.changed;
        job.relabeled += applied.relabeled;
        job.inserted += applied.inserted;
        match applied.failure {
            None => {
                job.failing.remove(symbol);
            }
            Some(why) => {
                info!(
                    "quote.cna: revise.failed symbol={symbol} source={} day={} attempt={} reason=\"{}\"",
                    self.revise_name(),
                    job.day.map_or(0, day_number),
                    job.attempts,
                    why.replace('"', "'")
                );
                job.failing.insert(symbol.to_string(), why);
            }
        }
        if job.phase == RevisePhase::Running && job.queue.is_empty() && job.in_flight.is_none() {
            self.revise_end_attempt(sh, now);
        }
    }

    /// The revision for the fetch status at `now_us`.
    pub(crate) fn revise_view(&self, sh: &Shared, now_us: i64) -> FetchRevise {
        let on = self.revise_on();
        let job = &sh.revise;
        let today = self.to_local(now_us).date();
        FetchRevise {
            enabled: on,
            source: self.revise.as_ref().map_or_else(
                || self.cfg.revise.source.as_str().to_string(),
                |r| r.source.name().to_string(),
            ),
            at: self.cfg.revise.at.format("%H:%M").to_string(),
            day: job.day.map(day_number),
            state: state_name(on, job, today).to_string(),
            symbols: job.symbols,
            served: job.served,
            changed: job.changed,
            relabeled: job.relabeled,
            inserted: job.inserted,
            failed: u32::try_from(job.failing.len()).unwrap_or(u32::MAX),
            attempts: job.attempts,
            finished_us: job.finished_us,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 11, day).unwrap()
    }

    #[test]
    fn state_names() {
        let mut job = ReviseJob::default();
        assert_eq!(state_name(false, &job, d(16)), "off");
        assert_eq!(state_name(true, &job, d(16)), "idle");
        job.day = Some(d(16));
        for (phase, name) in [
            (RevisePhase::Running, "running"),
            (RevisePhase::Waiting(5), "waiting"),
            (RevisePhase::Done, "done"),
            (RevisePhase::Failed, "failed"),
        ] {
            job.phase = phase;
            assert_eq!(state_name(true, &job, d(16)), name, "{phase:?}");
        }
        // A finished day before today: today's revision has not started.
        for phase in [RevisePhase::Done, RevisePhase::Failed] {
            job.phase = phase;
            assert_eq!(state_name(true, &job, d(17)), "idle", "{phase:?}");
        }
    }
}
