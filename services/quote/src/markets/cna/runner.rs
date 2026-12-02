//! The A-share fetch task: one task per service, one request at a time.
//!
//! Each turn of the loop:
//!
//! 1. **Housekeeping** ([`CnaModule::tick`]): at a new local date the day's state starts over
//!    (calendar, holiday detection, rounds; bars older than the previous trading day are
//!    dropped) and `non_trading_day` is announced on a listed holiday. A change of the trading
//!    calendar during the day ([`CnaModule::calendar_changed`]) is applied at once: a trading day
//!    that became a holiday is announced and its rounds stop; a holiday that became a trading day
//!    gets its remaining rounds. A day that the calendar
//!    calls a trading day is judged closed when, after `holiday_probe_after`, the first
//!    `holiday_probe_n` answers all ended on an earlier day and none showed today's bars. A
//!    change of the market state (open, break, closed, non-trading) is announced with
//!    `market_state` and the market's freshness deadline. A finished round is closed out (the
//!    close sweep announces `session_closed` after the day's last bars); a due round starts.
//! 2. **What next** ([`CnaModule::next_step`]), in priority order: the pace (one request per
//!    `min_interval_ms`, shared by everything); the breakers (wait while every source is paused,
//!    until the earliest pause ends; the after-close revision goes on, its source is not in the
//!    chain); first fetches of newly active symbols; the next slot of the running round; the
//!    after-close revision's next symbol ([`super::revise`]); the history work of newly active
//!    symbols (see below); otherwise wait for the next round, a session boundary, midnight, a
//!    history retry, the revision's start or retry, or a newly active symbol.
//! 3. **Fetch** ([`CnaModule::fetch`]) and apply the answer: before a symbol's first fetch of the
//!    run its stored bars are loaded ([`CnaModule::seed`]); normalized bars go into the bar
//!    state, every new or changed bar of the answer goes out as one update, after the state
//!    changed, and is queued for the store together with the request's fetch-log row. Unknown
//!    symbols are announced once and asked for again every 12th round; a source anomaly counts
//!    toward the breaker, whose opening and closing are announced.
//!
//! Rounds ([`next_round`]): regular rounds at the cycle boundaries of a trading day, the break
//! sweep (due until the next window opens) and the close sweep (due until
//! `close_sweep_deadline`). A regular round fetches the active symbols by tier and, within a
//! tier, the most behind first, spaced `max(min_interval, effective_cycle x (1 - reserve) / N)`
//! apart with jitter; a sweep spaces them by `min_interval`. A sweep that becomes due ends a
//! running regular round. A
//! regular round that is still running at the next boundaries makes them be skipped
//! (`round_overrun_total`); with `overflow = "stretch"` the effective cycle grows to whole
//! cycles. Rounds already past when the service starts are not run, except a sweep that is
//! still due, which waits `settle_s` so that subscribers can reconnect first. Symbols that become
//! active are fetched at once (first fetches), at any time of any day.
//!
//! An answer during a session of a day that already showed today's bars, whose newest bar
//! lags the schedule by more than `lag_tolerance_bars`, counts as an anomaly (`lag`): the
//! source serves stale data.
//!
//! **History** (`history_bars` > 0, with a store): a symbol that becomes active (a first
//! subscriber, the watchlist, or a subscription restored at startup) is compared with the store
//! once its first fetch is done: when the store holds the history window
//! ([`super::schedule::history_window_start`], [`super::schedule::history_covered`]) nothing
//! more happens; otherwise one history request goes along the chain like any other (timeout
//! `history_timeout_ms`), asking each source for `history_bars` bars at most what it serves
//! ([`super::source::CnaBarSource::max_bars`], [`CnaModule::history_datalen`]); the first source
//! that answers completes the symbol's history. The complete bars of the answer that end before
//! the oldest bar in memory are upserted into the store with the revision rule of
//! [`super::state::revise`] and the rank rule of [`super::state::may_revise`] against the stored
//! rows, in chunks of [`HISTORY_WRITE_CHUNK`]; nothing of it is pushed and the bars in memory do
//! not change (newer bars stay with the regular fetches). The comparison and the request run
//! beside the runner, one at a time, so a long answer never holds up a round: a request takes
//! the pace token like any other and starts only while some source's breaker lets it and no
//! regular fetch is due within `min_interval_ms`, at any time of any day. Its outcomes count for
//! the breakers; when every source it reached failed, it is tried again after
//! [`super::schedule::history_retry_s`]. A symbol whose history was fetched is not fetched again
//! in the same run; after a restart, or when it becomes active again, it is compared with the
//! store again. The window compared with the store is the smallest history request of the chain
//! ([`CnaModule::history_window`]), so whichever source answers covers it and a store holding
//! more bars than that is covered too: a symbol is never asked again for a window no source of
//! the chain can serve.
//!
//! **Sources**: a chain of ranked sources (rank 0 the primary, then the fallbacks of
//! `[markets.cna.source] fallback`), each with its own breaker, request timeout and clock
//! ([`Shared::next_allowed`]):
//!
//! - A request goes to the first source in chain order whose breaker lets it: closed, or the one
//!   probe of a half-open breaker. A source whose breaker is open is skipped without a request.
//! - When that source's answer fails as a request (transport, HTTP status, blocking, unreadable
//!   body), the same request goes on to the next source whose breaker lets it, in the same slot
//!   and without another pace token; a lagging answer is a proper answer and goes no further.
//! - A half-open breaker's probe is never a request of its own: it is the next request that
//!   reaches that source in chain order. While the primary answers, a paused fallback costs no
//!   request; while every breaker is open the runner waits for the earliest end of the pauses.
//! - Each answer counts for the breaker of the source that gave it. A pause is announced
//!   (`source_degraded`, with the earliest time a source may be asked again) only when every
//!   source is paused, and its end (`source_recovered`) when one breaker closes.
//! - The active source is the first one whose breaker lets a request; each change of it is
//!   logged (`source.fallback`, `source.primary`) and counted (`source_switch_total`).
//! - Updates, stored bars and fetch-log rows name the source that answered. A complete bar
//!   changes only by an answer of a source that may revise it ([`super::state::may_revise`]):
//!   the primary corrects any complete bar, a fallback only those of the fallbacks after it (or
//!   of a source outside the chain), so a single failed request does not make complete bars
//!   flip between sources; forming bars change with every answer. No source of the chain
//!   changes a complete bar the exchange source gave, in memory or in the store.
//!
//! **Order within a round**: by tier (1 first; the core hands each symbol's tier over from the
//! registry, see [`super::schedule::round_order`]), then the most behind first. A changed tier
//! applies from the next round on. First fetches and history fetches keep their places.
//!
//! **Statistics** ([`super::stats`]): every round's start and end, every answer, every request
//! a fallback takes and every breaker opening update the fetch statistics under the same lock;
//! three regular rounds in a row whose requests needed more than 85 % of the round budget log
//! `fetch.capacity_high` (warn), at most once a day.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;

use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use kunlun_common::quote::cna::{CnaBar, CNA_MARKET};
use kunlun_common::quote::sub::{MarketEvent, MarketPhase, Notice};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use super::breaker::{Breaker, BreakerState, Gate};
use super::calendar::looks_closed;
use super::revise::{ReviseJob, RevisePick};
use super::schedule::{
    bar_ends, bars_between, effective_cycle_s, gap_datalen, history_covered, history_retry_s, history_window_start,
    moment, regular_datalen, round_budget_ms, round_order, slot_offset_ms, spacing_ms, Moment, Round, RoundKind,
    TokenBucket, MAX_DAYS_AHEAD,
};
use super::source::{
    clock_now, normalize, AnomalyKind, BarFetch, FetchOutcome, Normalized, RawBar, CLOCK_SKEW_WARN_MS,
};
use super::state::{may_revise, revise, Applied, History, SymbolState};
use super::stats::{FetchJob, FetchRecord, FetchStats, RoundRecord, CAPACITY_HIGH_PCT};
use super::{phase_name, rank_u8, stored_bar, CnaModule};
use crate::config::{BreakerConfig, CnaConfig, Overflow};
use crate::core::module::ModuleCtx;
use crate::metrics::QuoteMetrics;
use crate::store::rows::{clip_detail, BarRow, FetchLogRow};

/// Rounds an unknown symbol is skipped before it is asked for again.
pub const UNKNOWN_SKIP_ROUNDS: u32 = 11;
/// Answers without bars in a row after which a symbol is reported as possibly suspended.
pub const EMPTY_WARN_STREAK: u32 = 3;
/// Extra time over a request's timeout after which it is abandoned.
pub(crate) const FETCH_GRACE: Duration = Duration::from_millis(1_000);
/// Bars of a history fetch queued for the store per write (one transaction each).
pub const HISTORY_WRITE_CHUNK: usize = 100;

/// Counts of one round.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RoundStats {
    /// Answers with bars.
    pub ok: u32,
    /// Unknown-symbol answers.
    pub unknown: u32,
    /// Answers without bars.
    pub empty: u32,
    /// Anomalies.
    pub anomaly: u32,
    /// Symbols left out (inactive, or unknown and waiting).
    pub skipped: u32,
    /// New bars.
    pub new_bars: u32,
    /// Changed bars.
    pub changed_bars: u32,
}

/// A running round.
#[derive(Debug, Clone)]
pub struct RoundRun {
    /// Kind.
    pub kind: RoundKind,
    /// Scheduled start (local).
    pub at: NaiveTime,
    /// Actual start (UTC unix microseconds).
    pub start_us: i64,
    /// Symbols in fetch order.
    pub list: Vec<String>,
    /// Offset of each fetch from the start (milliseconds).
    pub offsets_ms: Vec<u64>,
    /// Index of the next fetch.
    pub next: usize,
    /// Spacing (milliseconds).
    pub spacing_ms: u64,
    /// Counts so far.
    pub stats: RoundStats,
    /// Effective cycle the round was planned with (seconds).
    pub effective_cycle_s: u32,
    /// Trading day of the round (`YYYYMMDD`).
    pub trading_day: u32,
    /// Time the requests made while it runs needed so far (milliseconds; see [`super::stats`]).
    pub need_ms: u64,
    /// Largest delay of a slot's request behind its scheduled time so far (milliseconds).
    pub max_late_ms: u64,
    /// Requests a fallback took while it runs.
    pub fallback: u32,
    /// First fetches made while it runs.
    pub first: u32,
    /// Regular boundaries it ran past (set when it finishes).
    pub overrun_skipped: u32,
}

