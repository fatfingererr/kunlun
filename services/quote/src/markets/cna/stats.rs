//! [`FetchStats`]: the fetch statistics of the A-share runner, in memory only (a restart starts
//! them over). They live in the runner's [`Shared`](super::runner::Shared) and change under its
//! lock, at the runner's own steps: a round's start and end, every answer, a request a fallback
//! takes, a breaker opening, and the start of a day.
//!
//! | Part | Contents | Kept |
//! |---|---|---|
//! | [`RoundRecord`] | One finished round: kind, scheduled and actual start, end, symbols, spacing, effective cycle, the time its requests needed (`need_ms`), the largest delay of a slot (`max_late_ms`), the answers by outcome, requests a fallback took, first fetches, the regular boundaries it ran past, why it ended | The current and the previous trading day, at most [`MAX_ROUNDS`] |
//! | [`FetchRecord`] | One request of a symbol: start, job ([`FetchJob`]), source, outcome, duration, delay behind its slot, age of the newest complete bar | The newest [`RECENT_FETCHES`] of each symbol |
//! | [`SymbolDay`] | A symbol's requests of the day: count, answers with bars, failures, total and longest duration | The day |
//! | [`SourceDay`] | Each source's requests of the day by outcome (by its rank in the chain), their durations in the buckets of [`LATENCY_BUCKETS_MS`] and an open last one, its breaker's openings | The day |
//! | [`DayCounters`] | The market's requests of the day, the regular boundaries skipped, the seconds rounds were stretched, the most active symbols, the requests a fallback took, the capacity warning | The day |
//!
//! **Counting.** Every request to a source is one request: a request the primary failed and the
//! same request answered by a fallback are two, three when the first fallback failed it too. A
//! request a fallback took counts once in `primary_failed` or `primary_paused`, however many
//! fallbacks it reached. Outcomes are named as in the fetch log (`ok`,
//! `unknown`, `empty`, `anomaly`, `blocked`), so an answer with bars that lags the schedule is
//! `ok` here; the counts of a round are those of `round.done`, where it is an anomaly. A symbol's
//! `failed` requests are its `anomaly` and `blocked` ones. Durations are by the service's clock.
//!
//! **Time needed** (`need_ms`): every fetch that ends while a round runs adds
//! `max(min_interval_ms, duration)` to it, where the duration includes the requests of the next
//! sources after a failed one (they take no pace token of their own); first fetches count like
//! the round's own slots. A history request runs beside the runner and adds only
//! `min_interval_ms`, the pace token it takes. Divided by the round budget
//! `cycle_s x (1 - reserve_pct / 100)` it is the round's time use; the wall time of a round says
//! little about it, since the slots are spread over the whole budget.
//!
//! **Delay** (`late_ms`): the start of a slot's request minus the slot's scheduled time; a slow
//! answer or a first fetch before it, or the pace token make a slot late.
//!
//! **Bar age** (`bar_lag_s`): for an answer with bars, its time minus the end of the newest
//! complete bar the symbol holds after it.
//!
//! **Percentiles** ([`SourceDay::percentile`]): the upper bound of the bucket that holds the rank,
//! at most the longest request; the open last bucket gives the longest request.
//!
//! **Capacity warning** ([`FetchStats::capacity_round`]): after [`CAPACITY_HIGH_ROUNDS`] regular
//! rounds in a row whose requests needed more than [`CAPACITY_HIGH_PCT`] % of the round budget of
//! `cycle_s`, the runner logs `quote.cna: fetch.capacity_high` at warn level, at most once a day.
//! Sweeps neither count nor break the series.
//!
//! **A new day** ([`FetchStats::start_day`]): rounds before the previous trading day are dropped,
//! the counts of the day start over, and each symbol keeps its newest fetches.
//!
//! **Next fetch** ([`next_fetches`]): a symbol still to be fetched in the running round at its
//! slot; every other active symbol at its place in the order of the next round, where a symbol
//! still to be fetched counts as successful at its slot. The second is an estimate: no jitter, and
//! the next round's spacing from the symbols active now.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use chrono::NaiveTime;

