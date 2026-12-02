//! K19: the A-share engine's subscription at the quote service (subscriber `order-cna`), built on
//! the shared [`SubscriptionClient`]. Used with `[engine.cna] fill_mode = "quote_bar"`.
//!
//! ```text
//! cna engine --interest (symbol -> earliest acceptance)--> QuoteLink --set_desired--> SubscriptionClient --[0x15]--> quote
//! quote --[0x16] pushes and catch-up--> SubscriptionClient --events in order--> QuoteLink --BarSink--> cna engine
//! ```
//!
//! # Desired set
//!
//! The symbols with orders resting for bars, each with the acceptance time of its earliest order
//! as the catch-up start. The engine rebuilds it from the journal before it starts, so the first
//! declaration after a restart is a `sync` of exactly the symbols that still have resting orders;
//! when the last order of a symbol fills, is canceled or expires, the symbol leaves the set and
//! the client sends `remove`. Bars of a symbol sent again by a catch-up fill nothing twice (the
//! engine rebuilt which bars each order used and how much of each pool is gone).
//!
//! # Events
//!
//! | Event | Engine command |
//! |---|---|
//! | bars of a symbol | `Bars` (the engine uses complete bars only) |
//! | `session_closed` notice of the A-share market | `SessionClosed`, after the bars delivered before it |
//! | answer whose A-share schedule names a closed day not forwarded yet | `SessionClosed`, after that answer's catch-up events (or shortly after the answer when it has none) |
//! | link up / down | `FeedStatus` (logged; resting orders stay) |
//! | trading calendar (`[calendar] source = "quote"`) | none: the engine's holidays are replaced at once ([`CalendarLink::apply`]) |
//! | other notices, unknown or refused symbols | logged |
//!
//! A closed day is forwarded once; the engine's `expire_deadline` covers a close the service never
//! announces.
//!
//! # Trading calendar
//!
//! With `[calendar] source = "quote"` every control request declares the `calendar` feature. The
//! quote service answers with its calendar (delivered right after the answer, before its
//! catch-up) and pushes every change; an answer carries none while the service has no calendar
//! yet.
//!
//! | Situation | Holidays of the engine | Origin |
//! |---|---|---|
//! | the service sent a calendar | that calendar for the years it covers, the holiday file for the others | `quote` |
//! | no calendar from the service yet, a valid cache | the cached calendar merged the same way | `cache` |
//! | neither | the holiday file alone | `file` |
//!
//! A calendar from the service is used whatever its version (a version below the one in use is
//! logged as `order.calendar: version.regressed`), replaces the engine's holidays from the next
//! entry check on (orders already resting are not affected), and is written to
//! `{[order] data_dir}/{[calendar] cache_dir}/cna.json` together with
//! `cna_holidays.generated.txt`. Each one is logged as
//! `order.calendar: applied version=… sha256=… years=[…] origin=quote`: the log and the cache file
//! show which calendar the service uses.

use std::collections::BTreeSet;
use std::time::Duration;

use chrono::NaiveDate;
use kunlun_common::market::trading_calendar::cache::{merge_with_fallback, CalendarCache, CalendarOrigin};
use kunlun_common::market::trading_calendar::CalendarSnapshot;
use kunlun_common::market::{HolidayCalendar, Market, SwappableCalendar};
use kunlun_common::quote::client::{DesiredSet, SubscriptionClient, SubscriptionEvent, SubscriptionSettings};
use kunlun_common::quote::cna::CNA_MARKET;
use kunlun_common::quote::sub::{MarketEvent, MarketSchedule, Notice, FEATURE_CALENDAR};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_channel::RedundantConfig;
use kunlun_sim_core::bar_match::BarView;
use kunlun_sim_core::{BarSink, Interest};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::QuoteLinkSection;

/// How long a closed day taken from an answer waits for that answer's catch-up events.
pub const ANSWER_CLOSE_DELAY: Duration = Duration::from_millis(500);

/// The client's desired set for `interest`.
pub fn desired_of(interest: &Interest) -> DesiredSet {
    interest
        .iter()
        .map(|(symbol, accepted_us)| {
            (
                QuoteSymbol {
                    market: CNA_MARKET,
                    symbol: symbol.clone(),
                },
                Some(*accepted_us),
            )
        })
        .collect()
}