/// A finished round.
#[derive(Debug, Clone)]
pub struct RoundSummary {
    /// Kind.
    pub kind: RoundKind,
    /// Scheduled start (local).
    pub at: NaiveTime,
    /// Actual start.
    pub start_us: i64,
    /// End.
    pub end_us: i64,
    /// Symbols in the round.
    pub symbols: usize,
    /// Counts.
    pub stats: RoundStats,
}

/// One source of the chain in the runner's state: its breaker and its clock.
#[derive(Debug)]
pub struct SourceState {
    /// Its circuit breaker.
    pub breaker: Breaker,
    /// Local minus source clock (milliseconds), from its last answer with a source clock.
    pub skew_ms: Option<i64>,
    /// Whether the skew is beyond [`CLOCK_SKEW_WARN_MS`] (warned once).
    pub skew_warned: bool,
}

/// State shared by the runner and the module's other methods.
#[derive(Debug)]
pub struct Shared {
    /// Active symbols.
    pub active: BTreeSet<String>,
    /// Every symbol ever active, with its bars and fetch state.
    pub symbols: std::collections::BTreeMap<String, SymbolState>,
    /// Symbols waiting for their first fetch.
    pub first: VecDeque<String>,
    /// The sources of the chain by rank (0 the primary).
    pub sources: Vec<SourceState>,
    /// Rank of the active source as last noted (the first whose breaker lets a request); a
    /// change is logged and counted as a switch.
    pub serving: usize,
    /// Since when a fallback is the active source (UTC unix microseconds).
    pub on_fallback: Option<i64>,
    /// Whether `source_degraded` was announced and its end not yet.
    pub degraded: bool,
    /// Local date the day state belongs to.
    pub day: Option<NaiveDate>,
    /// Whether the calendar calls `day` a trading day.
    pub trading: bool,
    /// Whether `day` was judged closed from the answers.
    pub closed_detected: bool,
    /// Whether an answer of `day` showed bars of `day`.
    pub confirmed_open: bool,
    /// Day of the newest bar of each answer of `day` (for the holiday detection).
    pub newest_days: Vec<NaiveDate>,
    /// Last announced market state.
    pub phase: Option<MarketPhase>,
    /// Latest trading day whose close was announced.
    pub session_closed_day: Option<u32>,
    /// Regular rounds at or before this time of `day` are done or skipped.
    pub regular_done_through: Option<NaiveTime>,
    /// Day whose break sweep ran.
    pub break_swept: Option<NaiveDate>,
    /// Day whose close sweep ran.
    pub close_swept: Option<NaiveDate>,
    /// The running round.
    pub round: Option<RoundRun>,
    /// The last finished round.
    pub last_round: Option<RoundSummary>,
    /// Effective cycle (seconds).
    pub effective_cycle_s: u32,
    /// Rounds already due at startup wait until this time.
    pub not_before_us: i64,
    /// Local time of the first housekeeping (the start of the service).
    pub started_local: Option<NaiveDateTime>,
    /// Whether the day state was set up at least once.
    pub started: bool,
    /// Symbol whose history comparison or fetch is running.
    pub history_running: Option<String>,
    /// Fetch statistics.
    pub stats: FetchStats,
    /// The after-close revision of the latest day it started for.
    pub revise: ReviseJob,
}

impl Shared {
    /// State at startup (`now_us`) with one breaker of the settings of `breakers` per source of
    /// the chain, in rank order.
    pub fn new(cfg: &CnaConfig, now_us: i64, breakers: &[BreakerConfig]) -> Self {
        Self {
            active: BTreeSet::new(),
            symbols: std::collections::BTreeMap::new(),
            first: VecDeque::new(),
            sources: breakers
                .iter()
                .map(|b| SourceState {
                    breaker: Breaker::new(b),
                    skew_ms: None,
                    skew_warned: false,
                })
                .collect(),
            serving: 0,
            on_fallback: None,
            degraded: false,
            day: None,
            trading: false,
            closed_detected: false,
            confirmed_open: false,
            newest_days: Vec::new(),
            phase: None,
            session_closed_day: None,
            regular_done_through: None,
            break_swept: None,
            close_swept: None,
            round: None,
            last_round: None,
            effective_cycle_s: cfg.schedule.cycle_s,
            not_before_us: now_us.saturating_add(i64::from(cfg.schedule.settle_s) * 1_000_000),
            started_local: None,
            started: false,
            history_running: None,
            stats: FetchStats::new(now_us),
            revise: ReviseJob::default(),
        }
    }

    /// Whether the breaker of the source of `rank` lets a request at `now_us` (closed, half-open,
    /// or its pause over), without changing it.
    pub fn lets(&self, rank: usize, now_us: i64) -> bool {
        self.sources.get(rank).is_some_and(|s| match s.breaker.state() {
            BreakerState::Closed | BreakerState::HalfOpen => true,
            BreakerState::Open { until_us } => now_us >= until_us,
        })
    }

    /// The active source at `now_us`: the first in chain order whose breaker lets a request;
    /// `None` while every breaker is open.
    pub fn active_rank(&self, now_us: i64) -> Option<usize> {
        (0..self.sources.len()).find(|r| self.lets(*r, now_us))
    }

    /// Whether some source's breaker is closed: a source answers without waiting for a probe.
    pub fn any_closed(&self) -> bool {
        self.sources.iter().any(|s| s.breaker.state() == BreakerState::Closed)
    }

    /// Whether every source is in a pause (each breaker open).
    pub fn all_paused(&self) -> bool {
        self.sources
            .iter()
            .all(|s| matches!(s.breaker.state(), BreakerState::Open { .. }))
    }

    /// The earliest time a paused source may be asked again (`now_us` for one that is not
    /// paused).
    pub fn resume_at(&self, now_us: i64) -> i64 {
        self.sources
            .iter()
            .map(|s| match s.breaker.state() {
                BreakerState::Open { until_us } => until_us,
                BreakerState::Closed | BreakerState::HalfOpen => now_us,
            })
            .min()
            .unwrap_or(now_us)
    }

    /// What may be sent at `now_us`: go while some source's breaker lets a request (an ended
    /// pause turns half-open), else wait for the earliest end of the pauses.
    pub fn gate(&mut self, now_us: i64) -> Gate {
        let mut wait: Option<i64> = None;
        for s in &mut self.sources {
            match s.breaker.gate(now_us) {
                Gate::Go | Gate::Probe => {
                    return Gate::Go;
                }
                Gate::Wait(until) => {
                    wait = Some(wait.map_or(until, |w| w.min(until)));
                }
            }
        }
        Gate::Wait(wait.unwrap_or(now_us))
    }

    /// The first source from rank `from` on whose breaker lets a request at `now_us` (closed, or
    /// the one probe of a half-open breaker; an ended pause turns half-open): where a request
    /// goes, or goes on to after a failure. Sources whose breaker is open are skipped.
    pub fn next_allowed(&mut self, from: usize, now_us: i64) -> Option<usize> {
        for rank in from..self.sources.len() {
            if !matches!(self.sources[rank].breaker.gate(now_us), Gate::Wait(_)) {
                return Some(rank);
            }
        }
        None
    }
}

/// `kind: detail`, or `kind http status: detail` when there was a status: the reason of an
/// anomaly in logs, notices and the fetch log.
pub(crate) fn anomaly_reason(kind: AnomalyKind, http_status: u16, detail: &str) -> String {
    if http_status > 0 {
        format!("{} http {http_status}: {detail}", kind.as_str())
    } else {
        format!("{}: {detail}", kind.as_str())
    }
}

/// The slot of a round that a fetch fills.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    /// Kind of the round.
    pub kind: RoundKind,
    /// Scheduled time of the slot (UTC unix microseconds).
    pub at_us: i64,
}

/// What a fetch is for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Job {
    /// First fetch of a newly active symbol.
    First(String),
    /// A slot of the running round.
    Round(String, Slot),
    /// The history fetch of a newly active symbol.
    History(String),
}

impl Job {
    /// The symbol.
    pub fn symbol(&self) -> &str {
        match self {
            Job::First(s) | Job::Round(s, _) | Job::History(s) => s,
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Job::First(_) => "first",
            Job::Round(..) => "round",
            Job::History(_) => "history",
        }
    }

    /// The job in the fetch statistics: a slot of a sweep is a `sweep`.
    pub fn stat_job(&self) -> FetchJob {
        match self {
            Job::First(_) => FetchJob::First,
            Job::Round(_, slot) if slot.kind == RoundKind::Regular => FetchJob::Round,
            Job::Round(..) => FetchJob::Sweep,
            Job::History(_) => FetchJob::History,
        }
    }

    /// Delay (milliseconds) of a request of this job started at `started` behind its slot;
    /// `None` outside a round's slot.
    fn late_ms(&self, started: i64) -> Option<u64> {
        match self {
            Job::Round(_, slot) => Some(ms_between(slot.at_us, started)),
            _ => None,
        }
    }
}

/// Milliseconds from `from` to `to` (UTC unix microseconds), 0 when `to` is earlier.
fn ms_between(from: i64, to: i64) -> u64 {
    u64::try_from(to.saturating_sub(from).max(0) / 1_000).unwrap_or(0)
}

/// The runner's next move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    /// Fetch now.
    Fetch(Job),
    /// Start the history comparison (no request) or fetch of a symbol beside the runner.
    History(String),
    /// Start the after-close revision request of a symbol beside the runner.
    Revise(String),
    /// Nothing before this time (UTC unix microseconds), unless woken.
    Wait(i64),
}

/// The history work that may start next.
#[derive(Debug, Clone, PartialEq, Eq)]
enum HistoryPick {
    /// This symbol, now.
    Now(String),
    /// Nothing before this time (a retry).
    At(i64),
    /// Nothing.
    Nothing,
}

/// Bars of a history answer: the complete ones older than the bars in memory, to be written.
#[derive(Debug, Default)]
struct HistoryBars {
    /// Bars to write, oldest first.
    keep: Vec<Normalized>,
    /// Bars in the answer.
    returned: u32,
    /// End of the oldest bar of the answer.
    earliest_us: Option<i64>,
    /// End of the newest bar of the answer.
    latest_us: Option<i64>,
    /// Price scale of the instrument.
    scale: u8,
}

fn kind_name(k: RoundKind) -> &'static str {
    match k {
        RoundKind::Regular => "regular",
        RoundKind::BreakSweep => "break_sweep",
        RoundKind::CloseSweep => "close_sweep",
    }
}

