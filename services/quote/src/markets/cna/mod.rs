//! A-share module: 5-minute bars of the active symbols, polled one symbol per request.
//!
//! | Module | Contents |
//! |---|---|
//! | [`schedule`] | Fetch windows, rounds, spacing and jitter, overload, bars per request, the request pace, market state and freshness |
//! | [`calendar`] | Trading days (weekdays and the holidays of the trading calendar, replaced while the service runs) and the detection of an unlisted holiday |
//! | [`source`] | The source interface, fetch outcomes, bar normalization and completion; the Tencent, Eastmoney, Sina, SSE, file and scripted sources |
//! | [`state`] | Bars in memory with their revisions and the rank of their source, and each symbol's fetch bookkeeping |
//! | [`breaker`] | The circuit breaker each source has |
//! | [`runner`] | The fetch task: first fetches, rounds and sweeps, history fetches, the chain of sources with their breakers, market state notices |
//! | [`revise`] | The daily after-close revision of the day's Shanghai bars by the exchange source |
//! | [`stats`] | The fetch statistics in memory: rounds, each symbol's newest fetches and counts of the day, each source's counts and durations, the capacity warning |
//! | [`instruments`] | The daily instrument master (商品档): its sources, schedule, checks, publication and `/admin/instruments` |
//!
//! [`CnaModule`] is the [`MarketModule`] of A-shares. The core tells it which symbols are active;
//! its runner fetches them and sends every new or changed bar, in fetch order, to the push hub.
//! When the trading calendar changes, [`CnaModule::calendar_changed`] applies the change to the
//! current day.
//!
//! **Symbols** ([`CnaInstruments`]): six digits; the exchange and price scale come from the
//! instrument file when it lists the symbol, else the exchange from the code prefix (60/68 SSE,
//! 00/30 SZSE) and the market's default scale. Anything else is unknown.
//!
//! **Sources**: a chain of ranked sources ([`ChainSource`]: the primary, then up to three
//! fallbacks), each with its own breaker, request timeout and clock. A request goes to the first
//! source whose breaker lets it and, while an answer fails as a request, on to the next one (see
//! [`runner`]); every update, stored bar and fetch-log row names the source that produced it.
//! The settings of `[markets.cna.source.<kind>]` and `[markets.cna.breaker.<kind>]` apply to the
//! source whose name is that kind. An exchange source (`sse`, [`ReviseSource`]) is not in the
//! chain: it revises the day's Shanghai bars after the close ([`revise`]), and a complete bar it
//! gave keeps its rank above the chain, in memory and when it comes back from the store
//! ([`state::AUTHORITY_RANK`]).
//!
//! **Snapshots** (`0x14` and control answers): `last` is the close of the newest bar (forming or
//! complete), `prev_close` the close of the previous trading day's last bar, `close` the close of
//! the day's last bar once it is complete, `ts_us` and `bar_end_us` the newest bar's end. The
//! status is `stale` while no breaker of the chain is closed (every source paused, or waiting for
//! the request that probes it); freshness is then not extended.
//!
//! **Store** (`quote_cna_bar`): every new or changed bar is queued for the store with its
//! revision, and every request for the fetch log. Before a symbol's first fetch of a run its
//! stored bars from the previous trading day on are loaded ([`CnaModule::seed`]): revisions
//! continue, bars already pushed are not pushed again, `prev_close` is known, and the request
//! asks only for the bars missing since the newest stored complete one. A catch-up older than
//! the bars in memory is completed from the store.
//!
//! **History**: a symbol that becomes active and whose history window the store does not hold
//! gets one history fetch of `history_bars` bars, written to the store only (never pushed, memory
//! unchanged); see [`runner`]. `/admin/schedule` shows each symbol's history state.
//!
//! **Tiers**: the core hands over each active symbol's tier from the registry
//! ([`MarketModule::on_tiers_changed`]); a round fetches by tier, the most behind first within a
//! tier ([`schedule::round_order`]). A symbol without one is in the default tier of a subscriber.
//!
//! **Fetch status** ([`MarketModule::fetch_status`], `/admin/fetch`): the settings, the capacity,
//! the running and the next round, the statistics of [`stats`], and every symbol with its tier,
//! the registry's reasons, its last fetch and its next one: its slot in the running round, at once
//! while it waits for its first fetch, else its place in the next round (an estimate,
//! [`stats::next_fetches`]), and the day's after-close revision (`revise`). It is built under the
//! module's lock from copies; the caller serializes it.

pub mod breaker;
pub mod calendar;
pub mod instruments;
pub mod revise;
pub mod runner;
pub mod schedule;
pub mod source;
pub mod state;
pub mod stats;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use chrono_tz::Tz;
use kunlun_common::market::{Exchange, Market, MarketParams};
use kunlun_common::product::{StaticSymbolRepository, SymbolRepository};
use kunlun_common::quote::admin::{
    FetchBreaker, FetchCapacity, FetchFallback, FetchNextRound, FetchRunning, FetchSettings, FetchSource, FetchStatus,
    FetchSymbol, FetchToday, MAX_FETCH_SYMBOLS,
};
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate, CNA_MARKET};
use kunlun_common::quote::sub::{MarketPhase, MarketSchedule};
use kunlun_common::quote::{QuoteSnapshot, QuoteStatus};
use serde_json::{json, Value};
use tokio::sync::Notify;
use tracing::{debug, info};

use crate::config::{BreakerConfig, CnaConfig, Overflow, SourceKind, MAX_FALLBACKS};
use crate::core::clock::Clock;
use crate::core::module::{AdminView, CatchUp, MarketModule, ModuleCtx, NamedTask, SymbolVerdict};
use crate::core::registry::SymbolReason;
use crate::metrics::{Gauge, QuoteMetrics};
use crate::store::Store;
use breaker::{Breaker, BreakerState};
use calendar::CnaCalendar;
pub use revise::ReviseSource;
use runner::Shared;
use schedule::{
    bar_ends, capacity, effective_cycle_s, fetch_windows, fresh_until, market_phase, moment, round_budget_ms, rounds,
    spacing_ms, FetchWindow, Moment, Round, RoundKind,
};
use source::{normalize_price, BarRules, CnaBarSource};
use state::{History, HistoryStatus, StoredBar, SymbolState, AUTHORITY_RANK};
use stats::SourceDay;

/// The fetch plan of one trading day, derived from the sessions and `[markets.cna.schedule]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayPlan {
    /// Fetch windows.
    pub windows: Vec<FetchWindow>,
    /// Rounds in time order (regular rounds and the sweeps).
    pub rounds: Vec<Round>,
    /// Bars of the day.
    pub bars: usize,
    /// Symbols one cycle fetches without stretching.
    pub capacity: usize,
    /// Fetch cycle in seconds.
    pub cycle_s: u32,
}