/// One command for the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Feed {
    /// Bars of a symbol in ascending end time.
    Bars {
        /// Symbol.
        symbol: String,
        /// Bars.
        bars: Vec<BarView>,
    },
    /// The quote service closed this trading day's session.
    SessionClosed(NaiveDate),
    /// The quote service's trading calendar (not an engine command: replaces its holidays).
    Calendar(CalendarSnapshot),
}

/// `YYYYMMDD` as a date.
pub fn trading_day(v: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt(i32::try_from(v / 10_000).ok()?, (v / 100) % 100, v % 100)
}

/// Engine commands and calendars for market events, in order. Bars that cannot be read are
/// skipped (logged); notices other than the A-share session close are logged only.
pub fn feeds_of(events: Vec<MarketEvent>) -> Vec<Feed> {
    let mut out = Vec::new();
    for ev in events {
        match ev {
            MarketEvent::Cna(u) => {
                let mut bars = Vec::with_capacity(u.bars.len());
                for b in &u.bars {
                    match BarView::from_cna(b, u.period_s) {
                        Ok(v) => bars.push(v),
                        Err(e) => warn!(
                            "order.quote: bar.invalid sym={} end.us={} err=\"{e}\"",
                            u.symbol, b.bar_end_us
                        ),
                    }
                }
                if !bars.is_empty() {
                    out.push(Feed::Bars { symbol: u.symbol, bars });
                }
            }
            MarketEvent::Notice {
                notice:
                    Notice::SessionClosed {
                        market,
                        trading_day: day,
                    },
            } if market == CNA_MARKET => match trading_day(day) {
                Some(d) => out.push(Feed::SessionClosed(d)),
                None => warn!("order.quote: session.closed.invalid day={day}"),
            },
            MarketEvent::Notice { notice } => log_notice(&notice),
            MarketEvent::Calendar { calendar } => out.push(Feed::Calendar(calendar)),
            MarketEvent::Instruments { .. } | MarketEvent::Unknown => {}
        }
    }
    out
}

fn log_notice(notice: &Notice) {
    match notice {
        Notice::SymbolUnknown { market, symbol } => {
            warn!("order.quote: symbol.unknown market={market} sym={symbol} rsn=\"its resting orders only expire\"")
        }
        Notice::SourceDegraded {
            market,
            reason,
            until_us,
        } => warn!("order.quote: source.degraded market={market} until.us={until_us} rsn=\"{reason}\""),
        Notice::SourceRecovered { market } => info!("order.quote: source.recovered market={market}"),
        Notice::ShuttingDown => {
            warn!("order.quote: service.stopping rsn=\"the quote service announced a planned stop\"")
        }
        Notice::NonTradingDay { market, trading_day } => {
            info!("order.quote: non.trading.day market={market} day={trading_day}")
        }
        Notice::MarketState {
            market,
            state,
            fresh_until_us,
        } => debug!("order.quote: market.state market={market} state={state:?} fresh.until.us={fresh_until_us}"),
        Notice::SessionClosed { market, trading_day } => {
            debug!("order.quote: session.closed.other market={market} day={trading_day}")
        }
        Notice::Unknown => {}
    }
}

/// The A-share closed day an answer reports.
pub fn closed_day_of(schedules: &[MarketSchedule]) -> Option<NaiveDate> {
    schedules
        .iter()
        .find(|s| s.market == CNA_MARKET)
        .and_then(|s| s.session_closed_day)
        .and_then(trading_day)
}

/// The A-share engine's holidays kept current by K19 (`[calendar] source = "quote"`): the
/// calendar the engine reads, the holiday file it falls back to for the years kunlun-quote's
/// calendar does not cover, and the cache of the last calendar received.
pub struct CalendarLink {
    calendar: SwappableCalendar,
    fallback: HolidayCalendar,
    cache: CalendarCache,
    /// Version and origin of the calendar in use; `None` while it is the holiday file alone
    current: Option<(u64, CalendarOrigin)>,
}