/// The rounds still to run on the current day at local time `local`; none on a day without
/// trading. A sweep that is running is among them until it finishes.
fn rounds_to_run<'a>(m: &'a CnaModule, sh: &'a Shared, local: NaiveDateTime) -> impl Iterator<Item = Round> + 'a {
    let day = local.date();
    let trading = sh.day == Some(day) && sh.trading && !sh.closed_detected;
    let t = local.time();
    let deadline = m.cfg.schedule.close_sweep_deadline;
    m.plan.rounds.iter().copied().filter(move |r| {
        trading
            && (match r.kind {
                RoundKind::Regular => sh.regular_done_through.is_none_or(|d| r.at > d),
                RoundKind::BreakSweep => {
                    let reopen = m
                        .plan
                        .windows
                        .iter()
                        .map(|w| w.start)
                        .find(|s| *s > r.at)
                        .unwrap_or(deadline);
                    sh.break_swept != Some(day) && t < reopen
                }
                RoundKind::CloseSweep => sh.close_swept != Some(day) && t < deadline,
            })
    })
}

/// The earliest round still to run on the current day at local time `local`; `None` on a day
/// without trading.
pub fn next_round(m: &CnaModule, sh: &Shared, local: NaiveDateTime) -> Option<Round> {
    rounds_to_run(m, sh, local).min_by_key(|r| r.at)
}

/// The earliest round still to run on the current day at local time `local` other than the
/// running one; `None` on a day without trading.
pub fn following_round(m: &CnaModule, sh: &Shared, local: NaiveDateTime) -> Option<Round> {
    let running = sh.round.as_ref().map(|r| (r.kind, r.at));
    rounds_to_run(m, sh, local)
        .filter(|r| running != Some((r.kind, r.at)))
        .min_by_key(|r| r.at)
}

fn day_of(n: u32) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(&n.to_string(), "%Y%m%d").ok()
}

impl CnaModule {
    /// Run until stopped (see the module documentation).
    pub(crate) async fn run(self: Arc<Self>, ctx: ModuleCtx) {
        let ModuleCtx { events, mut stop } = ctx;
        let mut bucket = TokenBucket::new(self.cfg.schedule.min_interval_ms);
        let mut history: Option<JoinHandle<()>> = None;
        let mut revising: Option<JoinHandle<()>> = None;
        let rv = &self.cfg.revise;
        info!(
            "quote.cna: runner.start chain={} {} min_interval.ms={} jitter.pct={} reserve.pct={} overflow={:?} history_bars={} revise={}",
            self.chain_names().join(","),
            self.plan,
            self.cfg.schedule.min_interval_ms,
            self.cfg.schedule.jitter_pct,
            self.cfg.schedule.reserve_pct,
            self.cfg.schedule.overflow,
            if self.history_enabled() { self.history_window() } else { 0 },
            if self.revise_on() { format!("\"{} at={} retry_s={} give_up_at={}\"", rv.source.as_str(), rv.at.format("%H:%M"), rv.retry_s, rv.give_up_at.format("%H:%M")) } else { "off".to_string() }
        );
        loop {
            if *stop.borrow() {
                break;
            }
            let now = self.clock.now_us();
            let out = self.tick(now);
            if !emit(&events, out).await {
                break;
            }
            let step = if bucket.next_free_us() > now {
                Step::Wait(bucket.next_free_us())
            } else {
                self.next_step(now)
            };
            match step {
                Step::Wait(until) => {
                    tokio::select! {
                        () = self.clock.sleep_until(until) => {}
                        () = self.wake.notified() => {}
                        r = stop.changed() => {
                            if r.is_err() {
                                break;
                            }
                        }
                    }
                }
                Step::Fetch(job) => {
                    let _ = bucket.take(now);
                    let out = self.fetch(&job).await;
                    if !emit(&events, out).await {
                        break;
                    }
                }
                Step::History(symbol) => {
                    let request = self.begin_history(&symbol);
                    if request {
                        let _ = bucket.take(now);
                    }
                    let (me, tx) = (self.clone(), events.clone());
                    history = Some(tokio::spawn(async move {
                        let out = if request {
                            me.fetch_history(&symbol).await
                        } else {
                            me.check_history(&symbol).await
                        };
                        let _ = emit(&tx, out).await;
                        me.wake.notify_one();
                    }));
                }
                Step::Revise(symbol) => {
                    let _ = bucket.take(now);
                    let (me, tx) = (self.clone(), events.clone());
                    revising = Some(tokio::spawn(async move {
                        let out = me.revise_symbol(&symbol).await;
                        let _ = emit(&tx, out).await;
                        me.wake.notify_one();
                    }));
                }
            }
        }
        for task in [history, revising].into_iter().flatten() {
            task.abort();
        }
        info!("quote.cna: runner.stop");
    }

    /// Housekeeping at `now_us`; returns the notices to send, in order.
    pub(crate) fn tick(&self, now_us: i64) -> Vec<MarketEvent> {
        let local = self.to_local(now_us);
        let today = local.date();
        let mut out = Vec::new();
        let mut sh = self.lock();
        if sh.day != Some(today) {
            self.start_day(&mut sh, local, &mut out);
        }
        let s = &self.cfg.schedule;
        if sh.trading
            && !sh.closed_detected
            && !sh.confirmed_open
            && looks_closed(
                today,
                local.time(),
                s.holiday_probe_after,
                &sh.newest_days,
                usize::try_from(s.holiday_probe_n).unwrap_or(usize::MAX),
            )
        {
            sh.closed_detected = true;
            let day = Self::day_number_of(today);
            warn!(
                "quote.cna: holiday.detected trading_day={day} answers={} hint=\"the newest bars of the first answers are all older than today; add the date to the holiday file\"",
                sh.newest_days.len()
            );
            out.push(MarketEvent::notice(Notice::NonTradingDay {
                market: CNA_MARKET,
                trading_day: day,
            }));
            if let Some(run) = sh.round.take() {
                Self::summarize(&mut sh, run, now_us, "holiday");
            }
        }
        let phase = self.phase(&sh, now_us);
        if sh.phase != Some(phase) {
            let fresh = self.market_fresh_until(&sh, now_us);
            info!(
                "quote.cna: market.state from={} to={} fresh_until_us={fresh}",
                sh.phase.map_or("-", phase_name),
                phase_name(phase)
            );
            sh.phase = Some(phase);
            out.push(MarketEvent::notice(Notice::MarketState {
                market: CNA_MARKET,
                state: phase,
                fresh_until_us: fresh,
            }));
        }
        self.maintain_round(&mut sh, now_us, local, &mut out);
        self.revise_tick(&mut sh, now_us, local);
        out
    }

    fn day_number_of(d: NaiveDate) -> u32 {
        d.format("%Y%m%d").to_string().parse().unwrap_or(0)
    }

    fn start_day(&self, sh: &mut Shared, local: NaiveDateTime, out: &mut Vec<MarketEvent>) {
        let today = local.date();
        let first = !sh.started;
        sh.started = true;
        sh.day = Some(today);
        sh.trading = self.calendar.is_trading_day(today);
        sh.closed_detected = false;
        sh.confirmed_open = false;
        sh.newest_days.clear();
        sh.regular_done_through = first.then_some(local.time());
        if first {
            sh.started_local = Some(local);
        }
        if let Some(run) = sh.round.take() {
            let end = self.to_utc(local);
            Self::summarize(sh, run, end, "day_end");
        }
        let prev = self.calendar.prev_trading_day(today);
        if let Some(prev) = prev {
            let keep = Self::day_number_of(prev);
            for st in sh.symbols.values_mut() {
                st.bars.keep_from(keep);
            }
        }
        sh.stats
            .start_day(Self::day_number_of(prev.unwrap_or(today)), self.to_utc(local));
        sh.stats.note_active(sh.active.len());
        let weekday = u8::try_from(chrono::Datelike::weekday(&today).number_from_monday()).unwrap_or(0);
        let day = Self::day_number_of(today);
        info!(
            "quote.cna: day.start trading_day={day} trading={} startup={first}",
            sh.trading
        );
        if !sh.trading && self.cfg.trading_weekdays.contains(&weekday) {
            info!("quote.cna: holiday trading_day={day} source=calendar");
            out.push(MarketEvent::notice(Notice::NonTradingDay {
                market: CNA_MARKET,
                trading_day: day,
            }));
        }
    }

    /// Apply a change of the trading calendar to the current day: a trading day that became a
    /// holiday is announced (`non_trading_day`) and its running round ends, as for a detected
    /// holiday; a holiday that became a trading day gets its remaining rounds. A day not started
    /// yet takes the new calendar when it starts. Wakes the runner; returns the notices to send,
    /// in order.
    pub fn calendar_changed(&self) -> Vec<MarketEvent> {
        let now = self.clock.now_us();
        let today = self.to_local(now).date();
        let mut out = Vec::new();
        {
            let mut sh = self.lock();
            if sh.day == Some(today) {
                let trading = self.calendar.is_trading_day(today);
                let day = Self::day_number_of(today);
                if sh.trading && !trading {
                    sh.trading = false;
                    info!("quote.cna: holiday trading_day={day} source=calendar_change hint=\"the day's rounds stop\"");
                    out.push(MarketEvent::notice(Notice::NonTradingDay {
                        market: CNA_MARKET,
                        trading_day: day,
                    }));
                    if let Some(run) = sh.round.take() {
                        Self::summarize(&mut sh, run, now, "calendar");
                    }
                } else if !sh.trading && trading {
                    sh.trading = true;
                    info!("quote.cna: trading_day.restored trading_day={day} source=calendar_change hint=\"the day's remaining rounds run\"");
                }
            }
        }
        self.wake.notify_one();
        out
    }

    /// Close out `run`, ended at `end_us` for `end`: the last round and the fetch statistics.
    fn summarize(sh: &mut Shared, run: RoundRun, end_us: i64, end: &'static str) {
        sh.last_round = Some(RoundSummary {
            kind: run.kind,
            at: run.at,
            start_us: run.start_us,
            end_us,
            symbols: run.list.len(),
            stats: run.stats,
        });
        sh.stats.push_round(RoundRecord {
            trading_day: run.trading_day,
            kind: run.kind,
            at: run.at,
            started_us: run.start_us,
            ended_us: end_us,
            symbols: run.list.len(),
            spacing_ms: run.spacing_ms,
            effective_cycle_s: run.effective_cycle_s,
            need_ms: run.need_ms,
            max_late_ms: run.max_late_ms,
            stats: run.stats,
            fallback: run.fallback,
            first: run.first,
            overrun_skipped: run.overrun_skipped,
            end,
        });
    }