use kunlun_common::quote::admin::{
    FetchLatency, FetchRecent, FetchRound, FetchSourceDay, FetchSymbolDay, MAX_FETCH_LATENCY_BUCKETS, MAX_FETCH_RECENT,
    MAX_FETCH_ROUNDS,
};

use super::runner::RoundStats;
use super::schedule::{round_order, RoundKind};

/// Upper bounds (milliseconds, inclusive) of the duration buckets; one more bucket holds the
/// longer requests.
pub const LATENCY_BUCKETS_MS: [u64; 7] = [100, 200, 500, 1_000, 2_000, 5_000, 10_000];
/// Number of duration buckets, the open last one included.
pub const LATENCY_BUCKETS: usize = LATENCY_BUCKETS_MS.len() + 1;
/// Newest fetches kept per symbol.
pub const RECENT_FETCHES: usize = 10;
/// Most finished rounds kept.
pub const MAX_ROUNDS: usize = 128;

// What the statistics keep fits the limits of the K31 fetch status.
const _: () = assert!(
    LATENCY_BUCKETS <= MAX_FETCH_LATENCY_BUCKETS
        && RECENT_FETCHES <= MAX_FETCH_RECENT
        && MAX_ROUNDS <= MAX_FETCH_ROUNDS
);
/// Share (percent) of the round budget above which a round's time use counts as high.
pub const CAPACITY_HIGH_PCT: u64 = 85;
/// Regular rounds in a row with a high time use that trigger the capacity warning.
pub const CAPACITY_HIGH_ROUNDS: u32 = 3;

/// What a request was for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FetchJob {
    /// First fetch of a newly active symbol.
    First,
    /// A slot of a regular round.
    Round,
    /// A slot of the break or the close sweep.
    Sweep,
    /// The history fetch of a newly active symbol.
    History,
}

impl FetchJob {
    /// Name in views.
    pub const fn as_str(self) -> &'static str {
        match self {
            FetchJob::First => "first",
            FetchJob::Round => "round",
            FetchJob::Sweep => "sweep",
            FetchJob::History => "history",
        }
    }
}

/// One request of a symbol.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRecord {
    /// Start of the request (UTC unix microseconds).
    pub t_us: i64,
    /// What it was for.
    pub job: FetchJob,
    /// Name of the source asked.
    pub source: &'static str,
    /// Outcome name of the fetch log.
    pub outcome: &'static str,
    /// Duration (milliseconds).
    pub ms: u64,
    /// Start minus the scheduled time of the slot (milliseconds); `None` outside a round's slot.
    pub late_ms: Option<u64>,
    /// Time of an answer with bars minus the end of the newest complete bar (seconds); `None`
    /// for other answers.
    pub bar_lag_s: Option<i64>,
}

impl FetchRecord {
    /// The record for views.
    pub fn view(&self) -> FetchRecent {
        FetchRecent {
            t_us: self.t_us,
            job: self.job.as_str().to_string(),
            source: self.source.to_string(),
            outcome: self.outcome.to_string(),
            ms: self.ms,
            late_ms: self.late_ms,
            bar_lag_s: self.bar_lag_s,
        }
    }
}

/// Whether an outcome name is a failure (`anomaly` or `blocked`).
fn failed(outcome: &str) -> bool {
    matches!(outcome, "anomaly" | "blocked")
}

/// A symbol's requests of the day.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SymbolDay {
    /// Requests.
    pub fetches: u64,
    /// Answers with bars.
    pub ok: u64,
    /// Anomalies and blocking statuses.
    pub failed: u64,
    /// Total duration (milliseconds).
    pub sum_ms: u64,
    /// Longest duration (milliseconds).
    pub max_ms: u64,
}