impl CalendarLink {
    /// Start from the cached calendar merged with the holiday file `fallback`, or from `fallback`
    /// alone when the cache holds no usable calendar.
    pub fn load(fallback: HolidayCalendar, cache: CalendarCache) -> Self {
        let cached = cache.load();
        let calendar = SwappableCalendar::new(merge_with_fallback(cached.as_ref(), &fallback));
        let link = Self {
            calendar,
            fallback,
            cache,
            current: cached.as_ref().map(|s| (s.version, CalendarOrigin::Cache)),
        };
        match &cached {
            Some(s) =>
                info!(
                    "order.calendar: loaded origin=cache version={} sha256={} years={:?} holidays={} dir=\"{}\"",
                    s.version,
                    s.sha256,
                    s.years,
                    link.holiday_count(),
                    link.cache.dir().display()
                ),
            None =>
                info!(
                    "order.calendar: loaded origin=file version=- holidays={} dir=\"{}\" rsn=\"no cached calendar: the holiday file is used until kunlun-quote answers\"",
                    link.holiday_count(),
                    link.cache.dir().display()
                ),
        }
        link
    }

    /// The calendar for the engine; every clone sees the calendars applied later.
    pub fn calendar(&self) -> SwappableCalendar {
        self.calendar.clone()
    }

    /// Where the calendar in use came from.
    pub fn origin(&self) -> CalendarOrigin {
        self.current.map_or(CalendarOrigin::File, |(_, o)| o)
    }

    /// Version of the calendar in use (`None`: the holiday file alone).
    pub fn version(&self) -> Option<u64> {
        self.current.map(|(v, _)| v)
    }

    /// A-share holidays in use.
    fn holiday_count(&self) -> usize {
        self.calendar.load().holiday_count(Market::CnA)
    }

    /// Use `snapshot` from kunlun-quote: merged with the holiday file it replaces the engine's
    /// holidays whatever its version, then it is cached. Returns `false` for a snapshot that
    /// fails its checks (ignored).
    pub fn apply(&mut self, snapshot: &CalendarSnapshot) -> bool {
        if let Err(e) = snapshot.validate() {
            warn!(
                "order.calendar: invalid version={} err=\"{}\" rsn=\"the calendar in use is kept\"",
                snapshot.version,
                e.replace('"', "'")
            );
            return false;
        }
        if let Some((version, origin)) = self.current.filter(|(v, _)| snapshot.version < *v) {
            warn!(
                "order.calendar: version.regressed from={version} from.origin={origin} to={} rsn=\"kunlun-quote's calendar is used whatever its version\" hint=\"its calendar was rebuilt\"",
                snapshot.version
            );
        }
        self.calendar
            .replace(merge_with_fallback(Some(snapshot), &self.fallback));
        self.current = Some((snapshot.version, CalendarOrigin::Quote));
        if let Err(e) = self.cache.store(snapshot) {
            warn!(
                "order.calendar: cache.write.failed dir=\"{}\" err=\"{e}\" rsn=\"a restart uses the previous cache or the holiday file until kunlun-quote answers\"",
                self.cache.dir().display()
            );
        }
        info!(
            "order.calendar: applied version={} sha256={} years={:?} holidays={} provisional={} in.use={} origin=quote",
            snapshot.version,
            snapshot.sha256,
            snapshot.years,
            snapshot.holidays.len(),
            snapshot.provisional.len(),
            self.holiday_count()
        );
        true
    }
}

/// Start K19: the subscription client (with `channel`, label `order_quote`) and the task that
/// keeps its desired set equal to `interest` and feeds its events into `sink`. With `calendar`
/// the client declares the `calendar` feature and the calendars it delivers are applied to it.
/// Returns the named tasks (abort them on shutdown).
pub fn spawn(
    section: &QuoteLinkSection,
    channel: RedundantConfig,
    sink: BarSink,
    interest: watch::Receiver<Interest>,
    calendar: Option<CalendarLink>,
) -> Vec<(String, JoinHandle<()>)> {
    let settings = SubscriptionSettings {
        subscriber: section.subscriber.clone(),
        addr: section.addr.clone(),
        resync_ms: section.resync_ms,
        request_timeout_ms: section.request_timeout_ms,
        event_capacity: 1_024,
    };
    let features = if calendar.is_some() {
        vec![FEATURE_CALENDAR.to_string()]
    } else {
        Vec::new()
    };
    let (client, events, client_tasks) = SubscriptionClient::start_with_features(settings, features, channel);
    info!(
        "order.quote: link.start addr=\"{}\" subscriber={} resync.ms={} symbols={} calendar={}",
        section.addr,
        section.subscriber,
        section.resync_ms,
        interest.borrow().len(),
        calendar.is_some()
    );
    let mut tasks: Vec<(String, JoinHandle<()>)> = client_tasks
        .into_iter()
        .enumerate()
        .map(|(i, t)| (format!("quote.link.client.{i}"), t))
        .collect();
    let link = Link {
        client,
        sink,
        calendar,
        last_closed: None,
        pending_close: None,
        refused: BTreeSet::new(),
    };
    tasks.push(("quote.link".to_string(), tokio::spawn(link.run(events, interest))));
    tasks
}