    /// Close out a finished (or ended) round and start a due one.
    fn maintain_round(&self, sh: &mut Shared, now_us: i64, local: NaiveDateTime, out: &mut Vec<MarketEvent>) {
        let t = local.time();
        let due = next_round(self, sh, local).filter(|r| r.at <= t);
        let end_reason = sh.round.as_ref().and_then(|run| {
            if run.next >= run.list.len() {
                Some("done")
            } else if run.kind == RoundKind::CloseSweep && t >= self.cfg.schedule.close_sweep_deadline {
                Some("deadline")
            } else if run.kind == RoundKind::Regular && due.is_some_and(|r| r.kind != RoundKind::Regular) {
                Some("sweep_due")
            } else {
                None
            }
        });
        if let Some(reason) = end_reason {
            if let Some(run) = sh.round.take() {
                self.finish_round(sh, run, reason, now_us, local, out);
            }
        }
        if sh.round.is_none() {
            if let Some(r) = next_round(self, sh, local).filter(|r| r.at <= t) {
                if !Self::late(sh, local.date(), r) || now_us >= sh.not_before_us {
                    self.begin_round(sh, r, now_us, local);
                }
            }
        }
    }

    /// Whether round `r` of `day` was already due when the service started (it then waits for
    /// subscribers to reconnect).
    fn late(sh: &Shared, day: NaiveDate, r: Round) -> bool {
        sh.started_local.is_some_and(|s| s.date() == day && r.at < s.time())
    }

    fn finish_round(
        &self,
        sh: &mut Shared,
        mut run: RoundRun,
        reason: &'static str,
        now_us: i64,
        local: NaiveDateTime,
        out: &mut Vec<MarketEvent>,
    ) {
        let today = local.date();
        let st = run.stats;
        info!(
            "quote.cna: round.done kind={} at={} symbols={} ok={} unknown={} empty={} anomaly={} skipped={} bars.new={} bars.changed={} e.ms={} need.ms={} late.ms={} fallback={} cycle_s={} end={reason}",
            kind_name(run.kind),
            run.at.format("%H:%M:%S"),
            run.list.len(),
            st.ok,
            st.unknown,
            st.empty,
            st.anomaly,
            st.skipped,
            st.new_bars,
            st.changed_bars,
            (now_us - run.start_us) / 1_000,
            run.need_ms,
            run.max_late_ms,
            run.fallback,
            sh.effective_cycle_s
        );
        self.metrics.rounds.inc(&[("kind", kind_name(run.kind))]);
        match run.kind {
            RoundKind::Regular => {
                // Boundaries passed while this round ran are skipped (beyond those a stretched
                // cycle skips by design).
                let t = local.time();
                let planned = sh.regular_done_through.unwrap_or(run.at).max(run.at);
                let skipped = self
                    .plan
                    .rounds
                    .iter()
                    .filter(|r| r.kind == RoundKind::Regular && r.at > planned && r.at <= t)
                    .count();
                if skipped > 0 {
                    QuoteMetrics::add(&self.metrics.round_overrun, u64::try_from(skipped).unwrap_or(u64::MAX));
                    warn!(
                        "quote.cna: round.overrun at={} skipped={skipped} symbols={} cycle_s={} hint=\"more symbols than one cycle fetches; consider a longer cycle_s\"",
                        run.at.format("%H:%M:%S"),
                        run.list.len(),
                        sh.effective_cycle_s
                    );
                }
                run.overrun_skipped = u32::try_from(skipped).unwrap_or(u32::MAX);
                sh.stats.day.overruns += u64::try_from(skipped).unwrap_or(u64::MAX);
                sh.regular_done_through = Some(sh.regular_done_through.map_or(t, |d| d.max(t)));
                self.check_capacity(sh, &run, now_us);
            }
            RoundKind::BreakSweep => {
                sh.break_swept = Some(today);
            }
            RoundKind::CloseSweep => {
                sh.close_swept = Some(today);
                let day = Self::day_number_of(today);
                sh.session_closed_day = Some(day);
                info!(
                    "quote.cna: session.closed trading_day={day} symbols={} end={reason}",
                    run.list.len()
                );
                out.push(MarketEvent::notice(Notice::SessionClosed {
                    market: CNA_MARKET,
                    trading_day: day,
                }));
            }
        }
        Self::summarize(sh, run, now_us, reason);
    }

    /// Log `fetch.capacity_high` once a day when the regular round `run`, ended at `now_us`, is
    /// the third in a row whose requests needed more than [`CAPACITY_HIGH_PCT`] % of the round
    /// budget of `cycle_s` ([`FetchStats::capacity_round`]).
    fn check_capacity(&self, sh: &mut Shared, run: &RoundRun, now_us: i64) {
        let s = &self.cfg.schedule;
        let budget = round_budget_ms(s.cycle_s, s.reserve_pct);
        if let Some(rounds) = sh.stats.capacity_round(run.need_ms, budget, now_us) {
            warn!(
                "quote.cna: fetch.capacity_high rounds={rounds} at={} need.ms={} budget.ms={budget} use.pct={} active={} cycle_s={} effective_cycle_s={} hint=\"the requests of {rounds} regular rounds in a row needed more than {CAPACITY_HIGH_PCT}% of the round budget; see /admin/fetch (logged once a day)\"",
                run.at.format("%H:%M:%S"),
                run.need_ms,
                run.need_ms.saturating_mul(100) / budget.max(1),
                sh.active.len(),
                s.cycle_s,
                run.effective_cycle_s
            );
        }
    }

    fn begin_round(&self, sh: &mut Shared, r: Round, now_us: i64, local: NaiveDateTime) {
        let s = &self.cfg.schedule;
        let n_active = sh.active.len();
        let eff = match s.overflow {
            Overflow::Stretch => effective_cycle_s(s.cycle_s, s.reserve_pct, s.min_interval_ms, n_active),
            Overflow::Reject => s.cycle_s,
        };
        if eff != sh.effective_cycle_s {
            if eff > s.cycle_s {
                warn!(
                    "quote.cna: cycle.stretched cycle_s={} effective_cycle_s={eff} active={n_active} capacity={}",
                    s.cycle_s, self.plan.capacity
                );
            } else {
                info!("quote.cna: cycle.restored effective_cycle_s={eff} active={n_active}");
            }
            sh.effective_cycle_s = eff;
        }
        let mut at = r.at;
        if r.kind == RoundKind::Regular {
            // Start the latest regular round already due; the ones before it are skipped.
            let latest = self
                .plan
                .rounds
                .iter()
                .filter(|x| x.kind == RoundKind::Regular && x.at <= local.time())
                .map(|x| x.at)
                .next_back()
                .unwrap_or(r.at);
            let skipped = self
                .plan
                .rounds
                .iter()
                .filter(|x| x.kind == RoundKind::Regular && x.at >= r.at && x.at < latest)
                .count();
            if skipped > 0 {
                QuoteMetrics::add(&self.metrics.round_overrun, u64::try_from(skipped).unwrap_or(u64::MAX));
                sh.stats.day.overruns += u64::try_from(skipped).unwrap_or(u64::MAX);
            }
            sh.stats.day.stretched_s += u64::from(eff.saturating_sub(s.cycle_s));
            at = latest;
            // A stretched cycle skips the boundaries before the next effective cycle.
            let extra = i64::from(eff.saturating_sub(s.cycle_s));
            let (through, wrapped) = latest.overflowing_add_signed(chrono::Duration::seconds(extra));
            sh.regular_done_through = Some(if wrapped != 0 {
                NaiveTime::from_hms_opt(23, 59, 59).unwrap_or(latest)
            } else {
                through
            });
        }
        sh.stats.note_active(n_active);
        let mut stats = RoundStats::default();
        let mut entries: Vec<(String, u8, Option<i64>)> = Vec::new();
        let active: Vec<String> = sh.active.iter().cloned().collect();
        for sym in active {
            let Some(st) = sh.symbols.get_mut(&sym) else {
                continue;
            };
            if st.unknown && st.unknown_skip > 0 {
                st.unknown_skip -= 1;
                stats.skipped += 1;
                continue;
            }
            entries.push((sym, st.tier, st.last_success_us));
        }
        round_order(&mut entries);
        let list: Vec<String> = entries.into_iter().map(|(s, _, _)| s).collect();
        let d = match r.kind {
            RoundKind::Regular => spacing_ms(eff, s.reserve_pct, s.min_interval_ms, list.len()),
            _ => s.min_interval_ms,
        };
        let offsets_ms = (0..list.len())
            .map(|i| slot_offset_ms(i, d, s.jitter_pct, (self.jitter)()))
            .collect();
        debug!(
            "quote.cna: round.start kind={} at={} symbols={} spacing.ms={d}",
            kind_name(r.kind),
            at.format("%H:%M:%S"),
            list.len()
        );
        sh.round = Some(RoundRun {
            kind: r.kind,
            at,
            start_us: now_us,
            list,
            offsets_ms,
            next: 0,
            spacing_ms: d,
            stats,
            effective_cycle_s: eff,
            trading_day: Self::day_number_of(local.date()),
            need_ms: 0,
            max_late_ms: 0,
            fallback: 0,
            first: 0,
            overrun_skipped: 0,
        });
    }

    /// What to do at `now_us` (see the module documentation).
    pub(crate) fn next_step(&self, now_us: i64) -> Step {
        let local = self.to_local(now_us);
        let mut sh = self.lock();
        if let Gate::Wait(until) = sh.gate(now_us) {
            // The revision's source is not in the chain: its breakers do not hold it back.
            return match self.revise_pick(&mut sh, now_us, local, None) {
                RevisePick::Now(s) => Step::Revise(s),
                RevisePick::At(t) => Step::Wait(until.min(t.max(now_us))),
                RevisePick::Nothing => Step::Wait(until),
            };
        }
        while let Some(s) = sh.first.pop_front() {
            if sh.active.contains(&s) {
                return Step::Fetch(Job::First(s));
            }
        }
        let boundary = self.next_boundary(now_us, local);
        let mut slot = None;
        {
            let Shared { round, active, .. } = &mut *sh;
            if let Some(run) = round.as_mut() {
                while run.next < run.list.len() && !active.contains(&run.list[run.next]) {
                    run.next += 1;
                    run.stats.skipped += 1;
                }
                if run.next >= run.list.len() {
                    return Step::Wait(now_us);
                }
                let at = run.start_us.saturating_add(
                    i64::try_from(run.offsets_ms[run.next])
                        .unwrap_or(i64::MAX)
                        .saturating_mul(1_000),
                );
                if at <= now_us {
                    let s = run.list[run.next].clone();
                    run.next += 1;
                    return Step::Fetch(Job::Round(
                        s,
                        Slot {
                            kind: run.kind,
                            at_us: at,
                        },
                    ));
                }
                slot = Some(at);
            }
        }
        // A session boundary or the close-sweep deadline inside the wait is not missed.
        let (wait, next_regular) = match slot {
            Some(at) => (at.min(boundary), Some(at)),
            None => (self.next_wake(&sh, now_us, local), self.next_round_us(&sh, local)),
        };
        let wait = match self.revise_pick(&mut sh, now_us, local, next_regular) {
            RevisePick::Now(s) => {
                return Step::Revise(s);
            }
            RevisePick::At(t) => wait.min(t.max(now_us)),
            RevisePick::Nothing => wait,
        };
        match self.history_pick(&sh, now_us, next_regular) {
            HistoryPick::Now(s) => Step::History(s),
            HistoryPick::At(t) => Step::Wait(wait.min(t.max(now_us))),
            HistoryPick::Nothing => Step::Wait(wait),
        }
    }