impl SymbolDay {
    /// Count one request with `outcome` that took `ms`.
    pub fn add(&mut self, outcome: &str, ms: u64) {
        self.fetches += 1;
        self.ok += u64::from(outcome == "ok");
        self.failed += u64::from(failed(outcome));
        self.sum_ms = self.sum_ms.saturating_add(ms);
        self.max_ms = self.max_ms.max(ms);
    }

    /// Average duration (milliseconds); `None` without requests.
    pub fn avg_ms(&self) -> Option<u64> {
        (self.fetches > 0).then(|| self.sum_ms / self.fetches)
    }

    /// The counts for views.
    pub fn view(&self) -> FetchSymbolDay {
        FetchSymbolDay {
            fetches: self.fetches,
            ok: self.ok,
            failed: self.failed,
            avg_ms: self.avg_ms(),
            max_ms: self.max_ms,
        }
    }
}

/// Bucket of a request that took `ms`: the first whose bound is at least `ms`, else the open last
/// one.
pub fn latency_bucket(ms: u64) -> usize {
    LATENCY_BUCKETS_MS
        .iter()
        .position(|b| ms <= *b)
        .unwrap_or(LATENCY_BUCKETS_MS.len())
}

/// A source's requests of the day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceDay {
    /// Answers with bars.
    pub ok: u64,
    /// Unknown-symbol answers.
    pub unknown: u64,
    /// Answers without bars.
    pub empty: u64,
    /// Anomalies.
    pub anomaly: u64,
    /// Blocking statuses.
    pub blocked: u64,
    /// Requests per duration bucket ([`latency_bucket`]).
    pub buckets: [u64; LATENCY_BUCKETS],
    /// Longest duration (milliseconds).
    pub max_ms: u64,
    /// Times the source's breaker opened.
    pub trips: u64,
}

impl SourceDay {
    /// Count one request with `outcome` that took `ms`.
    pub fn add(&mut self, outcome: &str, ms: u64) {
        let slot = match outcome {
            "ok" => &mut self.ok,
            "unknown" => &mut self.unknown,
            "empty" => &mut self.empty,
            "blocked" => &mut self.blocked,
            _ => &mut self.anomaly,
        };
        *slot += 1;
        self.buckets[latency_bucket(ms)] += 1;
        self.max_ms = self.max_ms.max(ms);
    }

    /// Requests counted.
    pub fn requests(&self) -> u64 {
        self.buckets.iter().sum()
    }

    /// The `pct` percentile of the durations (see the module documentation); `None` without
    /// requests.
    pub fn percentile(&self, pct: u64) -> Option<u64> {
        let n = self.requests();
        if n == 0 {
            return None;
        }
        let rank = (n.saturating_mul(pct.min(100))).div_ceil(100).max(1);
        let mut seen = 0u64;
        for (i, count) in self.buckets.iter().enumerate() {
            seen += count;
            if seen >= rank {
                return Some(LATENCY_BUCKETS_MS.get(i).map_or(self.max_ms, |b| (*b).min(self.max_ms)));
            }
        }
        Some(self.max_ms)
    }

    /// The counts for views.
    pub fn view(&self) -> FetchSourceDay {
        let any = self.requests() > 0;
        let bounds = LATENCY_BUCKETS_MS.iter().map(|b| Some(*b)).chain([None]);
        FetchSourceDay {
            ok: self.ok,
            unknown: self.unknown,
            empty: self.empty,
            anomaly: self.anomaly,
            blocked: self.blocked,
            trips: self.trips,
            latency_ms: FetchLatency {
                p50: self.percentile(50),
                p95: self.percentile(95),
                max: any.then_some(self.max_ms),
                buckets: bounds.zip(self.buckets).collect(),
            },
        }
    }
}