impl DayPlan {
    /// The plan of `cfg`.
    pub fn of(cfg: &CnaConfig) -> Self {
        let s = &cfg.schedule;
        let windows = fetch_windows(&cfg.sessions);
        Self {
            rounds: rounds(&windows, s.cycle_s, s.settle_s, s.sweep_delay_s),
            bars: bar_ends(&windows, s.bar_period_s).len(),
            capacity: capacity(s.cycle_s, s.reserve_pct, s.min_interval_ms),
            cycle_s: s.cycle_s,
            windows,
        }
    }

    /// End of the day's last bar (A-shares: 15:00).
    pub fn close_time(&self) -> Option<NaiveTime> {
        self.windows.last().map(|w| w.end)
    }
}

impl fmt::Display for DayPlan {
    /// `cycle_s=300 windows=09:30-11:30,13:00-15:00 bars=48 rounds=46 sweeps=11:30:30,15:00:30 capacity=270`
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let windows: Vec<String> = self
            .windows
            .iter()
            .map(|w| format!("{}-{}", w.start.format("%H:%M"), w.end.format("%H:%M")))
            .collect();
        let sweeps: Vec<String> = self
            .rounds
            .iter()
            .filter(|r| r.kind != RoundKind::Regular)
            .map(|r| r.at.format("%H:%M:%S").to_string())
            .collect();
        let regular = self.rounds.iter().filter(|r| r.kind == RoundKind::Regular).count();
        write!(
            f,
            "cycle_s={} windows={} bars={} rounds={regular} sweeps={} capacity={}",
            self.cycle_s,
            windows.join(","),
            self.bars,
            sweeps.join(","),
            self.capacity
        )
    }
}

/// Exchange and price scale of the A-share symbols the module accepts.
#[derive(Debug, Clone, Default)]
pub struct CnaInstruments {
    listed: BTreeMap<String, (Exchange, u8)>,
    other_market: BTreeSet<String>,
    default_scale: u8,
}

impl CnaInstruments {
    /// No instrument file: exchanges from the code prefix, the default price scale of `params`.
    pub fn none(params: &MarketParams) -> Self {
        Self {
            listed: BTreeMap::new(),
            other_market: BTreeSet::new(),
            default_scale: params.price_scale,
        }
    }

    /// The instruments of `repo`.
    pub fn from_repo(repo: &StaticSymbolRepository, params: &MarketParams) -> Self {
        let mut out = Self::none(params);
        for inst in repo.all() {
            match (inst.market, inst.exchange) {
                (Market::CnA, Some(ex)) => {
                    out.listed
                        .insert(inst.symbol.clone(), (ex, inst.effective_price_scale(params)));
                }
                _ => {
                    out.other_market.insert(inst.symbol.clone());
                }
            }
        }
        out
    }

    /// Load the instrument file at `path` (a missing file means none).
    pub fn load(path: Option<&Path>, params: &MarketParams) -> Result<Self, String> {
        match path {
            None => Ok(Self::none(params)),
            Some(p) => {
                let repo =
                    StaticSymbolRepository::load(p).map_err(|e| format!("[quote] instruments {}: {e}", p.display()))?;
                Ok(Self::from_repo(&repo, params))
            }
        }
    }

    /// Number of A-share instruments listed.
    pub fn len(&self) -> usize {
        self.listed.len()
    }

    /// Whether no A-share instrument is listed.
    pub fn is_empty(&self) -> bool {
        self.listed.is_empty()
    }

    /// The first A-share instrument listed (by symbol).
    pub fn first(&self) -> Option<String> {
        self.listed.keys().next().cloned()
    }

    /// Exchange and price scale of `symbol`.
    pub fn resolve(&self, symbol: &str) -> Result<(Exchange, u8), SymbolVerdict> {
        if symbol.len() != 6 || !symbol.bytes().all(|b| b.is_ascii_digit()) {
            return Err(SymbolVerdict::Malformed);
        }
        if let Some(v) = self.listed.get(symbol) {
            return Ok(*v);
        }
        if self.other_market.contains(symbol) {
            return Err(SymbolVerdict::Unknown);
        }
        Exchange::from_symbol(symbol)
            .map(|ex| (ex, self.default_scale))
            .ok_or(SymbolVerdict::Unknown)
    }
}

/// Random jitter in thousandths of the jitter span, -1000 ..= 1000.
pub type JitterFn = Arc<dyn Fn() -> i32 + Send + Sync>;

/// Uniformly random jitter.
pub fn random_jitter() -> JitterFn {
    Arc::new(|| {
        use rand::Rng;
        rand::thread_rng().gen_range(-1_000..=1_000)
    })
}

/// A fallback of the module: it takes a request the sources before it failed, or cannot take
/// while their breakers are open.
pub struct FallbackSource {
    /// The source.
    pub source: Arc<dyn CnaBarSource>,
    /// Kind and endpoint for the views.
    pub label: String,
}

/// One source of the module's chain, by rank (0 the primary).
pub struct ChainSource {
    /// The source.
    pub source: Arc<dyn CnaBarSource>,
    /// Kind and endpoint for the views (`tencent:https://...`).
    pub label: String,
    /// Timeout (milliseconds) of one of its regular requests.
    pub timeout_ms: u64,
    /// The settings of its breaker.
    pub breaker: BreakerConfig,
}

/// A rank of the chain as kept with a bar (the chain holds at most four sources), always below
/// [`AUTHORITY_RANK`].
pub(crate) fn rank_u8(rank: usize) -> u8 {
    u8::try_from(rank).unwrap_or(u8::MAX).min(AUTHORITY_RANK - 1)
}

/// What [`CnaModule::new`] needs.
pub struct CnaParts {
    /// `[markets.cna]`.
    pub cfg: CnaConfig,
    /// Trading calendar.
    pub calendar: CnaCalendar,
    /// Accepted symbols.
    pub instruments: CnaInstruments,
    /// Primary data source.
    pub source: Arc<dyn CnaBarSource>,
    /// Wall clock.
    pub clock: Clock,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
    /// Jitter of the fetch times.
    pub jitter: JitterFn,
    /// Primary source settings for the views (kind and endpoint).
    pub source_label: String,
    /// Ranked fallbacks after the primary (at most [`MAX_FALLBACKS`]); empty = the primary alone.
    pub fallbacks: Vec<FallbackSource>,
    /// The exchange source of the after-close revision; `None` = no revision, whatever
    /// `[markets.cna.revise] enabled` says.
    pub revise: Option<ReviseSource>,
    /// Store of bars and the fetch log; `None` keeps bars in memory only.
    pub store: Option<Store>,
}