    /// Whether history fetches are made: `history_bars` > 0 and a store to write them to.
    pub(crate) fn history_enabled(&self) -> bool {
        self.store.is_some() && self.cfg.schedule.history_bars > 0
    }

    /// Bars a history request to the source of rank `rank` asks for: `history_bars`, at most what
    /// that source serves.
    pub fn history_datalen(&self, rank: usize) -> u32 {
        let n = self.cfg.schedule.history_bars;
        self.source_at(rank).max_bars().map_or(n, |m| n.min(m))
    }

    /// The history window compared with the store: the smallest history request of the chain, so
    /// that the answer of whichever source covers it.
    pub fn history_window(&self) -> u32 {
        (0..self.chain.len())
            .map(|r| self.history_datalen(r))
            .min()
            .unwrap_or(0)
    }

    /// The history work that may start at `now_us` when the next regular fetch is at
    /// `next_regular`: a comparison with the store at once (it sends no request), a due fetch when
    /// no regular fetch needs the pace token before it is free again.
    fn history_pick(&self, sh: &Shared, now_us: i64, next_regular: Option<i64>) -> HistoryPick {
        if !self.history_enabled() || sh.history_running.is_some() {
            return HistoryPick::Nothing;
        }
        let mut due: Option<(i64, &String)> = None;
        for s in &sh.active {
            let Some(st) = sh.symbols.get(s) else {
                continue;
            };
            if st.unknown {
                continue;
            }
            match st.history.state {
                History::Unchecked => {
                    return HistoryPick::Now(s.clone());
                }
                History::Due(at) if due.is_none_or(|(t, _)| at < t) => {
                    due = Some((at, s));
                }
                _ => {}
            }
        }
        let Some((at, s)) = due else {
            return HistoryPick::Nothing;
        };
        if at > now_us {
            return HistoryPick::At(at);
        }
        let room = i64::try_from(self.cfg.schedule.min_interval_ms)
            .unwrap_or(i64::MAX)
            .saturating_mul(1_000);
        if next_regular.is_some_and(|t| t < now_us.saturating_add(room)) {
            return HistoryPick::Nothing;
        }
        HistoryPick::Now(s.clone())
    }

    /// Start of the next round still to run today (UTC unix microseconds); a round already due at
    /// startup waits until `not_before_us`.
    fn next_round_us(&self, sh: &Shared, local: NaiveDateTime) -> Option<i64> {
        let today = local.date();
        next_round(self, sh, local).map(|r| self.round_start_us(sh, today, r))
    }

    /// Start of round `r` of `day` (UTC unix microseconds); a round already due at startup waits
    /// until `not_before_us`.
    fn round_start_us(&self, sh: &Shared, day: NaiveDate, r: Round) -> i64 {
        let at = self.to_utc(day.and_time(r.at));
        if Self::late(sh, day, r) {
            at.max(sh.not_before_us)
        } else {
            at
        }
    }

    /// The round after the running one at local time `local` with its start (UTC unix
    /// microseconds): today's next one ([`following_round`]), else the first round of the next
    /// trading day; `None` when no trading day follows within [`MAX_DAYS_AHEAD`] days.
    pub(crate) fn round_after(&self, sh: &Shared, local: NaiveDateTime) -> Option<(Round, i64)> {
        let today = local.date();
        if let Some(r) = following_round(self, sh, local) {
            return Some((r, self.round_start_us(sh, today, r)));
        }
        let first = self.plan.rounds.first().copied()?;
        let mut day = today;
        for _ in 0..MAX_DAYS_AHEAD {
            day = day.succ_opt()?;
            if self.is_trading(sh, day) {
                return Some((first, self.to_utc(day.and_time(first.at))));
            }
        }
        None
    }

    /// The next time of the day after `local` at which the state may change: a session
    /// boundary, the holiday probe time, the close-sweep deadline, or the next local midnight.
    fn next_boundary(&self, now_us: i64, local: NaiveDateTime) -> i64 {
        let today = local.date();
        let t = local.time();
        let midnight = today.succ_opt().map_or(now_us.saturating_add(3_600_000_000), |d| {
            self.to_utc(d.and_time(NaiveTime::MIN))
        });
        let s = &self.cfg.schedule;
        self.plan
            .windows
            .iter()
            .flat_map(|w| [w.start, w.end])
            .chain([s.holiday_probe_after, s.close_sweep_deadline])
            .filter(|b| *b > t)
            .map(|b| self.to_utc(today.and_time(b)))
            .fold(midnight, i64::min)
    }

    /// When to look again without a round running: the next round or the next boundary
    /// ([`Self::next_boundary`]).
    fn next_wake(&self, sh: &Shared, now_us: i64, local: NaiveDateTime) -> i64 {
        let mut wake = self.next_boundary(now_us, local);
        if let Some(at) = self.next_round_us(sh, local) {
            wake = wake.min(at);
        }
        wake.max(now_us)
    }

    /// Bars to ask for `st` at `local`: everything since the newest complete bar plus two, at
    /// least a regular round's worth; `initial_bars` without history.
    fn datalen(&self, sh: &Shared, st: &SymbolState, local: NaiveDateTime) -> u32 {
        let s = &self.cfg.schedule;
        let regular = regular_datalen(sh.effective_cycle_s, s.bar_period_s);
        match st.bars.newest_final_end() {
            None => s.initial_bars,
            Some(end) => {
                let missing = bars_between(&self.plan.windows, s.bar_period_s, self.to_local(end), local, |d| {
                    self.is_trading(sh, d)
                });
                regular.max(gap_datalen(missing, s.max_datalen)).min(s.max_datalen)
            }
        }
    }

    /// Fetch for `job` and apply the answer; returns the events to send, in order. The request
    /// goes along the chain ([`Self::exchange`]); the whole fetch, every source it reached
    /// included, counts for the running round ([`Self::note_fetch`]). Nothing is sent while every
    /// breaker is open.
    pub(crate) async fn fetch(&self, job: &Job) -> Vec<MarketEvent> {
        let symbol = job.symbol().to_string();
        self.seed(&symbol).await;
        let started = self.clock.now_us();
        let (req, first) = {
            let mut sh = self.lock();
            let Some(st) = sh.symbols.get(&symbol) else {
                return Vec::new();
            };
            let req = BarFetch {
                symbol: symbol.clone(),
                exchange: st.exchange,
                period_s: self.cfg.schedule.bar_period_s,
                datalen: self.datalen(&sh, st, self.to_local(started)),
                timeout_ms: self.cfg.source.request_timeout_ms,
            };
            (req, sh.next_allowed(0, started))
        };
        let Some(first) = first else {
            debug!(
                "quote.cna: fetch.skipped symbol={symbol} job={} hint=\"every source is paused\"",
                job.name()
            );
            return Vec::new();
        };
        let out = self.exchange(job, &req, first, started).await;
        self.note_fetch(job, started, self.clock.now_us());
        out
    }

    /// Send `req` of `job`, started at `started`, to the source of rank `first` and, while an
    /// answer fails as a request, on to the next source whose breaker lets it; apply the last
    /// answer. Each source gets the request with its own timeout.
    async fn exchange(&self, job: &Job, req: &BarFetch, first: usize, started: i64) -> Vec<MarketEvent> {
        if first > 0 {
            self.note_fallback(job, 0, first, true, None);
        }
        let mut out = Vec::new();
        let (mut rank, mut at) = (first, started);
        loop {
            let req = BarFetch {
                timeout_ms: self.chain[rank].timeout_ms,
                ..req.clone()
            };
            let outcome = self.request(rank, &req).await;
            let now = self.clock.now_us();
            match self.next_after(rank, &outcome, now) {
                Some(next) => {
                    out.extend(self.failed_attempt(job, rank, next, &req, outcome, at, now));
                    (rank, at) = (next, now);
                }
                None => {
                    out.extend(self.apply(job, rank, &req, outcome, at, now));
                    return out;
                }
            }
        }
    }

    /// Where an answer of the source of rank `rank` at `now_us` goes on to: when it failed as a
    /// request, the next source whose breaker lets one; else nowhere.
    fn next_after(&self, rank: usize, outcome: &FetchOutcome, now_us: i64) -> Option<usize> {
        if !matches!(outcome, FetchOutcome::Anomaly { kind, .. } if kind.is_request_failure()) {
            return None;
        }
        self.lock().next_allowed(rank + 1, now_us)
    }

    /// Count a fetch of `job` from `started` to `now` (the requests of every source it reached
    /// included) for the running round: `max(min_interval_ms, duration)` of time needed, a first
    /// fetch, the delay of a slot (see [`super::stats`]).
    fn note_fetch(&self, job: &Job, started: i64, now: i64) {
        let pace = self.cfg.schedule.min_interval_ms;
        let mut sh = self.lock();
        let Some(run) = sh.round.as_mut() else {
            return;
        };
        run.need_ms = run.need_ms.saturating_add(ms_between(started, now).max(pace));
        match job {
            Job::First(_) => {
                run.first += 1;
            }
            Job::Round(_, slot) => {
                run.max_late_ms = run.max_late_ms.max(ms_between(slot.at_us, started));
            }
            Job::History(_) => {}
        }
    }