/// The market's counts of the day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DayCounters {
    /// Requests to the sources.
    pub requests: u64,
    /// Regular boundaries skipped because a round still ran.
    pub overruns: u64,
    /// Seconds the regular rounds were stretched beyond `cycle_s`, summed.
    pub stretched_s: u64,
    /// Most active symbols.
    pub max_active: usize,
    /// Requests a fallback took because the primary's answer failed.
    pub primary_failed: u64,
    /// Requests a fallback took because the primary's breaker was open.
    pub primary_paused: u64,
    /// Regular rounds in a row with a high time use.
    pub high_streak: u32,
    /// When the capacity warning was logged (UTC unix microseconds).
    pub capacity_high_us: Option<i64>,
}

/// One finished round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoundRecord {
    /// Trading day of the round (`YYYYMMDD`).
    pub trading_day: u32,
    /// Kind.
    pub kind: RoundKind,
    /// Scheduled start (local).
    pub at: NaiveTime,
    /// Actual start (UTC unix microseconds).
    pub started_us: i64,
    /// End.
    pub ended_us: i64,
    /// Symbols of the round.
    pub symbols: usize,
    /// Spacing of the slots (milliseconds).
    pub spacing_ms: u64,
    /// Effective cycle the round was planned with (seconds).
    pub effective_cycle_s: u32,
    /// Time the requests made while it ran needed (milliseconds).
    pub need_ms: u64,
    /// Largest delay of a slot behind its schedule (milliseconds).
    pub max_late_ms: u64,
    /// Answers of its slots by outcome, as in `round.done`.
    pub stats: RoundStats,
    /// Requests a fallback took while it ran.
    pub fallback: u32,
    /// First fetches made while it ran.
    pub first: u32,
    /// Regular boundaries it ran past.
    pub overrun_skipped: u32,
    /// Why it ended: `done`, `deadline`, `sweep_due`, `holiday`, `calendar`, `day_end`.
    pub end: &'static str,
}

impl RoundRecord {
    /// The round for views.
    pub fn view(&self) -> FetchRound {
        FetchRound {
            trading_day: self.trading_day,
            kind: self.kind.as_str().to_string(),
            at: self.at.format("%H:%M:%S").to_string(),
            started_us: self.started_us,
            ended_us: self.ended_us,
            symbols: u32::try_from(self.symbols).unwrap_or(u32::MAX),
            spacing_ms: self.spacing_ms,
            effective_cycle_s: self.effective_cycle_s,
            need_ms: self.need_ms,
            max_late_ms: self.max_late_ms,
            ok: self.stats.ok,
            unknown: self.stats.unknown,
            empty: self.stats.empty,
            anomaly: self.stats.anomaly,
            skipped: self.stats.skipped,
            fallback: self.fallback,
            first: self.first,
            overrun_skipped: self.overrun_skipped,
            end: self.end.to_string(),
        }
    }
}

/// The fetch statistics of the market (see the module documentation).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchStats {
    /// Finished rounds of the current and the previous trading day, oldest first.
    pub rounds: VecDeque<RoundRecord>,
    /// Each symbol's newest fetches, oldest first.
    pub recent: BTreeMap<String, VecDeque<FetchRecord>>,
    /// Each symbol's requests of the day.
    pub symbols: BTreeMap<String, SymbolDay>,
    /// Each source's requests of the day, by its rank in the chain (0 the primary).
    pub sources: Vec<SourceDay>,
    /// The market's counts of the day.
    pub day: DayCounters,
    /// Since when the counts of the day run (UTC unix microseconds).
    pub since_us: i64,
}

impl FetchStats {
    /// Empty statistics counting from `since_us`.
    pub fn new(since_us: i64) -> Self {
        Self {
            since_us,
            ..Self::default()
        }
    }

    /// The counts of the source of rank `rank` (empty before its first request).
    pub fn source(&self, rank: usize) -> SourceDay {
        self.sources.get(rank).cloned().unwrap_or_default()
    }

    fn source_mut(&mut self, rank: usize) -> &mut SourceDay {
        if self.sources.len() <= rank {
            self.sources.resize_with(rank + 1, SourceDay::default);
        }
        &mut self.sources[rank]
    }