struct Link {
    client: SubscriptionClient,
    sink: BarSink,
    /// The engine's holidays (`[calendar] source = "quote"`).
    calendar: Option<CalendarLink>,
    /// Newest closed day forwarded to the engine.
    last_closed: Option<NaiveDate>,
    /// A closed day taken from an answer, forwarded after that answer's catch-up events.
    pending_close: Option<(NaiveDate, Instant)>,
    /// Symbols the service did not accept (logged once each).
    refused: BTreeSet<QuoteSymbol>,
}

impl Link {
    async fn run(mut self, mut events: mpsc::Receiver<SubscriptionEvent>, mut interest: watch::Receiver<Interest>) {
        self.client.set_desired(desired_of(&interest.borrow_and_update()));
        loop {
            let due = self.pending_close.map(|(_, at)| at);
            let open = tokio::select! {
                r = interest.changed() => {
                    if r.is_ok() {
                        let desired = desired_of(&interest.borrow_and_update());
                        self.refused.retain(|s| desired.contains_key(s));
                        self.client.set_desired(desired);
                    }
                    r.is_ok()
                }
                ev = events.recv() => {
                    match ev {
                        Some(ev) => self.on_event(ev).await,
                        None => false,
                    }
                }
                () = tokio::time::sleep_until(due.unwrap_or_else(Instant::now)), if due.is_some() => self.flush_close().await,
            };
            if !open {
                break;
            }
        }
        info!("order.quote: link.stopped subscriber={}", self.client.subscriber());
    }

    /// One client event; `false` when the engine is gone.
    async fn on_event(&mut self, ev: SubscriptionEvent) -> bool {
        match ev {
            SubscriptionEvent::Ack(a) => {
                for s in &a.unknown {
                    if self.refused.insert(s.clone()) {
                        warn!(
                            "order.quote: symbol.unknown sym={} rsn=\"its resting orders only expire\"",
                            s.symbol
                        );
                    }
                }
                for r in &a.rejected {
                    if self.refused.insert(r.symbol()) {
                        warn!(
                            "order.quote: symbol.rejected sym={} code={} rsn=\"its resting orders only expire\"",
                            r.symbol, r.code
                        );
                    }
                }
                if let Some(day) = closed_day_of(&a.schedules) {
                    if self.last_closed.is_none_or(|d| day > d) {
                        self.pending_close = Some((day, Instant::now() + ANSWER_CLOSE_DELAY));
                    }
                }
                true
            }
            SubscriptionEvent::Events(evs) => {
                for feed in feeds_of(evs) {
                    let ok = match feed {
                        Feed::Bars { symbol, bars } => self.sink.bars(symbol, bars).await.is_ok(),
                        Feed::SessionClosed(day) => self.close(day).await,
                        Feed::Calendar(snapshot) => {
                            match &mut self.calendar {
                                Some(c) => {
                                    c.apply(&snapshot);
                                }
                                None => debug!(
                                    "order.calendar: ignored version={} rsn=\"[calendar] source is not quote\"",
                                    snapshot.version
                                ),
                            }
                            true
                        }
                    };
                    if !ok {
                        return false;
                    }
                }
                self.flush_close().await
            }
            SubscriptionEvent::Link { up, reason } => {
                if !up {
                    warn!(
                        "order.quote: link.down subscriber={} rsn=\"{reason}\"",
                        self.client.subscriber()
                    );
                }
                self.sink.feed_status(up).await.is_ok()
            }
            SubscriptionEvent::Refused(f) => {
                warn!(
                    "order.quote: request.refused subscriber={} code={} text=\"{}\"",
                    self.client.subscriber(),
                    f.code,
                    f.text
                );
                true
            }
        }
    }