    /// The fetch-statistics record of a request of `job` to the source of rank `rank`, from
    /// `started` to `now`, with `outcome`.
    fn fetch_record(&self, job: &Job, rank: usize, outcome: &'static str, started: i64, now: i64) -> FetchRecord {
        FetchRecord {
            t_us: started,
            job: job.stat_job(),
            source: self.name_at(rank),
            outcome,
            ms: ms_between(started, now),
            late_ms: job.late_ms(started),
            bar_lag_s: None,
        }
    }

    /// Send `req` to the source of rank `rank`, abandoned after its timeout plus [`FETCH_GRACE`].
    async fn request(&self, rank: usize, req: &BarFetch) -> FetchOutcome {
        let limit = Duration::from_millis(req.timeout_ms) + FETCH_GRACE;
        match tokio::time::timeout(limit, self.source_at(rank).fetch(req)).await {
            Ok(o) => o,
            Err(_) => FetchOutcome::Anomaly {
                kind: AnomalyKind::Timeout,
                http_status: 0,
                detail: format!("no answer within {} ms", limit.as_millis()),
            },
        }
    }

    /// A request of `job` goes from the source of rank `from` on to the one of rank `to`: say so
    /// at debug level and, when it leaves the primary, count it once as a request a fallback took
    /// (`primary_paused` when the primary's breaker was open, else `primary_failed`), also for the
    /// running round.
    fn note_fallback(&self, job: &Job, from: usize, to: usize, paused: bool, detail: Option<&str>) {
        let reason = if paused { "primary_paused" } else { "primary_failed" };
        if from == 0 {
            self.metrics.fallback.inc(&[("market", "cna"), ("reason", reason)]);
            let mut sh = self.lock();
            sh.stats.note_fallback(reason);
            if let Some(run) = sh.round.as_mut() {
                run.fallback += 1;
            }
        }
        debug!(
            "quote.cna: fetch.fallback symbol={} job={} from={} to={} reason={} detail=\"{}\"",
            job.symbol(),
            job.name(),
            self.name_at(from),
            self.name_at(to),
            if from == 0 { reason } else { "failed" },
            detail.unwrap_or("-").replace('"', "'")
        );
    }

    /// Account for an answer of the source of rank `rank` that failed as a request whose request
    /// goes on to the source of rank `next`: counters, its fetch-log row and its breaker. The bar
    /// state is left to the answer of a later source.
    #[allow(clippy::too_many_arguments)]
    fn failed_attempt(
        &self,
        job: &Job,
        rank: usize,
        next: usize,
        req: &BarFetch,
        outcome: FetchOutcome,
        started: i64,
        now: i64,
    ) -> Vec<MarketEvent> {
        self.record(rank, &outcome, started, now);
        let label = outcome.label();
        let FetchOutcome::Anomaly {
            kind,
            http_status,
            detail,
        } = outcome
        else {
            return Vec::new();
        };
        let reason = anomaly_reason(kind, http_status, &detail);
        self.note_fallback(job, rank, next, false, Some(&reason));
        let waited = u32::try_from((now - started).max(0) / 1_000).unwrap_or(u32::MAX);
        self.fetch_log(
            rank,
            &req.symbol,
            started,
            (waited, http_status, label),
            (0, 0, 0),
            Some(&reason),
        );
        let mut out = Vec::new();
        let mut guard = self.lock();
        guard
            .stats
            .record(&req.symbol, rank, self.fetch_record(job, rank, label, started, now));
        self.count_for_breaker(&mut guard, rank, &req.symbol, job, Some((kind, reason)), now, &mut out);
        out
    }

    /// Queue the fetch-log row of one request to the source of rank `rank`: `(elapsed_ms,
    /// http_status, outcome)` and `(returned, new, changed)` bars.
    fn fetch_log(
        &self,
        rank: usize,
        symbol: &str,
        started: i64,
        timing: (u32, u16, &str),
        counts: (u32, u32, u32),
        detail: Option<&str>,
    ) {
        self.fetch_log_named(self.name_at(rank), symbol, started, timing, counts, detail);
    }

    /// [`Self::fetch_log`] for the source named `source`.
    pub(crate) fn fetch_log_named(
        &self,
        source: &str,
        symbol: &str,
        started: i64,
        (elapsed_ms, http_status, outcome): (u32, u16, &str),
        (returned, new, changed): (u32, u32, u32),
        detail: Option<&str>,
    ) {
        if let Some(store) = &self.store {
            store.fetch_log(FetchLogRow {
                market: CNA_MARKET,
                symbol: symbol.to_string(),
                source: source.to_string(),
                started_us: started,
                elapsed_ms,
                http_status,
                outcome: outcome.to_string(),
                bars_returned: returned,
                bars_new: new,
                bars_changed: changed,
                detail: detail.map(clip_detail),
            });
        }
    }

    /// Record the clock skew of an answer of the source of rank `rank` (warned once per source
    /// when it grows beyond [`CLOCK_SKEW_WARN_MS`]); the sources' clocks differ from each other,
    /// so each has its own.
    fn note_skew(&self, sh: &mut Shared, rank: usize, skew: i64) {
        let name = self.name_at(rank);
        let Some(src) = sh.sources.get_mut(rank) else {
            return;
        };
        src.skew_ms = Some(skew);
        let big = skew.abs() > CLOCK_SKEW_WARN_MS;
        if big && !src.skew_warned {
            warn!("quote.cna: clock.skew source={name} skew.ms={skew} hint=\"the local clock and the source's differ; check NTP (completion follows the source's clock)\"");
        } else if !big && src.skew_warned {
            info!("quote.cna: clock.skew.ok source={name} skew.ms={skew}");
        }
        src.skew_warned = big;
    }

    /// Count an answer of the source of rank `rank` for its breaker (`anomaly` or success). A
    /// breaker opening while every other one is paused too is announced in `out`
    /// (`source_degraded`, with the earliest end of the pauses); the first breaker closing after
    /// that announces the end (`source_recovered`). A change of the active source is logged.
    #[allow(clippy::too_many_arguments)]
    fn count_for_breaker(
        &self,
        sh: &mut Shared,
        rank: usize,
        symbol: &str,
        job: &Job,
        anomaly: Option<(AnomalyKind, String)>,
        now: i64,
        out: &mut Vec<MarketEvent>,
    ) {
        let name = self.name_at(rank);
        if rank >= sh.sources.len() {
            return;
        }
        match anomaly {
            None => {
                if sh.sources[rank].breaker.success() {
                    info!(
                        "quote.cna: breaker.closed source={name} symbol={symbol} job={}",
                        job.name()
                    );
                    if sh.degraded {
                        sh.degraded = false;
                        out.push(MarketEvent::notice(Notice::SourceRecovered { market: CNA_MARKET }));
                    }
                }
            }
            Some((kind, reason)) => {
                if let Some(o) = sh.sources[rank].breaker.anomaly(kind, &reason, now) {
                    QuoteMetrics::inc(&self.metrics.breaker_trips);
                    sh.stats.note_trip(rank);
                    warn!(
                        "quote.cna: breaker.open source={name} rank={rank} reason=\"{}\" backoff.s={} until_us={}",
                        reason.replace('"', "'"),
                        o.backoff_s,
                        o.until_us
                    );
                    if sh.all_paused() {
                        sh.degraded = true;
                        out.push(MarketEvent::notice(Notice::SourceDegraded {
                            market: CNA_MARKET,
                            reason,
                            until_us: sh.resume_at(now).max(now),
                        }));
                    }
                }
            }
        }
        self.note_switch(sh, now);
    }

    /// Log and count a change of the active source (the first whose breaker lets a request) at
    /// `now`: to a later source when the ones before it are paused (`source.fallback`), back to
    /// an earlier one, and back to the primary (`source.primary`). Nothing changes while every
    /// source is paused.
    fn note_switch(&self, sh: &mut Shared, now: i64) {
        if self.chain.len() < 2 {
            return;
        }
        let Some(to) = sh.active_rank(now) else {
            return;
        };
        let from = sh.serving;
        if to == from {
            return;
        }
        sh.serving = to;
        let (a, b) = (self.name_at(from), self.name_at(to));
        self.metrics.source_switch.inc(&[("market", "cna"), ("to", b)]);
        if to == 0 {
            let since = sh.on_fallback.take().unwrap_or(now);
            info!(
                "quote.cna: source.primary from={a} to={b} fallback.s={}",
                (now - since).max(0) / 1_000_000
            );
            return;
        }
        sh.on_fallback.get_or_insert(now);
        if to > from {
            let left = &sh.sources[from].breaker;
            let until = match left.state() {
                BreakerState::Open { until_us } => until_us,
                BreakerState::Closed | BreakerState::HalfOpen => now,
            };
            warn!(
                "quote.cna: source.fallback from={a} to={b} rank={to} from_until_us={until} reason=\"{}\"",
                left.last_reason().unwrap_or("-").replace('"', "'")
            );
        } else {
            info!("quote.cna: source.fallback from={a} to={b} rank={to} hint=\"an earlier source of the chain takes the requests again\"");
        }
    }

    /// Mark the history work of `symbol` as running; returns whether it is a fetch (else a
    /// comparison with the store). A fetch counts `min_interval_ms` of time needed for the
    /// running round: it runs beside the runner and holds only the pace token.
    fn begin_history(&self, symbol: &str) -> bool {
        let mut sh = self.lock();
        sh.history_running = Some(symbol.to_string());
        let Some(st) = sh.symbols.get_mut(symbol) else {
            return false;
        };
        let fetch = matches!(st.history.state, History::Due(_));
        st.history.state = History::Running;
        if fetch {
            if let Some(run) = sh.round.as_mut() {
                run.need_ms = run.need_ms.saturating_add(self.cfg.schedule.min_interval_ms);
            }
        }
        fetch
    }

    /// Compare `symbol` with the store: covered when the store holds the history window (see the
    /// module documentation), else the fetch is due now.
    pub(crate) async fn check_history(&self, symbol: &str) -> Vec<MarketEvent> {
        let s = &self.cfg.schedule;
        let window = self.history_window();
        let now = self.clock.now_us();
        let local = self.to_local(now);
        let start = {
            let sh = self.lock();
            history_window_start(&self.plan.windows, s.bar_period_s, local, window, |d| {
                self.is_trading(&sh, d)
            })
        };
        let stored = match (&self.store, start) {
            (Some(store), Some(from)) => store
                .bar_ends_between(symbol, s.bar_period_s, self.to_utc(from) - 1, now.saturating_add(1))
                .await
                .len(),
            _ => 0,
        };
        let covered = start.is_some() && history_covered(stored, window, self.plan.bars);
        let mut sh = self.lock();
        sh.history_running = None;
        if let Some(st) = sh.symbols.get_mut(symbol) {
            st.history.stored = Some(u32::try_from(stored).unwrap_or(u32::MAX));
            st.history.state = if covered { History::Done } else { History::Due(now) };
        }
        if covered {
            self.metrics.history.inc(&[("market", "cna"), ("outcome", "covered")]);
        }
        debug!(
            "quote.cna: history.checked symbol={symbol} stored={stored} window={window} from={} covered={covered}",
            start.map_or_else(|| "-".to_string(), |t| t.format("%Y-%m-%dT%H:%M:%S").to_string())
        );
        Vec::new()
    }