    /// Count one request of `symbol` to the source of rank `rank`.
    pub fn record(&mut self, symbol: &str, rank: usize, rec: FetchRecord) {
        self.day.requests += 1;
        self.source_mut(rank).add(rec.outcome, rec.ms);
        match self.symbols.get_mut(symbol) {
            Some(d) => d.add(rec.outcome, rec.ms),
            None => {
                let mut d = SymbolDay::default();
                d.add(rec.outcome, rec.ms);
                self.symbols.insert(symbol.to_string(), d);
            }
        }
        let ring = self.recent.entry(symbol.to_string()).or_default();
        if ring.len() >= RECENT_FETCHES {
            ring.pop_front();
        }
        ring.push_back(rec);
    }

    /// Count a request a fallback took for `reason` (`primary_failed` or `primary_paused`).
    pub fn note_fallback(&mut self, reason: &str) {
        match reason {
            "primary_failed" => self.day.primary_failed += 1,
            "primary_paused" => self.day.primary_paused += 1,
            _ => {}
        }
    }

    /// Count an opening of the breaker of the source of rank `rank`.
    pub fn note_trip(&mut self, rank: usize) {
        self.source_mut(rank).trips += 1;
    }

    /// Note `n` active symbols.
    pub fn note_active(&mut self, n: usize) {
        self.day.max_active = self.day.max_active.max(n);
    }

    /// Keep a finished round; the oldest goes beyond [`MAX_ROUNDS`].
    pub fn push_round(&mut self, rec: RoundRecord) {
        while self.rounds.len() >= MAX_ROUNDS {
            self.rounds.pop_front();
        }
        self.rounds.push_back(rec);
    }

    /// A regular round needed `need_ms` of `budget_ms` and ended at `now_us`; returns the rounds
    /// in a row with a high time use when the capacity warning is due now (see the module
    /// documentation).
    pub fn capacity_round(&mut self, need_ms: u64, budget_ms: u64, now_us: i64) -> Option<u32> {
        let d = &mut self.day;
        if need_ms.saturating_mul(100) > budget_ms.saturating_mul(CAPACITY_HIGH_PCT) {
            d.high_streak += 1;
        } else {
            d.high_streak = 0;
        }
        if d.high_streak >= CAPACITY_HIGH_ROUNDS && d.capacity_high_us.is_none() {
            d.capacity_high_us = Some(now_us);
            return Some(d.high_streak);
        }
        None
    }

    /// Start a new day at `since_us`: keep the rounds of trading day `keep_from` (`YYYYMMDD`) and
    /// later, start the counts of the day over.
    pub fn start_day(&mut self, keep_from: u32, since_us: i64) {
        self.rounds.retain(|r| r.trading_day >= keep_from);
        self.symbols.clear();
        self.sources.clear();
        self.day = DayCounters::default();
        self.since_us = since_us;
    }
}

/// When each symbol is fetched next (see the module documentation): `pending` maps the symbols
/// still to be fetched in the running round to their slot; `next` lists the symbols of the next
/// round as `(symbol, tier, last success)`, which starts at `start_us` (`None` when none is known)
/// with `spacing_ms` between its slots. Returns each symbol's time with whether it is an estimate;
/// a symbol in neither has no entry.
pub fn next_fetches(
    pending: &BTreeMap<String, i64>,
    mut next: Vec<(String, u8, Option<i64>)>,
    start_us: Option<i64>,
    spacing_ms: u64,
) -> BTreeMap<String, (i64, bool)> {
    let mut out: BTreeMap<String, (i64, bool)> = pending.iter().map(|(s, at)| (s.clone(), (*at, false))).collect();
    let Some(start) = start_us else {
        return out;
    };
    for entry in &mut next {
        if let Some(at) = pending.get(&entry.0) {
            entry.2 = Some(*at);
        }
    }
    round_order(&mut next);
    let d = i64::try_from(spacing_ms).unwrap_or(i64::MAX).saturating_mul(1_000);
    for (i, (s, _, _)) in next.into_iter().enumerate() {
        let at = start.saturating_add(d.saturating_mul(i64::try_from(i).unwrap_or(i64::MAX)));
        out.entry(s).or_insert((at, true));
    }
    out
}