/// The A-share market module.
pub struct CnaModule {
    pub(crate) cfg: CnaConfig,
    pub(crate) plan: DayPlan,
    pub(crate) tz: Tz,
    pub(crate) rules: BarRules,
    pub(crate) calendar: CnaCalendar,
    pub(crate) instruments: CnaInstruments,
    pub(crate) chain: Vec<ChainSource>,
    pub(crate) revise: Option<ReviseSource>,
    pub(crate) clock: Clock,
    pub(crate) metrics: Arc<QuoteMetrics>,
    pub(crate) jitter: JitterFn,
    pub(crate) shared: Mutex<Shared>,
    pub(crate) wake: Notify,
    pub(crate) store: Option<Store>,
}

impl CnaModule {
    /// The module of `parts`; nothing runs until [`MarketModule::spawn`]. Each source of the
    /// chain takes its request timeout and breaker settings by its name (the settings of that
    /// kind; another name takes the shared ones). The sources need distinct names; the revision's
    /// source needs the name of an exchange source kind (`sse`), which its stored bars carry.
    pub fn new(parts: CnaParts) -> Result<Arc<Self>, String> {
        let params = parts.cfg.market_params();
        let tz = params.tz()?;
        let plan = DayPlan::of(&parts.cfg);
        let rules = BarRules::of(&parts.cfg, params.price_scale)?;
        if parts.fallbacks.len() > MAX_FALLBACKS {
            return Err(format!(
                "[markets.cna.source] at most {MAX_FALLBACKS} fallbacks, got {}",
                parts.fallbacks.len()
            ));
        }
        let link = |source: Arc<dyn CnaBarSource>, label: String| {
            let name = source.name();
            ChainSource {
                timeout_ms: parts.cfg.source.timeout_of_name(name),
                breaker: parts.cfg.breaker.of_name(name),
                source,
                label,
            }
        };
        let chain: Vec<ChainSource> = std::iter::once(link(parts.source, parts.source_label))
            .chain(parts.fallbacks.into_iter().map(|f| link(f.source, f.label)))
            .collect();
        let names: Vec<&str> = chain.iter().map(|c| c.source.name()).collect();
        if let Some((_, twice)) = names.iter().enumerate().find(|(i, n)| names[..*i].contains(n)) {
            return Err(format!(
                "[markets.cna.source] the sources of the chain need distinct names ({twice} appears twice)"
            ));
        }
        if let Some(authority) = names.iter().find(|n| SourceKind::is_authority_name(n)) {
            return Err(format!(
                "[markets.cna.source] the exchange source {authority} cannot be in the chain"
            ));
        }
        if let Some(r) = &parts.revise {
            if !SourceKind::is_authority_name(r.source.name()) {
                return Err(format!(
                    "[markets.cna.revise] the source {:?} is not an exchange source (sse)",
                    r.source.name()
                ));
            }
        }
        let breakers: Vec<BreakerConfig> = chain.iter().map(|c| c.breaker.clone()).collect();
        let now = parts.clock.now_us();
        let shared = Shared::new(&parts.cfg, now, &breakers);
        Ok(Arc::new(Self {
            plan,
            tz,
            rules,
            calendar: parts.calendar,
            instruments: parts.instruments,
            chain,
            revise: parts.revise,
            clock: parts.clock,
            metrics: parts.metrics,
            jitter: parts.jitter,
            shared: Mutex::new(shared),
            wake: Notify::new(),
            store: parts.store,
            cfg: parts.cfg,
        }))
    }

    /// The day plan.
    pub fn plan(&self) -> &DayPlan {
        &self.plan
    }

    pub(crate) fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The chain of sources, by rank.
    pub fn chain(&self) -> &[ChainSource] {
        &self.chain
    }