    /// The history fetch of `symbol` (see the module documentation); returns the notices to send.
    /// It goes along the chain like any request, asking each source for
    /// [`Self::history_datalen`] bars; the first source that answers completes it. When every
    /// breaker is open it is due again at once and waits for the next chance.
    pub(crate) async fn fetch_history(&self, symbol: &str) -> Vec<MarketEvent> {
        self.seed(symbol).await;
        let started = self.clock.now_us();
        let (exchange, first) = {
            let mut sh = self.lock();
            let exchange = sh.symbols.get(symbol).map(|st| st.exchange);
            let first = sh.next_allowed(0, started);
            match (exchange, first) {
                (Some(exchange), Some(first)) => (exchange, first),
                (known, _) => {
                    sh.history_running = None;
                    if let (Some(_), Some(st)) = (known, sh.symbols.get_mut(symbol)) {
                        st.history.state = History::Due(started);
                    }
                    return Vec::new();
                }
            }
        };
        let job = Job::History(symbol.to_string());
        if first > 0 {
            self.note_fallback(&job, 0, first, true, None);
        }
        let mut out = Vec::new();
        let (mut rank, mut at) = (first, started);
        loop {
            let req = BarFetch {
                symbol: symbol.to_string(),
                exchange,
                period_s: self.cfg.schedule.bar_period_s,
                datalen: self.history_datalen(rank),
                timeout_ms: self.cfg.source.history_timeout_ms,
            };
            let outcome = self.request(rank, &req).await;
            let now = self.clock.now_us();
            match self.next_after(rank, &outcome, now) {
                Some(next) => {
                    out.extend(self.failed_attempt(&job, rank, next, &req, outcome, at, now));
                    (rank, at) = (next, now);
                }
                None => {
                    out.extend(self.history_answer(symbol, rank, &req, outcome, at, now).await);
                    return out;
                }
            }
        }
    }

    /// Apply the answer of the source of rank `rank` to a history request: pick, write and close
    /// out.
    async fn history_answer(
        &self,
        symbol: &str,
        rank: usize,
        req: &BarFetch,
        outcome: FetchOutcome,
        started: i64,
        now: i64,
    ) -> Vec<MarketEvent> {
        self.record(rank, &outcome, started, now);
        let picked = match &outcome {
            FetchOutcome::Bars {
                bars, server_now_us, ..
            } => self.history_bars(symbol, rank, bars, *server_now_us, now),
            _ => HistoryBars::default(),
        };
        let (new, changed) = self.write_history(symbol, rank, &picked, now).await;
        self.finish_history(symbol, rank, req, outcome, &picked, (new, changed), started, now)
    }

    /// Normalize a history answer of the source of rank `rank` and pick the bars to write:
    /// complete, and older than the oldest bar in memory.
    fn history_bars(
        &self,
        symbol: &str,
        rank: usize,
        bars: &[RawBar],
        server_now_us: Option<i64>,
        now: i64,
    ) -> HistoryBars {
        let (judge_now, skew) = clock_now(server_now_us, now);
        let mut sh = self.lock();
        if let Some(skew) = skew {
            self.note_skew(&mut sh, rank, skew);
        }
        let Some(st) = sh.symbols.get(symbol) else {
            return HistoryBars::default();
        };
        let mut rules = self.rules.clone();
        rules.price_scale = st.price_scale;
        let cutoff = st.bars.oldest_end();
        let mut out = HistoryBars {
            returned: u32::try_from(bars.len()).unwrap_or(u32::MAX),
            scale: st.price_scale,
            ..HistoryBars::default()
        };
        for raw in bars {
            match normalize(raw, &rules, judge_now) {
                Err(rej) => {
                    self.metrics.bars_rejected.inc(&[("reason", rej.reason())]);
                    debug!(
                        "quote.cna: bar.rejected symbol={symbol} job=history reason={} detail=\"{rej:?}\"",
                        rej.reason()
                    );
                }
                Ok(n) => {
                    let end = n.bar.bar_end_us;
                    out.earliest_us = Some(out.earliest_us.map_or(end, |e| e.min(end)));
                    out.latest_us = Some(out.latest_us.map_or(end, |e| e.max(end)));
                    if n.bar.is_final && cutoff.is_none_or(|c| end < c) {
                        out.keep.push(n);
                    }
                }
            }
        }
        out.keep.sort_by_key(|n| n.bar.bar_end_us);
        out.keep.dedup_by_key(|n| n.bar.bar_end_us);
        out
    }

    /// Upsert the picked bars of a history answer of the source of rank `rank` into the store,
    /// each with the revision [`revise`] gives it against the stored row; returns the new and the
    /// revised bars. A stored complete bar is replaced only when [`may_revise`] lets this source
    /// change it (by the rank of the source the row names; never one the exchange source gave).
    async fn write_history(&self, symbol: &str, rank: usize, picked: &HistoryBars, now: i64) -> (u32, u32) {
        let (Some(store), Some(first), Some(last)) = (&self.store, picked.keep.first(), picked.keep.last()) else {
            return (0, 0);
        };
        let period = self.cfg.schedule.bar_period_s;
        let stored: BTreeMap<i64, (CnaBar, Option<u8>)> = store
            .bars_between(
                symbol,
                period,
                first.bar.bar_end_us - 1,
                last.bar.bar_end_us + 1,
                picked.keep.len() + 1,
            )
            .await
            .into_iter()
            .map(|r| {
                let by = self.stored_rank(&r.source);
                (r.bar.bar_end_us, (stored_bar(r.bar, picked.scale), by))
            })
            .collect();
        let source = self.name_at(rank);
        let (mut new, mut changed) = (0u32, 0u32);
        let mut rows = Vec::new();
        for n in &picked.keep {
            let old = stored.get(&n.bar.bar_end_us);
            if old.is_some_and(|(b, by)| b.is_final && !may_revise(*by, rank_u8(rank))) {
                continue;
            }
            let (applied, bar) = revise(old.map(|(b, _)| b), n.bar.clone());
            let Some(bar) = bar else {
                continue;
            };
            if applied == Applied::New {
                new += 1;
            } else {
                changed += 1;
            }
            rows.push(BarRow {
                symbol: symbol.to_string(),
                period_s: period,
                trading_day: n.trading_day,
                bar,
                source: source.to_string(),
                first_seen_us: now,
                updated_us: now,
            });
        }
        for chunk in rows.chunks(HISTORY_WRITE_CHUNK) {
            store.bars(chunk.to_vec());
        }
        (new, changed)
    }

    /// Close out a history fetch: its state, counters, fetch-log row, the info line and the
    /// breaker.
    #[allow(clippy::too_many_arguments)]
    fn finish_history(
        &self,
        symbol: &str,
        rank: usize,
        req: &BarFetch,
        outcome: FetchOutcome,
        picked: &HistoryBars,
        (new, changed): (u32, u32),
        started: i64,
        now: i64,
    ) -> Vec<MarketEvent> {
        let label = outcome.label();
        let waited = u32::try_from((now - started).max(0) / 1_000).unwrap_or(u32::MAX);
        let (http_status, elapsed_ms) = match &outcome {
            FetchOutcome::Bars {
                http_status,
                elapsed_ms,
                ..
            } => (*http_status, *elapsed_ms),
            FetchOutcome::Unknown { http_status }
            | FetchOutcome::Empty { http_status }
            | FetchOutcome::Anomaly { http_status, .. } => (*http_status, waited),
        };
        let anomaly = match outcome {
            FetchOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => Some((kind, anomaly_reason(kind, http_status, &detail))),
            _ => None,
        };
        let written = new + changed;
        let at = |us: Option<i64>| {
            us.map_or_else(
                || "-".to_string(),
                |t| self.to_local(t).format("%Y-%m-%dT%H:%M:%S").to_string(),
            )
        };
        let mut out = Vec::new();
        let mut guard = self.lock();
        let sh = &mut *guard;
        sh.history_running = None;
        let retry_s = {
            let b = &self.cfg.breaker;
            sh.symbols.get(symbol).map_or(b.backoff_initial_s, |st| {
                history_retry_s(st.history.failures + 1, b.backoff_initial_s, b.backoff_max_s)
            })
        };
        if let Some(st) = sh.symbols.get_mut(symbol) {
            let h = &mut st.history;
            match &anomaly {
                None => {
                    h.state = History::Done;
                    h.failures = 0;
                    h.last_error = None;
                    h.fetched_us = Some(started);
                    h.bars = picked.returned;
                    h.written = written;
                    h.earliest_us = picked.earliest_us;
                    h.latest_us = picked.latest_us;
                    info!(
                        "quote.cna: history.done symbol={symbol} source={} outcome={label} bars={} written={written} earliest={} latest={} datalen={} e.ms={}",
                        self.name_at(rank),
                        picked.returned,
                        at(picked.earliest_us),
                        at(picked.latest_us),
                        req.datalen,
                        (now - started) / 1_000
                    );
                }
                Some((_, reason)) => {
                    h.failures += 1;
                    h.state = History::Due(now.saturating_add(i64::from(retry_s) * 1_000_000));
                    h.last_error = Some(reason.clone());
                    info!(
                        "quote.cna: history.failed symbol={symbol} source={} failures={} retry.s={retry_s} reason=\"{}\"",
                        self.name_at(rank),
                        h.failures,
                        reason.replace('"', "'")
                    );
                }
            }
        }
        self.metrics.history.inc(&[("market", "cna"), ("outcome", label)]);
        QuoteMetrics::add(&self.metrics.history_bars, u64::from(written));
        self.fetch_log(
            rank,
            symbol,
            started,
            (elapsed_ms, http_status, label),
            (picked.returned, new, changed),
            anomaly.as_ref().map(|(_, r)| r.as_str()),
        );
        let job = Job::History(symbol.to_string());
        sh.stats
            .record(symbol, rank, self.fetch_record(&job, rank, label, started, now));
        self.count_for_breaker(sh, rank, symbol, &job, anomaly, now, &mut out);
        out
    }