    /// Forward a pending closed day; `false` when the engine is gone.
    async fn flush_close(&mut self) -> bool {
        match self.pending_close.take() {
            Some((day, _)) => self.close(day).await,
            None => true,
        }
    }

    /// Forward a closed day once; `false` when the engine is gone.
    async fn close(&mut self, day: NaiveDate) -> bool {
        if self.pending_close.is_some_and(|(d, _)| d <= day) {
            self.pending_close = None;
        }
        if self.last_closed.is_some_and(|d| d >= day) {
            return true;
        }
        self.last_closed = Some(day);
        info!("order.quote: session.closed day={day}");
        self.sink.session_closed(day).await.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
    use kunlun_common::quote::sub::MarketPhase;

    fn bar(end: i64, low: &str, is_final: bool) -> CnaBar {
        CnaBar {
            bar_end_us: end,
            open: "10.00".into(),
            high: "10.10".into(),
            low: low.into(),
            close: "10.05".into(),
            volume: 1_000,
            is_final,
            rev: 1,
        }
    }

    #[test]
    fn desired_set_carries_the_earliest_acceptance() {
        let interest: Interest = [("600519".to_string(), 5), ("000001".to_string(), 7)]
            .into_iter()
            .collect();
        let d = desired_of(&interest);
        assert_eq!(
            d.get(&QuoteSymbol {
                market: 2,
                symbol: "600519".into()
            }),
            Some(&Some(5))
        );
        assert_eq!(d.len(), 2);
        assert!(desired_of(&Interest::new()).is_empty());
    }

    #[test]
    fn events_become_engine_commands_in_order() {
        let update = CnaBarUpdate {
            symbol: "600519".into(),
            period_s: 300,
            trading_day: 20261102,
            bars: vec![
                bar(1_000_000_000, "9.90", true),
                bar(1_300_000_000, "x", true),
                bar(1_600_000_000, "9.95", false),
            ],
            fetched_us: 1,
            source: "file".into(),
            fresh_until_us: 2,
        };
        let feeds = feeds_of(vec![
            MarketEvent::Cna(update),
            MarketEvent::notice(Notice::MarketState {
                market: 2,
                state: MarketPhase::Closed,
                fresh_until_us: 3,
            }),
            MarketEvent::notice(Notice::SessionClosed {
                market: 1,
                trading_day: 20261102,
            }),
            MarketEvent::notice(Notice::SessionClosed {
                market: 2,
                trading_day: 20261102,
            }),
            MarketEvent::Unknown,
        ]);
        assert_eq!(feeds.len(), 2);
        match &feeds[0] {
            Feed::Bars { symbol, bars } => {
                assert_eq!(symbol, "600519");
                assert_eq!(
                    bars.iter()
                        .map(|b| (b.end_us, b.is_final, b.period_us))
                        .collect::<Vec<_>>(),
                    vec![(1_000_000_000, true, 300_000_000), (1_600_000_000, false, 300_000_000)],
                    "the unreadable bar is skipped"
                );
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            feeds[1],
            Feed::SessionClosed(NaiveDate::from_ymd_opt(2026, 11, 2).unwrap())
        );
        assert_eq!(trading_day(20261340), None);
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn snapshot(version: u64, years: Vec<i32>, holidays: Vec<NaiveDate>) -> CalendarSnapshot {
        CalendarSnapshot {
            market: "cna".into(),
            version,
            sha256: kunlun_common::market::trading_calendar::sha256_of(&holidays, &[]),
            years,
            holidays,
            provisional: vec![],
            overrides: vec![],
            as_of_us: 1_793_930_112_000_000,
        }
    }

    #[test]
    fn a_calendar_event_becomes_a_calendar_feed_in_order() {
        let cal = snapshot(1, vec![2026], vec![d(2026, 10, 7)]);
        let feeds = feeds_of(vec![
            MarketEvent::calendar(cal.clone()),
            MarketEvent::notice(Notice::SessionClosed {
                market: 2,
                trading_day: 20261102,
            }),
        ]);
        assert_eq!(feeds, vec![Feed::Calendar(cal), Feed::SessionClosed(d(2026, 11, 2))]);
    }

    #[test]
    fn the_calendar_starts_from_the_cache_or_the_holiday_file_and_follows_quote() {
        use kunlun_common::market::TradingCalendar;
        let tmp = tempfile::tempdir().unwrap();
        let cache = CalendarCache::new(tmp.path().join("calendar"));
        let mut file = HolidayCalendar::new();
        file.add_holiday(Market::CnA, d(2026, 11, 2));
        file.add_holiday(Market::CnA, d(2027, 1, 4));

        // No cache: the holiday file alone.
        let mut link = CalendarLink::load(file.clone(), cache.clone());
        assert_eq!((link.origin(), link.version()), (CalendarOrigin::File, None));
        let engine = link.calendar();
        assert!(!engine.is_trading_day(Market::CnA, d(2026, 11, 2)));

        // kunlun-quote's calendar decides 2026, the holiday file still covers 2027; the clone the
        // engine holds sees it at once, and the calendar is cached.
        let v3 = snapshot(3, vec![2026], vec![d(2026, 10, 7)]);
        assert!(link.apply(&v3));
        assert_eq!((link.origin(), link.version()), (CalendarOrigin::Quote, Some(3)));
        assert!(engine.is_trading_day(Market::CnA, d(2026, 11, 2)));
        assert!(!engine.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert!(!engine.is_trading_day(Market::CnA, d(2027, 1, 4)));
        assert_eq!(cache.read(), Ok(Some(v3.clone())));
        assert!(std::fs::read_to_string(cache.generated_path())
            .unwrap()
            .contains("version: 3"));

        // A calendar that fails its checks is ignored.
        let broken = CalendarSnapshot {
            sha256: v3.sha256.clone(),
            ..snapshot(4, vec![2026], vec![d(2026, 10, 8)])
        };
        assert!(!link.apply(&broken));
        assert_eq!(link.version(), Some(3));
        assert!(engine.is_trading_day(Market::CnA, d(2026, 10, 8)));
        assert_eq!(cache.read(), Ok(Some(v3)));

        // A restart starts from the cache.
        let mut restarted = CalendarLink::load(file.clone(), cache.clone());
        assert_eq!(
            (restarted.origin(), restarted.version()),
            (CalendarOrigin::Cache, Some(3))
        );
        let engine = restarted.calendar();
        assert!(!engine.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert!(engine.is_trading_day(Market::CnA, d(2026, 11, 2)));

        // kunlun-quote's calendar wins over the cache even with a lower version.
        let v1 = snapshot(1, vec![2026], vec![d(2026, 11, 2)]);
        assert!(restarted.apply(&v1));
        assert_eq!(
            (restarted.origin(), restarted.version()),
            (CalendarOrigin::Quote, Some(1))
        );
        assert!(!engine.is_trading_day(Market::CnA, d(2026, 11, 2)));
        assert!(engine.is_trading_day(Market::CnA, d(2026, 10, 7)));
        assert_eq!(cache.read(), Ok(Some(v1)));

        // A cache that cannot be used counts as none.
        std::fs::write(cache.snapshot_path(), b"{ not a calendar").unwrap();
        let unusable = CalendarLink::load(file, cache);
        assert_eq!((unusable.origin(), unusable.version()), (CalendarOrigin::File, None));
        assert!(!unusable.calendar().is_trading_day(Market::CnA, d(2026, 11, 2)));
    }

    #[test]
    fn closed_day_of_an_answer() {
        let sched = |market, day| MarketSchedule {
            market,
            cycle_s: 300,
            bar_period_s: 300,
            state: MarketPhase::Closed,
            fresh_until_us: 0,
            session_closed_day: day,
        };
        assert_eq!(
            closed_day_of(&[sched(1, Some(20261102)), sched(2, Some(20261030))]),
            NaiveDate::from_ymd_opt(2026, 10, 30)
        );
        assert_eq!(closed_day_of(&[sched(2, None)]), None);
        assert_eq!(closed_day_of(&[]), None);
    }
}