    /// Names of the chain's sources, by rank.
    pub fn chain_names(&self) -> Vec<&'static str> {
        self.chain.iter().map(|c| c.source.name()).collect()
    }

    /// The source of rank `rank` (the last one beyond the chain).
    pub(crate) fn source_at(&self, rank: usize) -> &dyn CnaBarSource {
        self.chain[rank.min(self.chain.len() - 1)].source.as_ref()
    }

    /// Name of the source of rank `rank`.
    pub(crate) fn name_at(&self, rank: usize) -> &'static str {
        self.source_at(rank).name()
    }

    /// Rank of the source named `name`; `None` for a source not in the chain.
    pub fn rank_of(&self, name: &str) -> Option<usize> {
        self.chain.iter().position(|c| c.source.name() == name)
    }

    /// The rank a bar the source named `name` gave keeps in memory: [`AUTHORITY_RANK`] for an
    /// exchange source, else its rank in the chain; `None` for another source outside the chain.
    pub fn stored_rank(&self, name: &str) -> Option<u8> {
        if SourceKind::is_authority_name(name) {
            return Some(AUTHORITY_RANK);
        }
        self.rank_of(name).map(rank_u8)
    }

    /// Name of the source whose answers are used now: the active one as last noted.
    pub(crate) fn current_name(&self, sh: &Shared) -> &'static str {
        self.name_at(sh.serving)
    }

    /// Local time of `us`.
    pub fn to_local(&self, us: i64) -> NaiveDateTime {
        DateTime::from_timestamp_micros(us)
            .map(|t| t.with_timezone(&self.tz).naive_local())
            .unwrap_or_default()
    }

    /// `local` as UTC unix microseconds.
    pub fn to_utc(&self, local: NaiveDateTime) -> i64 {
        self.tz
            .from_local_datetime(&local)
            .earliest()
            .map_or(0, |t| t.timestamp_micros())
    }

    /// Whether `day` trades, with a holiday detected today taken into account.
    pub(crate) fn is_trading(&self, sh: &Shared, day: NaiveDate) -> bool {
        self.calendar.is_trading_day(day) && !(sh.closed_detected && sh.day == Some(day))
    }

    /// Market state at `now_us`.
    pub(crate) fn phase(&self, sh: &Shared, now_us: i64) -> MarketPhase {
        let local = self.to_local(now_us);
        market_phase(self.is_trading(sh, local.date()), &self.plan.windows, local.time())
    }

    /// Freshness deadline of a price fetched at `now_us`: inside a window the next fetch (one
    /// effective cycle later) plus one effective cycle; outside, the first round of the next
    /// window plus one effective cycle.
    pub(crate) fn symbol_fresh_until(&self, sh: &Shared, now_us: i64) -> Option<i64> {
        let local = self.to_local(now_us);
        let s = &self.cfg.schedule;
        let eff = sh.effective_cycle_s;
        let next = local + chrono::Duration::seconds(i64::from(eff));
        fresh_until(local, Some(next), &self.plan.windows, s.cycle_s, eff, s.settle_s, |d| {
            self.is_trading(sh, d)
        })
        .map(|t| self.to_utc(t))
    }

    /// Freshness deadline of the market's prices at `now_us`: inside a window the next round
    /// plus one effective cycle; outside, the first round of the next window plus one cycle.
    pub(crate) fn market_fresh_until(&self, sh: &Shared, now_us: i64) -> i64 {
        let local = self.to_local(now_us);
        let s = &self.cfg.schedule;
        let next = self
            .plan
            .rounds
            .iter()
            .find(|r| r.at > local.time())
            .map(|r| local.date().and_time(r.at));
        fresh_until(
            local,
            next,
            &self.plan.windows,
            s.cycle_s,
            sh.effective_cycle_s,
            s.settle_s,
            |d| self.is_trading(sh, d),
        )
        .map_or(0, |t| self.to_utc(t))
    }

    fn day_number(d: NaiveDate) -> u32 {
        d.format("%Y%m%d").to_string().parse().unwrap_or(0)
    }

    fn snapshot_of(&self, sh: &Shared, symbol: &str) -> Option<QuoteSnapshot> {
        let st = sh.symbols.get(symbol)?;
        let newest = st.bars.newest()?;
        let close_time = self.plan.close_time();
        let is_close_bar = |end: i64| close_time.is_some_and(|c| self.to_local(end).time() == c);
        let prev_close = st
            .bars
            .newest_before_day(newest.trading_day)
            .filter(|b| is_close_bar(b.bar.bar_end_us))
            .map(|b| b.bar.close.clone());
        let close = (newest.bar.is_final && is_close_bar(newest.bar.bar_end_us)).then(|| newest.bar.close.clone());
        Some(QuoteSnapshot {
            market: CNA_MARKET,
            symbol: symbol.to_string(),
            trading_day: newest.trading_day,
            last: Some(newest.bar.close.clone()),
            prev_close,
            close,
            ts_us: newest.bar.bar_end_us,
            status: if sh.any_closed() {
                QuoteStatus::Normal
            } else {
                QuoteStatus::Stale
            },
            fresh_until_us: st.fresh_until_us,
            bar_end_us: Some(newest.bar.bar_end_us),
            period_s: Some(self.cfg.schedule.bar_period_s),
            bar_final: Some(newest.bar.is_final),
            ..QuoteSnapshot::default()
        })
    }

    fn schedule_view(&self, sh: &Shared, now_us: i64) -> Value {
        let local = self.to_local(now_us);
        let hm = |t: NaiveTime| t.format("%H:%M:%S").to_string();
        let kind = |k: RoundKind| match k {
            RoundKind::Regular => "regular",
            RoundKind::BreakSweep => "break_sweep",
            RoundKind::CloseSweep => "close_sweep",
        };
        let symbols: Vec<Value> = sh
            .symbols
            .iter()
            .map(|(s, st)| {
                json!({
                    "symbol": s,
                    "exchange": st.exchange.as_str(),
                    "active": sh.active.contains(s),
                    "last_fetch_us": st.last_fetch_us,
                    "last_success_us": st.last_success_us,
                    "last_outcome": st.last_outcome,
                    "last_source": st.last_source,
                    "fetches": st.fetches,
                    "bars": st.bars.len(),
                    "newest_bar_us": st.bars.newest().map(|b| b.bar.bar_end_us),
                    "unknown": st.unknown,
                    "empty_streak": st.empty_streak,
                    "fresh_until_us": st.fresh_until_us,
                    "history": history_view(&st.history),
                })
            })
            .collect();
        let next = runner::next_round(self, sh, local).map(|r| json!({ "at": hm(r.at), "kind": kind(r.kind) }));
        json!({
            "market": "cna",
            "as_of_us": now_us,
            "local_time": local.format("%Y-%m-%d %H:%M:%S").to_string(),
            "timezone": self.cfg.timezone,
            "trading_day": Self::day_number(local.date()),
            "trading": self.is_trading(sh, local.date()),
            "holiday_detected": sh.closed_detected,
            "state": phase_name(self.phase(sh, now_us)),
            "cycle_s": self.cfg.schedule.cycle_s,
            "effective_cycle_s": sh.effective_cycle_s,
            "capacity": self.plan.capacity,
            "min_interval_ms": self.cfg.schedule.min_interval_ms,
            "windows": self.plan.windows.iter().map(|w| format!("{}-{}", w.start.format("%H:%M"), w.end.format("%H:%M"))).collect::<Vec<_>>(),
            "rounds": self.plan.rounds.len(),
            "next_round": next,
            "round": sh.round.as_ref().map(|r| json!({
                "kind": kind(r.kind),
                "at": hm(r.at),
                "started_us": r.start_us,
                "done": r.next,
                "total": r.list.len(),
                "spacing_ms": r.spacing_ms,
            })),
            "last_round": sh.last_round.as_ref().map(|r| json!({
                "kind": kind(r.kind),
                "at": hm(r.at),
                "started_us": r.start_us,
                "ended_us": r.end_us,
                "symbols": r.symbols,
                "ok": r.stats.ok,
                "unknown": r.stats.unknown,
                "empty": r.stats.empty,
                "anomaly": r.stats.anomaly,
                "skipped": r.stats.skipped,
                "bars_new": r.stats.new_bars,
                "bars_changed": r.stats.changed_bars,
            })),
            "session_closed_day": sh.session_closed_day,
            "first_queue": sh.first.len(),
            "history_bars": if self.history_enabled() { self.history_window() } else { 0 },
            "history_running": sh.history_running,
            "active": sh.active.len(),
            "symbols": symbols,
        })
    }

    /// The breaker of the source of rank `rank` for `/admin/source`, with its settings.
    fn breaker_view(&self, rank: usize, b: &Breaker) -> Value {
        let (state, until) = breaker_state(b);
        let cfg = &self.chain[rank].breaker;
        json!({
            "state": state,
            "until_us": until,
            "consecutive": b.consecutive(),
            "backoff_s": b.backoff_s(),
            "trips": b.trips(),
            "last_reason": b.last_reason(),
            "trip_after": cfg.trip_after,
            "block_statuses": cfg.block_statuses,
            "backoff_initial_s": cfg.backoff_initial_s,
            "backoff_max_s": cfg.backoff_max_s,
        })
    }

    /// The source of rank `rank` with its breaker, its clock skew and today's counts, for the
    /// fetch status; `serving` is the rank of the source taking the requests now.
    fn fetch_source(&self, sh: &Shared, rank: usize, serving: Option<usize>) -> FetchSource {
        let src = &sh.sources[rank];
        let (state, until_us) = breaker_state(&src.breaker);
        let day: SourceDay = sh.stats.source(rank);
        FetchSource {
            name: self.name_at(rank).to_string(),
            role: role_name(rank).to_string(),
            rank: rank_u8(rank),
            serving: serving == Some(rank),
            breaker: FetchBreaker {
                state: state.to_string(),
                until_us,
                consecutive: src.breaker.consecutive(),
                backoff_s: src.breaker.backoff_s(),
                trips: src.breaker.trips(),
                last_reason: src.breaker.last_reason().map(str::to_string),
            },
            clock_skew_ms: src.skew_ms,
            today: day.view(),
        }
    }

    /// When each active symbol is fetched next at `now_us`, with whether it is an estimate: its
    /// slot in the running round; at once while it waits for its first fetch; else its place in
    /// the round `next` ([`stats::next_fetches`]), whose spacing follows from the symbols active
    /// now. An unknown symbol waiting to be asked again has none.
    fn next_fetches(&self, sh: &Shared, next: Option<(Round, i64)>, now_us: i64) -> BTreeMap<String, (i64, bool)> {
        let s = &self.cfg.schedule;
        let pending: BTreeMap<String, i64> = sh
            .round
            .as_ref()
            .map(|run| {
                (run.next..run.list.len())
                    .filter(|i| sh.active.contains(&run.list[*i]))
                    .map(|i| {
                        let offset = i64::try_from(run.offsets_ms[i])
                            .unwrap_or(i64::MAX)
                            .saturating_mul(1_000);
                        (run.list[i].clone(), run.start_us.saturating_add(offset))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let candidates: Vec<(String, u8, Option<i64>)> = sh
            .active
            .iter()
            .filter_map(|sym| {
                let st = sh.symbols.get(sym)?;
                (!(st.unknown && st.unknown_skip > 0)).then(|| (sym.clone(), st.tier, st.last_success_us))
            })
            .collect();
        let spacing = match next {
            Some((r, _)) if r.kind == RoundKind::Regular => {
                let eff = match s.overflow {
                    Overflow::Stretch => {
                        effective_cycle_s(s.cycle_s, s.reserve_pct, s.min_interval_ms, sh.active.len())
                    }
                    Overflow::Reject => s.cycle_s,
                };
                spacing_ms(eff, s.reserve_pct, s.min_interval_ms, candidates.len())
            }
            _ => s.min_interval_ms,
        };
        let mut out = stats::next_fetches(&pending, candidates, next.map(|(_, at)| at), spacing);
        for sym in sh.first.iter().filter(|x| sh.active.contains(*x)) {
            out.insert(sym.clone(), (now_us, true));
        }
        out
    }

    /// The fetch status at `now_us` with the registry's `reasons` (see
    /// [`kunlun_common::quote::admin`]): every symbol active since the start, or beyond
    /// [`MAX_FETCH_SYMBOLS`] the ones [`stats::listed_symbols`] keeps.
    fn fetch_status_of(&self, sh: &Shared, reasons: &BTreeMap<String, SymbolReason>, now_us: i64) -> FetchStatus {
        let local = self.to_local(now_us);
        let s = &self.cfg.schedule;
        let hm = |t: NaiveTime| t.format("%H:%M:%S").to_string();
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let next = self.round_after(sh, local);
        let next_fetches = self.next_fetches(sh, next, now_us);
        let serving = sh.active_rank(now_us);
        let sources = (0..self.chain.len())
            .map(|rank| self.fetch_source(sh, rank, serving))
            .collect();
        let listed = (sh.symbols.len() > MAX_FETCH_SYMBOLS).then(|| {
            let all = sh
                .symbols
                .iter()
                .map(|(sym, st)| (sym.as_str(), sh.active.contains(sym), st.last_fetch_us))
                .collect();
            stats::listed_symbols(all, MAX_FETCH_SYMBOLS)
        });
        let symbols = sh
            .symbols
            .iter()
            .filter(|(sym, _)| listed.as_ref().is_none_or(|l| l.contains(sym.as_str())))
            .map(|(sym, st)| {
                let active = sh.active.contains(sym);
                let reason = reasons.get(sym).cloned().unwrap_or_default();
                let (next_fetch_us, next_fetch_estimated) = match next_fetches.get(sym) {
                    Some((at, estimated)) if active => (Some(*at), *estimated),
                    _ => (None, false),
                };
                FetchSymbol {
                    symbol: sym.clone(),
                    exchange: st.exchange.as_str().to_string(),
                    active,
                    tier: active.then_some(st.tier),
                    subscribers: reason.subscribers,
                    watchlist: reason.watchlist,
                    lingering_until_us: reason.lingering_until_us,
                    unknown: st.unknown,
                    empty_streak: st.empty_streak,
                    history: st.history.state.as_str().to_string(),
                    last_fetch_us: st.last_fetch_us,
                    last_success_us: st.last_success_us,
                    last_outcome: st.last_outcome.to_string(),
                    last_source: st.last_source.to_string(),
                    next_fetch_us,
                    next_fetch_estimated,
                    newest_bar_us: st.bars.newest().map(|b| b.bar.bar_end_us),
                    fresh_until_us: st.fresh_until_us,
                    today: sh.stats.symbols.get(sym).copied().unwrap_or_default().view(),
                    recent: sh
                        .stats
                        .recent
                        .get(sym)
                        .map(|r| r.iter().map(stats::FetchRecord::view).collect())
                        .unwrap_or_default(),
                }
            })
            .collect();
        let day = &sh.stats.day;
        FetchStatus {
            market: "cna".to_string(),
            as_of_us: now_us,
            trading_day: Self::day_number(local.date()),
            state: phase_name(self.phase(sh, now_us)).to_string(),
            settings: FetchSettings {
                cycle_s: s.cycle_s,
                bar_period_s: s.bar_period_s,
                settle_s: s.settle_s,
                min_interval_ms: s.min_interval_ms,
                jitter_pct: s.jitter_pct,
                reserve_pct: s.reserve_pct,
                overflow: match s.overflow {
                    Overflow::Stretch => "stretch",
                    Overflow::Reject => "reject",
                }
                .to_string(),
                max_symbols: count(s.max_symbols),
                request_timeout_ms: self.cfg.source.request_timeout_ms,
                history_bars: if self.history_enabled() {
                    self.history_window()
                } else {
                    0
                },
            },
            capacity: FetchCapacity {
                budget_ms: round_budget_ms(s.cycle_s, s.reserve_pct),
                symbols: count(self.plan.capacity),
                active: count(sh.active.len()),
                effective_cycle_s: sh.effective_cycle_s,
                first_queue: count(sh.first.len()),
                history_pending: count(
                    sh.active
                        .iter()
                        .filter(|x| sh.symbols.get(*x).is_some_and(|st| st.history.state.pending()))
                        .count(),
                ),
            },
            round: sh.round.as_ref().map(|r| FetchRunning {
                kind: r.kind.as_str().to_string(),
                at: hm(r.at),
                started_us: r.start_us,
                done: count(r.next),
                total: count(r.list.len()),
                spacing_ms: r.spacing_ms,
                effective_cycle_s: r.effective_cycle_s,
                need_ms: r.need_ms,
                late_ms: r.max_late_ms,
            }),
            next_round: next.map(|(r, at_us)| FetchNextRound {
                kind: r.kind.as_str().to_string(),
                at: hm(r.at),
                at_us,
            }),
            rounds: sh.stats.rounds.iter().map(stats::RoundRecord::view).collect(),
            today: FetchToday {
                since_us: sh.stats.since_us,
                requests: day.requests,
                overruns: day.overruns,
                stretched_s: day.stretched_s,
                max_active: count(day.max_active),
                capacity_high_us: day.capacity_high_us,
                fallback: FetchFallback {
                    primary_failed: day.primary_failed,
                    primary_paused: day.primary_paused,
                },
            },
            sources,
            symbols,
            revise: Some(self.revise_view(sh, now_us)),
        }
    }

    /// Requests sent to the source named `name`, by outcome.
    fn requests_view(&self, name: &str) -> Value {
        let m = &self.metrics.source_fetch;
        let map: serde_json::Map<String, Value> = ["ok", "unknown", "empty", "anomaly", "blocked"]
            .iter()
            .map(|o| {
                (
                    (*o).to_string(),
                    json!(m.get(&[("market", "cna"), ("source", name), ("outcome", o)])),
                )
            })
            .collect();
        Value::Object(map)
    }

    /// `/admin/source` at `now_us`: the source taking requests now (`active`, `null` while every
    /// breaker is open), whether it is a fallback and since when, the requests the fallbacks took
    /// (`taken`), and every source of the chain in rank order (`sources`: `rank`, `role`, `name`,
    /// `source`, `max_bars`, `request_timeout_ms`, `breaker` with its settings, `requests` by
    /// outcome, `clock_skew_ms`).
    fn source_view(&self, sh: &Shared, now_us: i64) -> Value {
        let sources: Vec<Value> = self
            .chain
            .iter()
            .enumerate()
            .map(|(rank, c)| {
                json!({
                    "rank": rank,
                    "role": role_name(rank),
                    "name": c.source.name(),
                    "source": c.label,
                    "max_bars": c.source.max_bars(),
                    "request_timeout_ms": c.timeout_ms,
                    "breaker": self.breaker_view(rank, &sh.sources[rank].breaker),
                    "requests": self.requests_view(c.source.name()),
                    "clock_skew_ms": sh.sources[rank].skew_ms,
                })
            })
            .collect();
        let active = sh.active_rank(now_us);
        json!({
            "market": "cna",
            "active": active.map(|r| self.name_at(r)),
            "active_rank": active,
            "on_fallback": sh.on_fallback.is_some(),
            "on_fallback_since_us": sh.on_fallback,
            "history_timeout_ms": self.cfg.source.history_timeout_ms,
            "taken": {
                "primary_failed": self.metrics.fallback.get(&[("market", "cna"), ("reason", "primary_failed")]),
                "primary_paused": self.metrics.fallback.get(&[("market", "cna"), ("reason", "primary_paused")]),
            },
            "sources": sources,
        })
    }

    fn bars_view(&self, sh: &Shared, symbol: &str, day: Option<u32>) -> Option<Value> {
        let st = sh.symbols.get(symbol)?;
        let bars: Vec<Value> = st
            .bars
            .all()
            .filter(|b| day.is_none_or(|d| b.trading_day == d))
            .map(|b| {
                json!({
                    "bar_end_us": b.bar.bar_end_us,
                    "local": self.to_local(b.bar.bar_end_us).format("%Y-%m-%d %H:%M:%S").to_string(),
                    "trading_day": b.trading_day,
                    "open": b.bar.open,
                    "high": b.bar.high,
                    "low": b.bar.low,
                    "close": b.bar.close,
                    "volume": b.bar.volume,
                    "final": b.bar.is_final,
                    "rev": b.bar.rev,
                })
            })
            .collect();
        Some(json!({ "market": "cna", "symbol": symbol, "trading_day": day, "bars": bars }))
    }

    /// Load the stored bars of `symbol` from the previous trading day on into memory, once per
    /// symbol (see the module documentation); returns the bars kept. Without a store, or for a
    /// symbol the module does not accept, nothing happens.
    pub async fn seed(&self, symbol: &str) -> usize {
        let Some(store) = &self.store else {
            return 0;
        };
        let from_day = {
            let mut sh = self.lock();
            let Ok((exchange, scale)) = self.instruments.resolve(symbol) else {
                return 0;
            };
            let st = sh
                .symbols
                .entry(symbol.to_string())
                .or_insert_with(|| SymbolState::new(exchange, scale));
            if st.seeded {
                return 0;
            }
            st.seeded = true;
            let today = self.to_local(self.clock.now_us()).date();
            self.calendar.prev_trading_day(today).map_or(0, Self::day_number)
        };
        let rows = store
            .bars_from_day(symbol, self.cfg.schedule.bar_period_s, from_day)
            .await;
        let mut sh = self.lock();
        let Some(st) = sh.symbols.get_mut(symbol) else {
            return 0;
        };
        let scale = st.price_scale;
        rows.into_iter()
            .filter(|r| {
                st.bars.restore(
                    stored_bar(r.bar.clone(), scale),
                    r.trading_day,
                    self.stored_rank(&r.source),
                )
            })
            .count()
    }

    /// The update of `symbol` carrying `bars` (a catch-up), with the symbol's fetch state when it
    /// has one and the name of the source in use.
    fn update_of(&self, symbol: &str, bars: Vec<CnaBar>, trading_day: u32) -> CnaBarUpdate {
        let sh = self.lock();
        let source = self.current_name(&sh);
        match sh.symbols.get(symbol) {
            Some(st) => self.update(st, symbol, bars, trading_day, source),
            None => CnaBarUpdate {
                symbol: symbol.to_string(),
                period_s: self.cfg.schedule.bar_period_s,
                trading_day,
                bars,
                fetched_us: 0,
                source: source.to_string(),
                fresh_until_us: 0,
            },
        }
    }

    /// Update for `symbol` carrying `bars` produced by the source named `source`.
    pub(crate) fn update(
        &self,
        st: &SymbolState,
        symbol: &str,
        bars: Vec<CnaBar>,
        trading_day: u32,
        source: &str,
    ) -> CnaBarUpdate {
        CnaBarUpdate {
            symbol: symbol.to_string(),
            period_s: self.cfg.schedule.bar_period_s,
            trading_day,
            bars,
            fetched_us: st.fetched_us.max(0),
            source: source.to_string(),
            fresh_until_us: st.fresh_until_us.unwrap_or(0).max(0),
        }
    }
}

/// The history fetch of a symbol for `/admin/schedule`.
fn history_view(h: &HistoryStatus) -> Value {
    json!({
        "state": h.state.as_str(),
        "due_us": match h.state {
            History::Due(t) => Some(t),
            _ => None,
        },
        "stored": h.stored,
        "failures": h.failures,
        "last_error": h.last_error,
        "fetched_us": h.fetched_us,
        "bars": h.bars,
        "written": h.written,
        "earliest_us": h.earliest_us,
        "latest_us": h.latest_us,
    })
}

/// A stored bar with its prices in the instrument's scale, as normalization produced them when
/// the bar was first seen.
pub fn stored_bar(bar: CnaBar, scale: u8) -> CnaBar {
    let px = |s: String| normalize_price(&s, scale).map_or(s, |(p, _)| p.to_string());
    CnaBar {
        open: px(bar.open),
        high: px(bar.high),
        low: px(bar.low),
        close: px(bar.close),
        ..bar
    }
}

/// State name and pause end of a breaker for views.
fn breaker_state(b: &Breaker) -> (&'static str, Option<i64>) {
    match b.state() {
        BreakerState::Closed => ("closed", None),
        BreakerState::Open { until_us } => ("open", Some(until_us)),
        BreakerState::HalfOpen => ("half_open", None),
    }
}

/// Role of the source of rank `rank` in views: `primary` (rank 0) or `fallback`.
pub fn role_name(rank: usize) -> &'static str {
    if rank == 0 {
        "primary"
    } else {
        "fallback"
    }
}

/// Name of a market state for views and logs.
pub fn phase_name(p: MarketPhase) -> &'static str {
    match p {
        MarketPhase::Open => "open",
        MarketPhase::Break => "break",
        MarketPhase::Closed => "closed",
        MarketPhase::NonTrading => "non_trading",
        MarketPhase::Unknown => "unknown",
    }
}

#[async_trait]
impl MarketModule for CnaModule {
    fn market(&self) -> Market {
        Market::CnA
    }

    fn validate(&self, symbol: &str) -> Result<(), SymbolVerdict> {
        self.instruments.resolve(symbol).map(|_| ())
    }

    fn on_active_changed(&self, added: &[String], removed: &[String]) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        let history = self.history_enabled();
        let active = {
            let mut sh = self.lock();
            for s in removed {
                sh.active.remove(s);
                sh.first.retain(|x| x != s);
            }
            for s in added {
                let Ok((exchange, scale)) = self.instruments.resolve(s) else {
                    continue;
                };
                let st = sh
                    .symbols
                    .entry(s.clone())
                    .or_insert_with(|| SymbolState::new(exchange, scale));
                // A symbol active again is compared with the store again; a due or running
                // history fetch keeps its place.
                if !history {
                    st.history.state = History::Off;
                } else if !matches!(st.history.state, History::Due(_) | History::Running) {
                    st.history.state = History::Unchecked;
                }
                sh.active.insert(s.clone());
                if !sh.first.contains(s) {
                    sh.first.push_back(s.clone());
                }
            }
            let n = sh.active.len();
            sh.stats.note_active(n);
            n
        };
        info!(
            "quote.cna: active.changed added={} removed={} active={active}",
            added.join(","),
            removed.join(",")
        );
        self.wake.notify_one();
    }

    fn on_tiers_changed(&self, tiers: &[(String, u8)]) {
        if tiers.is_empty() {
            return;
        }
        {
            let mut sh = self.lock();
            for (s, tier) in tiers {
                if let Some(st) = sh.symbols.get_mut(s) {
                    st.tier = *tier;
                }
            }
        }
        let list: Vec<String> = tiers.iter().map(|(s, t)| format!("{s}:{t}")).collect();
        debug!("quote.cna: tiers.changed {}", list.join(","));
    }

    fn snapshot(&self, symbol: &str, _now_us: i64) -> Option<QuoteSnapshot> {
        self.snapshot_of(&self.lock(), symbol)
    }

    async fn catch_up(&self, symbol: &str, since_us: Option<i64>, limit: usize) -> CatchUp {
        let period = self.cfg.schedule.bar_period_s;
        let (mut bars, mut truncated, oldest, scale) = {
            let sh = self.lock();
            match sh.symbols.get(symbol) {
                None => (
                    Vec::new(),
                    false,
                    None,
                    self.instruments.resolve(symbol).map_or(2, |(_, s)| s),
                ),
                Some(st) => {
                    let (bars, more): (Vec<StoredBar>, bool) = match since_us {
                        None => (st.bars.newest().into_iter().take(limit).cloned().collect(), false),
                        Some(t) => {
                            let (b, more) = st.bars.after(t, limit);
                            (b.into_iter().cloned().collect(), more)
                        }
                    };
                    (bars, more, st.bars.oldest_end(), st.price_scale)
                }
            }
        };
        // Bars older than memory come from the store.
        if let Some(store) = &self.store {
            let from_store = |rows: Vec<crate::store::rows::BarRow>| -> Vec<StoredBar> {
                rows.into_iter()
                    .map(|r| StoredBar {
                        rank: self.stored_rank(&r.source),
                        bar: stored_bar(r.bar, scale),
                        trading_day: r.trading_day,
                    })
                    .collect()
            };
            match since_us {
                None if bars.is_empty() && limit > 0 => {
                    bars = from_store(store.bars_newest(symbol, period, 1).await);
                }
                Some(t) if oldest.is_none_or(|o| t < o.saturating_sub(i64::from(period) * 1_000_000)) && limit > 0 => {
                    let before = oldest.unwrap_or(i64::MAX);
                    let mut older = from_store(
                        store
                            .bars_between(symbol, period, t, before, limit.saturating_add(1))
                            .await,
                    );
                    if !older.is_empty() {
                        older.extend(bars);
                        truncated |= older.len() > limit;
                        older.truncate(limit);
                        bars = older;
                    }
                }
                _ => {}
            }
        }
        let Some(day) = bars.last().map(|b| b.trading_day) else {
            return CatchUp {
                events: Vec::new(),
                truncated,
            };
        };
        let bars = bars.into_iter().map(|b| b.bar).collect();
        CatchUp {
            events: vec![kunlun_common::quote::sub::MarketEvent::Cna(
                self.update_of(symbol, bars, day),
            )],
            truncated,
        }
    }

    fn schedule(&self, now_us: i64) -> MarketSchedule {
        let sh = self.lock();
        MarketSchedule {
            market: CNA_MARKET,
            cycle_s: sh.effective_cycle_s,
            bar_period_s: self.cfg.schedule.bar_period_s,
            state: self.phase(&sh, now_us),
            fresh_until_us: self.market_fresh_until(&sh, now_us),
            session_closed_day: sh.session_closed_day,
        }
    }

    fn is_unknown(&self, symbol: &str) -> bool {
        self.lock().symbols.get(symbol).is_some_and(|s| s.unknown)
    }

    fn capacity(&self) -> Option<usize> {
        let s = &self.cfg.schedule;
        let limit = (s.max_symbols > 0).then_some(s.max_symbols);
        match s.overflow {
            Overflow::Stretch => limit,
            Overflow::Reject => Some(limit.map_or(self.plan.capacity, |l| l.min(self.plan.capacity))),
        }
    }

    fn gauges(&self, now_us: i64) -> Vec<Gauge> {
        let sh = self.lock();
        let m = [("market", "cna")];
        let local = self.to_local(now_us);
        let in_window = self.is_trading(&sh, local.date())
            && matches!(moment(&self.plan.windows, local.time()), Moment::InWindow(_));
        let stale = if in_window {
            sh.active
                .iter()
                .filter(|s| {
                    sh.symbols
                        .get(*s)
                        .and_then(|st| st.fresh_until_us)
                        .is_none_or(|t| t < now_us)
                })
                .count()
        } else {
            0
        };
        let history_pending = sh
            .active
            .iter()
            .filter(|s| sh.symbols.get(*s).is_some_and(|st| st.history.state.pending()))
            .count();
        let primary = &sh.sources[0];
        let mut out = vec![
            Gauge::new("active_symbols", &m, i64::try_from(sh.active.len()).unwrap_or(i64::MAX)),
            Gauge::new("effective_cycle_s", &m, i64::from(sh.effective_cycle_s)),
            Gauge::new("breaker_open", &m, i64::from(primary.breaker.is_open())),
            Gauge::new("symbol_stale", &m, i64::try_from(stale).unwrap_or(i64::MAX)),
            Gauge::new(
                "history_pending",
                &m,
                i64::try_from(history_pending).unwrap_or(i64::MAX),
            ),
        ];
        if self.chain.len() > 1 {
            out.push(Gauge::new("fallback_active", &m, i64::from(sh.on_fallback.is_some())));
        }
        if let Some(skew) = primary.skew_ms {
            out.push(Gauge::new("clock_skew_ms", &m, skew));
        }
        for (rank, src) in sh.sources.iter().enumerate() {
            let labels = [("market", "cna"), ("source", self.name_at(rank))];
            out.push(Gauge::new(
                "source_breaker_open",
                &labels,
                i64::from(src.breaker.is_open()),
            ));
            if let Some(skew) = src.skew_ms {
                out.push(Gauge::new("source_clock_skew_ms", &labels, skew));
            }
        }
        out
    }

    fn admin(&self, view: AdminView<'_>, now_us: i64) -> Option<Value> {
        let sh = self.lock();
        match view {
            AdminView::Schedule => Some(self.schedule_view(&sh, now_us)),
            AdminView::Source => Some(self.source_view(&sh, now_us)),
            AdminView::Bars { symbol, day } => self.bars_view(&sh, symbol, day),
        }
    }

    fn fetch_status(&self, reasons: &BTreeMap<String, SymbolReason>, now_us: i64) -> Option<FetchStatus> {
        Some(self.fetch_status_of(&self.lock(), reasons, now_us))
    }

    fn spawn(self: Arc<Self>, ctx: ModuleCtx) -> Vec<NamedTask> {
        vec![NamedTask {
            name: "cna_runner",
            handle: tokio::spawn(self.run(ctx)),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_plan() {
        let plan = DayPlan::of(&CnaConfig::default());
        assert_eq!(
            plan.to_string(),
            "cycle_s=300 windows=09:30-11:30,13:00-15:00 bars=48 rounds=46 sweeps=11:30:30,15:00:30 capacity=270"
        );
        assert_eq!(plan.close_time(), NaiveTime::from_hms_opt(15, 0, 0));
        let mut cfg = CnaConfig::default();
        cfg.schedule.cycle_s = 900;
        assert_eq!(
            DayPlan::of(&cfg).to_string(),
            "cycle_s=900 windows=09:30-11:30,13:00-15:00 bars=48 rounds=14 sweeps=11:30:30,15:00:30 capacity=810"
        );
    }

    #[test]
    fn symbols_resolve_by_instrument_file_then_prefix() {
        let params = MarketParams::cna_default();
        let repo = StaticSymbolRepository::from_toml_str(
            "[[instrument]]\nsymbol = \"510300\"\nmarket = \"cna\"\nexchange = \"sse\"\nprice_scale = 3\n\n[[instrument]]\nsymbol = \"EURUSD\"\nmarket = \"fx\"\n"
        ).unwrap();
        let i = CnaInstruments::from_repo(&repo, &params);
        assert_eq!(i.len(), 1);
        assert!(!i.is_empty());
        assert_eq!(i.resolve("510300"), Ok((Exchange::Sse, 3)), "an ETF from the file");
        assert_eq!(i.resolve("600519"), Ok((Exchange::Sse, 2)), "by prefix");
        assert_eq!(i.resolve("000001"), Ok((Exchange::Szse, 2)));
        assert_eq!(
            i.resolve("830799"),
            Err(SymbolVerdict::Unknown),
            "Beijing is not traded"
        );
        assert_eq!(i.resolve("EURUSD"), Err(SymbolVerdict::Malformed));
        assert_eq!(i.resolve("60051"), Err(SymbolVerdict::Malformed));
        let none = CnaInstruments::load(None, &params).unwrap();
        assert_eq!(none.resolve("510300"), Err(SymbolVerdict::Unknown));
        let dir = tempfile::tempdir().unwrap();
        assert!(CnaInstruments::load(Some(&dir.path().join("missing.toml")), &params)
            .unwrap()
            .is_empty());
        std::fs::write(dir.path().join("bad.toml"), "[[instrument]]\nsymbol = 1\n").unwrap();
        assert!(CnaInstruments::load(Some(&dir.path().join("bad.toml")), &params).is_err());
    }
}