    /// Count one answer of the source of rank `rank`.
    fn record(&self, rank: usize, outcome: &FetchOutcome, started: i64, now: i64) {
        self.record_named(self.name_at(rank), outcome, started, now);
    }

    /// Count one answer of the source named `source`.
    pub(crate) fn record_named(&self, source: &str, outcome: &FetchOutcome, started: i64, now: i64) {
        self.metrics
            .fetch
            .inc(&[("market", "cna"), ("outcome", outcome.label())]);
        self.metrics
            .source_fetch
            .inc(&[("market", "cna"), ("source", source), ("outcome", outcome.label())]);
        let (status, elapsed) = match outcome {
            FetchOutcome::Bars {
                http_status,
                elapsed_ms,
                ..
            } => (*http_status, u64::from(*elapsed_ms)),
            FetchOutcome::Unknown { http_status }
            | FetchOutcome::Empty { http_status }
            | FetchOutcome::Anomaly { http_status, .. } => {
                (*http_status, u64::try_from((now - started) / 1_000).unwrap_or(0))
            }
        };
        self.metrics.record_latency(elapsed);
        if status > 0 {
            self.metrics.http_status.inc(&[("code", &status.to_string())]);
        }
    }

    /// Apply one answer of the source of rank `rank` (see the module documentation).
    pub(crate) fn apply(
        &self,
        job: &Job,
        rank: usize,
        req: &BarFetch,
        outcome: FetchOutcome,
        started: i64,
        now: i64,
    ) -> Vec<MarketEvent> {
        self.record(rank, &outcome, started, now);
        let with_bars = matches!(outcome, FetchOutcome::Bars { .. });
        let source = self.name_at(rank);
        let by = rank_u8(rank);
        let waited = || u32::try_from((now - started).max(0) / 1_000).unwrap_or(u32::MAX);
        let (http_status, elapsed_ms, returned) = match &outcome {
            FetchOutcome::Bars {
                bars,
                http_status,
                elapsed_ms,
                ..
            } => (*http_status, *elapsed_ms, bars.len()),
            FetchOutcome::Unknown { http_status }
            | FetchOutcome::Empty { http_status }
            | FetchOutcome::Anomaly { http_status, .. } => (*http_status, waited(), 0),
        };
        let symbol = req.symbol.as_str();
        let local = self.to_local(now);
        let today = local.date();
        let mut out = Vec::new();
        let mut guard = self.lock();
        let sh = &mut *guard;
        let label = outcome.label();
        let Some(st) = sh.symbols.get_mut(symbol) else {
            return out;
        };
        st.fetches += 1;
        st.last_fetch_us = Some(started);
        st.last_outcome = label;
        st.last_source = source;
        let mut new_bars = 0u32;
        let mut changed_bars = 0u32;
        let mut anomaly: Option<(AnomalyKind, String)> = None;
        match outcome {
            FetchOutcome::Bars {
                bars, server_now_us, ..
            } => {
                let (judge_now, skew) = clock_now(server_now_us, now);
                if let Some(skew) = skew {
                    self.note_skew(sh, rank, skew);
                }
                let st = sh.symbols.get_mut(symbol).expect("present above");
                let mut rules = self.rules.clone();
                rules.price_scale = st.price_scale;
                let mut changed = Vec::new();
                let mut changed_days = Vec::new();
                let mut changed_day = 0u32;
                for raw in &bars {
                    match normalize(raw, &rules, judge_now) {
                        Err(rej) => {
                            self.metrics.bars_rejected.inc(&[("reason", rej.reason())]);
                            debug!(
                                "quote.cna: bar.rejected symbol={symbol} reason={} detail=\"{rej:?}\"",
                                rej.reason()
                            );
                        }
                        Ok(n) => {
                            if !st.bars.may_change(n.bar.bar_end_us, by) {
                                // A complete bar of a source ranked at or before this one stays.
                                continue;
                            }
                            if n.scale_mismatch {
                                QuoteMetrics::inc(&self.metrics.price_scale_mismatch);
                            }
                            let day = n.trading_day;
                            match st.bars.apply(n, by) {
                                (Applied::New, Some(b)) => {
                                    new_bars += 1;
                                    QuoteMetrics::inc(&self.metrics.bars_new);
                                    changed_day = day;
                                    changed.push(b);
                                    changed_days.push(day);
                                }
                                (Applied::Changed, Some(b)) => {
                                    changed_bars += 1;
                                    QuoteMetrics::inc(&self.metrics.bars_changed);
                                    changed_day = day;
                                    changed.push(b);
                                    changed_days.push(day);
                                }
                                (Applied::Revised, Some(b)) => {
                                    changed_bars += 1;
                                    QuoteMetrics::inc(&self.metrics.bars_changed);
                                    QuoteMetrics::inc(&self.metrics.final_bar_revised);
                                    warn!(
                                        "quote.cna: bar.revised symbol={symbol} source={source} bar_end_us={} rev={}",
                                        b.bar_end_us, b.rev
                                    );
                                    changed_day = day;
                                    changed.push(b);
                                    changed_days.push(day);
                                }
                                _ => {}
                            }
                        }
                    }
                }
                let newest = st.bars.newest().map(|b| (b.bar.bar_end_us, b.trading_day));
                st.unknown = false;
                st.unknown_skip = 0;
                st.empty_streak = 0;
                // Holiday detection and the lag check.
                let opened = self.plan.windows.first().is_some_and(|w| local.time() >= w.start);
                if sh.day == Some(today) && sh.trading && !sh.closed_detected {
                    if let Some((_, day)) = newest {
                        if let Some(d) = day_of(day) {
                            if d >= today {
                                sh.confirmed_open = true;
                            } else if !sh.confirmed_open && opened {
                                sh.newest_days.push(d);
                            }
                        }
                    }
                    if sh.confirmed_open && matches!(moment(&self.plan.windows, local.time()), Moment::InWindow(_)) {
                        let judge_local = self.to_local(judge_now);
                        let expected = bar_ends(&self.plan.windows, self.cfg.schedule.bar_period_s)
                            .into_iter()
                            .rfind(|e| judge_local.date() == today && *e <= judge_local.time())
                            .map(|e| self.to_utc(today.and_time(e)));
                        let tolerance = i64::from(self.cfg.schedule.lag_tolerance_bars)
                            * i64::from(self.cfg.schedule.bar_period_s)
                            * 1_000_000;
                        if let (Some(exp), Some((end, _))) = (expected, newest) {
                            if end < exp - tolerance {
                                anomaly = Some((
                                    AnomalyKind::Lag,
                                    format!(
                                        "newest bar of {symbol} ends at {} while {} is due",
                                        self.to_local(end),
                                        self.to_local(exp)
                                    ),
                                ));
                            }
                        }
                    }
                }
                let fresh = self.symbol_fresh_until(sh, now);
                let st = sh.symbols.get_mut(symbol).expect("present above");
                st.fetched_us = started;
                if anomaly.is_none() {
                    st.last_success_us = Some(now);
                    st.fresh_until_us = fresh.or(st.fresh_until_us);
                }
                if !changed.is_empty() {
                    if let Some(store) = &self.store {
                        store.bars(
                            changed
                                .iter()
                                .zip(&changed_days)
                                .map(|(b, d)| BarRow {
                                    symbol: symbol.to_string(),
                                    period_s: req.period_s,
                                    trading_day: *d,
                                    bar: b.clone(),
                                    source: source.to_string(),
                                    first_seen_us: now,
                                    updated_us: now,
                                })
                                .collect(),
                        );
                    }
                    let update = self.update(st, symbol, changed, changed_day, source);
                    out.push(MarketEvent::Cna(update));
                }
            }
            FetchOutcome::Unknown { .. } => {
                if !st.unknown {
                    warn!("quote.cna: symbol.unknown symbol={symbol} hint=\"the source does not know it; asked for again every {} rounds\"", UNKNOWN_SKIP_ROUNDS + 1);
                    out.push(MarketEvent::notice(Notice::SymbolUnknown {
                        market: CNA_MARKET,
                        symbol: symbol.to_string(),
                    }));
                }
                st.unknown = true;
                st.unknown_skip = UNKNOWN_SKIP_ROUNDS;
                st.last_success_us = Some(now);
            }
            FetchOutcome::Empty { .. } => {
                st.empty_streak += 1;
                st.last_success_us = Some(now);
                if st.empty_streak == EMPTY_WARN_STREAK {
                    warn!("quote.cna: symbol.no_bars symbol={symbol} answers={EMPTY_WARN_STREAK} hint=\"the symbol may be suspended\"");
                }
            }
            FetchOutcome::Anomaly {
                kind,
                http_status,
                detail,
            } => {
                let reason = anomaly_reason(kind, http_status, &detail);
                debug!("quote.cna: fetch.anomaly symbol={symbol} source={source} reason=\"{reason}\"");
                anomaly = Some((kind, reason));
            }
        }
        let ok = anomaly.is_none();
        self.fetch_log(
            rank,
            symbol,
            started,
            (elapsed_ms, http_status, label),
            (u32::try_from(returned).unwrap_or(u32::MAX), new_bars, changed_bars),
            anomaly.as_ref().map(|(_, r)| r.as_str()),
        );
        let mut rec = self.fetch_record(job, rank, label, started, now);
        if with_bars {
            rec.bar_lag_s = sh
                .symbols
                .get(symbol)
                .and_then(|st| st.bars.newest_final_end())
                .map(|end| (now - end) / 1_000_000);
        }
        sh.stats.record(symbol, rank, rec);
        self.count_for_breaker(sh, rank, symbol, job, anomaly, now, &mut out);
        if let (Job::Round(..), Some(run)) = (job, sh.round.as_mut()) {
            match label {
                "ok" if ok => run.stats.ok += 1,
                "unknown" => run.stats.unknown += 1,
                "empty" => run.stats.empty += 1,
                _ => run.stats.anomaly += 1,
            }
            run.stats.new_bars += new_bars;
            run.stats.changed_bars += changed_bars;
        }
        debug!(
            "quote.cna: fetch symbol={symbol} job={} source={source} datalen={} outcome={label} new={new_bars} changed={changed_bars} e.ms={}",
            job.name(),
            req.datalen,
            (now - started) / 1_000
        );
        out
    }
}

async fn emit(tx: &mpsc::Sender<MarketEvent>, events: Vec<MarketEvent>) -> bool {
    for ev in events {
        if tx.send(ev).await.is_err() {
            return false;
        }
    }
    true
}