/// The `max` symbols a fetch status lists out of `symbols`, each `(symbol, active, start of its
/// last fetch)`: the active ones first, then the most recently fetched, then by symbol.
pub fn listed_symbols(mut symbols: Vec<(&str, bool, Option<i64>)>, max: usize) -> BTreeSet<&str> {
    symbols.sort_by(|a, b| b.1.cmp(&a.1).then(b.2.cmp(&a.2)).then(a.0.cmp(b.0)));
    symbols.into_iter().take(max).map(|(s, _, _)| s).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(t_us: i64, outcome: &'static str, ms: u64) -> FetchRecord {
        FetchRecord {
            t_us,
            job: FetchJob::Round,
            source: "eastmoney",
            outcome,
            ms,
            late_ms: Some(0),
            bar_lag_s: None,
        }
    }

    fn round(day: u32, at: u32) -> RoundRecord {
        RoundRecord {
            trading_day: day,
            kind: RoundKind::Regular,
            at: NaiveTime::from_hms_opt(9, 35, 30).unwrap() + chrono::Duration::seconds(i64::from(at)),
            started_us: 1,
            ended_us: 2,
            symbols: 3,
            spacing_ms: 90_000,
            effective_cycle_s: 300,
            need_ms: 3_000,
            max_late_ms: 0,
            stats: RoundStats::default(),
            fallback: 0,
            first: 0,
            overrun_skipped: 0,
            end: "done",
        }
    }

    #[test]
    fn buckets_and_percentiles() {
        let bucket: Vec<usize> = [0, 100, 101, 200, 999, 1_000, 10_000, 10_001, u64::MAX]
            .iter()
            .map(|ms| latency_bucket(*ms))
            .collect();
        assert_eq!(bucket, [0, 0, 1, 1, 3, 3, 6, 7, 7]);
        let mut d = SourceDay::default();
        assert_eq!((d.percentile(50), d.percentile(95)), (None, None));
        assert_eq!(d.view().latency_ms.max, None);
        for _ in 0..90 {
            d.add("ok", 50);
        }
        for _ in 0..10 {
            d.add("anomaly", 3_000);
        }
        assert_eq!(d.requests(), 100);
        assert_eq!((d.ok, d.anomaly, d.max_ms), (90, 10, 3_000));
        assert_eq!(d.percentile(50), Some(100), "the bucket's bound");
        assert_eq!(d.percentile(90), Some(100));
        assert_eq!(
            d.percentile(95),
            Some(3_000),
            "the bucket of 5 s, but never above the longest request"
        );
        assert_eq!(d.percentile(100), Some(3_000));
        // Every request below the first bound: the longest request caps it.
        let mut fast = SourceDay::default();
        fast.add("empty", 1);
        fast.add("unknown", 2);
        assert_eq!(
            (fast.percentile(50), fast.percentile(95), fast.empty, fast.unknown),
            (Some(2), Some(2), 1, 1)
        );
        // The open last bucket gives the longest request.
        let mut slow = SourceDay::default();
        slow.add("blocked", 20_000);
        assert_eq!((slow.percentile(50), slow.blocked), (Some(20_000), 1));
        let v = d.view();
        assert_eq!(v.latency_ms.buckets.len(), LATENCY_BUCKETS);
        assert_eq!(v.latency_ms.buckets[0], (Some(100), 90));
        assert_eq!(v.latency_ms.buckets[5], (Some(5_000), 10));
        assert_eq!(v.latency_ms.buckets[7], (None, 0));
        assert_eq!(
            (v.latency_ms.p50, v.latency_ms.p95, v.latency_ms.max),
            (Some(100), Some(3_000), Some(3_000))
        );
    }

    #[test]
    fn each_symbol_keeps_its_newest_fetches_and_the_counts_of_the_day() {
        let mut s = FetchStats::new(7);
        for i in 0..12 {
            let outcome = if i % 4 == 3 { "anomaly" } else { "ok" };
            s.record(
                "600519",
                if i == 11 { 1 } else { 0 },
                rec(i, outcome, 100 + u64::try_from(i).unwrap()),
            );
        }
        s.record("000001", 0, rec(50, "blocked", 6_000));
        let ring: Vec<i64> = s.recent["600519"].iter().map(|r| r.t_us).collect();
        assert_eq!(ring, (2..12).collect::<Vec<i64>>(), "the newest ten, oldest first");
        let d = s.symbols["600519"];
        assert_eq!((d.fetches, d.ok, d.failed, d.max_ms), (12, 9, 3, 111));
        assert_eq!(d.avg_ms(), Some((100..112).sum::<u64>() / 12));
        assert_eq!(
            s.symbols["000001"].view(),
            FetchSymbolDay {
                fetches: 1,
                ok: 0,
                failed: 1,
                avg_ms: Some(6_000),
                max_ms: 6_000
            }
        );
        assert_eq!(SymbolDay::default().avg_ms(), None);
        assert_eq!(
            (
                s.day.requests,
                s.source(0).requests(),
                s.source(1).requests(),
                s.source(2).requests()
            ),
            (13, 12, 1, 0)
        );
        assert_eq!(
            (
                s.sources[0].ok,
                s.sources[0].anomaly,
                s.sources[0].blocked,
                s.sources[1].anomaly
            ),
            (9, 2, 1, 1)
        );
        s.note_fallback("primary_failed");
        s.note_fallback("primary_paused");
        s.note_fallback("primary_paused");
        s.note_fallback("other");
        s.note_trip(1);
        s.note_trip(2);
        s.note_active(5);
        s.note_active(3);
        assert_eq!(
            (
                s.day.primary_failed,
                s.day.primary_paused,
                s.sources[1].trips,
                s.sources[0].trips,
                s.day.max_active
            ),
            (1, 2, 1, 0, 5)
        );
        assert_eq!(
            (s.sources.len(), s.source(2).trips, s.source(2).requests()),
            (3, 1, 0),
            "a source counted before its first request"
        );
        let v = s.recent["600519"].back().unwrap().view();
        assert_eq!(
            (v.job.as_str(), v.source.as_str(), v.outcome.as_str(), v.ms, v.late_ms),
            ("round", "eastmoney", "anomaly", 111, Some(0))
        );
        // A new day: the counts start over, the newest fetches stay.
        s.start_day(20261102, 99);
        assert!(s.symbols.is_empty() && s.sources.is_empty());
        assert_eq!(
            (s.day.clone(), s.source(0), s.source(1), s.since_us),
            (DayCounters::default(), SourceDay::default(), SourceDay::default(), 99)
        );
        assert_eq!(s.recent["600519"].len(), RECENT_FETCHES);
    }

    #[test]
    fn rounds_of_today_and_the_previous_trading_day() {
        let mut s = FetchStats::default();
        for i in 0..48 {
            s.push_round(round(20261030, i));
        }
        for i in 0..48 {
            s.push_round(round(20261102, i));
        }
        s.push_round(round(20261103, 0));
        assert_eq!(s.rounds.len(), 97);
        // Wednesday: Monday's rounds go, Tuesday's stay.
        s.start_day(20261103, 1);
        assert_eq!(s.rounds.len(), 1);
        for i in 0..200 {
            s.push_round(round(20261104, i));
        }
        assert_eq!(s.rounds.len(), MAX_ROUNDS);
        assert_eq!(
            s.rounds.front().map(|r| r.at),
            Some(round(20261104, 72).at),
            "the oldest went first"
        );
        let v = round(20261104, 0).view();
        assert_eq!(
            (v.kind.as_str(), v.at.as_str(), v.trading_day, v.need_ms, v.end.as_str()),
            ("regular", "09:35:30", 20261104, 3_000, "done")
        );
    }

    #[test]
    fn the_capacity_warning_comes_once_a_day_after_three_high_rounds() {
        let mut s = FetchStats::default();
        let budget = 270_000;
        assert_eq!(s.capacity_round(229_500, budget, 1), None, "85 % is not above");
        assert_eq!(s.capacity_round(229_501, budget, 2), None);
        assert_eq!(s.capacity_round(250_000, budget, 3), None);
        assert_eq!(
            s.capacity_round(100_000, budget, 4),
            None,
            "a low round breaks the series"
        );
        assert_eq!(s.day.high_streak, 0);
        assert_eq!(s.capacity_round(300_000, budget, 5), None);
        assert_eq!(s.capacity_round(300_000, budget, 6), None);
        assert_eq!(s.capacity_round(300_000, budget, 7), Some(3));
        assert_eq!(s.day.capacity_high_us, Some(7));
        assert_eq!(s.capacity_round(300_000, budget, 8), None, "once a day");
        assert_eq!(s.capacity_round(300_000, budget, 9), None);
        assert_eq!(s.day.capacity_high_us, Some(7));
        s.start_day(20261103, 10);
        assert_eq!(s.capacity_round(300_000, budget, 11), None);
        assert_eq!(s.capacity_round(300_000, budget, 12), None);
        assert_eq!(s.capacity_round(300_000, budget, 13), Some(3), "again on the next day");
    }

    #[test]
    fn next_fetches_follow_the_running_round_then_the_next_round_order() {
        let s = |x: &str| x.to_string();
        // Running round: 300750 and 600519 still to come; 000001 already fetched at 100.
        let pending = BTreeMap::from([(s("300750"), 1_000_000), (s("600519"), 2_000_000)]);
        let next = vec![
            (s("000001"), 3, Some(100)),
            (s("300750"), 3, Some(50)),
            (s("600519"), 3, None),
            (s("601318"), 1, Some(900_000_000)),
        ];
        let out = next_fetches(&pending, next, Some(10_000_000), 2_000);
        assert_eq!(out[&s("300750")], (1_000_000, false));
        assert_eq!(out[&s("600519")], (2_000_000, false));
        // The next round: tier 1 first, then the most behind (a pending symbol counts at its slot).
        assert_eq!(out[&s("601318")], (10_000_000, true));
        assert_eq!(out[&s("000001")], (12_000_000, true));
        assert_eq!(out.len(), 4);
        // Without a next round only the running round's slots are known.
        let out = next_fetches(&pending, vec![(s("000001"), 3, Some(100))], None, 2_000);
        assert_eq!((out.len(), out.get("000001")), (2, None));
    }

    #[test]
    fn a_long_symbol_list_keeps_the_active_then_the_recently_fetched() {
        let symbols = vec![
            ("000001", false, Some(500)),
            ("000002", true, None),
            ("300750", false, Some(900)),
            ("600519", true, Some(100)),
            ("601318", false, None),
            ("688981", false, Some(900)),
        ];
        let listed = |max| listed_symbols(symbols.clone(), max).into_iter().collect::<Vec<_>>();
        assert_eq!(listed(2), ["000002", "600519"], "the active ones first");
        assert_eq!(
            listed(3),
            ["000002", "300750", "600519"],
            "then the most recently fetched, by symbol on a tie"
        );
        assert_eq!(listed(5), ["000001", "000002", "300750", "600519", "688981"]);
        assert_eq!(listed(9).len(), 6);
        // More active symbols than room: the most recently fetched of them.
        let active = vec![
            ("000001", true, Some(1)),
            ("000002", true, Some(3)),
            ("000003", true, None),
        ];
        assert_eq!(listed_symbols(active, 1).into_iter().collect::<Vec<_>>(), ["000002"]);
    }
}
