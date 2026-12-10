//! The market data of the symbols the program looks at: which of them take a place in the
//! connection's market-data subscriptions ([`plan_extras`]) and the 5-minute bars of every one of
//! them, read by polling ([`BarFeed`]).
//!
//! The connection holds at most `MARKET_SUB_LIMIT` (20) symbols and the trading App's forms and tables
//! come first, so the program takes only what they leave, less a reserve. A symbol without a place
//! is polled like the others: the pushed values carry the open, high, low and volume that the
//! trading App keeps for its own chart alone, so bars are always read, never pushed.
//!
//! Bars are read once for a new symbol, then again for each 5-minute bar shortly after it closed
//! while the market is open: held symbols first, then those with something going on, then the
//! one whose bars are the oldest. At most one read starts a second and two run at once, and a
//! cycle that cannot read every symbol goes on in the next, so a long list slows down and nothing
//! is dropped.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{Datelike, Timelike, Weekday};
use kunlun_client::{utc_to_market_local, EventWaker, Market, MAX_MARKET_ITEMS};
use kunlun_trading_app::app::ChartView;
use kunlun_trading_app::bridge::{PendingBars, Session};
use kunlun_trading_app::model::chart::{cna_today, ChartLoad, ChartState, LoadRequest};

/// Subscription places kept free for the trading App's own later needs.
pub const RESERVE: usize = 2;
/// Reads that run at once.
pub const MAX_INFLIGHT: usize = 2;
/// The least time between the start of two reads, in microseconds.
pub const START_GAP_US: u64 = 1_000_000;
/// Length of one bar, in microseconds.
pub const CYCLE_US: u64 = 300_000_000;
/// How long after a bar's end its symbol is read again, in microseconds.
pub const POLL_DELAY_US: u64 = 15_000_000;

/// What to subscribe and unsubscribe to bring the program's own subscriptions to the places
/// left.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtraPlan {
    /// Symbols to subscribe
    pub subscribe: Vec<String>,
    /// Symbols to unsubscribe
    pub unsubscribe: Vec<String>,
    /// The symbols the program subscribes to once the two lists are done
    pub keep: BTreeSet<String>,
    /// Symbols that wanted a place and got none: their bars are polled alone
    pub polled_only: Vec<String>,
}

/// The places the program may take: the connection's limit less what the trading App holds and the
/// reserve.
pub fn room(limit: usize, app_sent: usize, reserve: usize) -> usize {
    limit.saturating_sub(app_sent).saturating_sub(reserve)
}

/// The subscriptions of the program. `attention` lists the symbols in the order they matter,
/// `app_sent` is what the trading App's own subscriptions hold and `mine` what this function
/// subscribed earlier. A symbol the trading App holds is not subscribed again, and is not
/// unsubscribed either, since the connection holds it once for both. The symbols already held are
/// kept before new ones are added, so that the set does not change without need; when the room
/// shrinks the ones that matter least go first.
pub fn plan_extras(
    attention: &[String],
    app_sent: &BTreeSet<String>,
    mine: &BTreeSet<String>,
    limit: usize,
    reserve: usize,
) -> ExtraPlan {
    let room = room(limit, app_sent.len(), reserve);
    let mut candidates: Vec<&String> = Vec::new();
    for symbol in attention {
        if !app_sent.contains(symbol) && !candidates.contains(&symbol) {
            candidates.push(symbol);
        }
    }
    let mut keep: BTreeSet<String> = BTreeSet::new();
    for symbol in candidates.iter().filter(|s| mine.contains(**s)).take(room) {
        keep.insert((*symbol).clone());
    }
    for symbol in &candidates {
        if keep.len() >= room {
            break;
        }
        keep.insert((*symbol).clone());
    }
    ExtraPlan {
        subscribe: keep.difference(mine).cloned().collect(),
        unsubscribe: mine
            .difference(&keep)
            .filter(|s| !app_sent.contains(*s))
            .cloned()
            .collect(),
        polled_only: candidates
            .iter()
            .filter(|s| !keep.contains(**s))
            .map(|s| (*s).clone())
            .collect(),
        keep,
    }
}

/// Whether an A-share market session is open at `now_us`: a weekday between 09:30 and 11:30 or
/// between 13:00 and 15:00 Shanghai time. Holidays are not known here.
pub fn in_session(now_us: u64) -> bool {
    let Some(local) = i64::try_from(now_us)
        .ok()
        .and_then(|us| utc_to_market_local(Market::CnA, us))
    else {
        return false;
    };
    if matches!(local.weekday(), Weekday::Sat | Weekday::Sun) {
        return false;
    }
    let minute = local.hour() * 60 + local.minute();
    (570..=690).contains(&minute) || (780..=900).contains(&minute)
}

/// A symbol to keep bars of, with what decides its turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeedWant {
    /// Six-digit code
    pub symbol: String,
    /// The account holds it
    pub held: bool,
    /// Something is going on in it
    pub hot: bool,
}

/// The bars of one symbol and when they were read.
pub struct SymbolBars {
    /// The bars and how their load went
    pub chart: ChartState,
    /// When the last read started (unix microseconds); 0: none yet, or one is wanted at once
    pub last_load_us: u64,
    /// When the last read ended with bars (unix microseconds); 0: none
    pub loaded_us: u64,
}

/// A read that runs.
struct Inflight {
    symbol: String,
    req: LoadRequest,
    pending: PendingBars,
}

/// The bars of every symbol the program looks at.
pub struct BarFeed {
    states: BTreeMap<String, SymbolBars>,
    inflight: Vec<Inflight>,
    waker: EventWaker,
    retry_us: u64,
    last_start_us: u64,
    open: bool,
}

/// The start of the 5-minute cycle that `now_us` is in.
fn cycle_start(now_us: u64) -> u64 {
    now_us / CYCLE_US * CYCLE_US
}

impl BarFeed {
    /// A feed whose failed reads are tried again after at most `retry_us` microseconds.
    pub fn new(waker: EventWaker, retry_us: u64) -> Self {
        BarFeed {
            states: BTreeMap::new(),
            inflight: Vec::new(),
            waker,
            retry_us,
            last_start_us: 0,
            open: false,
        }
    }

    /// Forgets every symbol and cancels the reads.
    pub fn clear(&mut self) {
        self.states.clear();
        self.inflight.clear();
        self.last_start_us = 0;
    }

    /// Whether the symbol's bars are due for a read at `now_us`, and why.
    fn due(&self, symbol: &str, open: bool, now_us: u64) -> bool {
        let Some(st) = self.states.get(symbol) else {
            return false;
        };
        if self.inflight.iter().any(|i| i.symbol == symbol) {
            return false;
        }
        if st.last_load_us == 0 || st.chart.retry_at_us.is_some_and(|t| now_us >= t) {
            return true;
        }
        let due_at = cycle_start(now_us) + POLL_DELAY_US;
        open && now_us >= due_at && st.last_load_us < due_at
    }

    /// The symbol whose read starts now, if any: none while a start is too soon or the reads
    /// that run are as many as may. Held symbols come first, then those with something going on,
    /// then the one read longest ago.
    pub fn plan_start(&mut self, wants: &[FeedWant], open: bool, now_us: u64) -> Option<String> {
        if self.inflight.len() >= MAX_INFLIGHT || now_us < self.last_start_us.saturating_add(START_GAP_US) {
            return None;
        }
        let chosen = wants
            .iter()
            .filter(|w| self.due(&w.symbol, open, now_us))
            .min_by_key(|w| {
                let rank = if w.held {
                    0
                } else if w.hot {
                    1
                } else {
                    2
                };
                let last = self.states.get(&w.symbol).map_or(0, |s| s.last_load_us);
                (rank, last)
            })
            .map(|w| w.symbol.clone())?;
        self.last_start_us = now_us;
        Some(chosen)
    }

    /// Brings the symbols to `wants` and starts the read that is due: new symbols get a chart of
    /// `view`, symbols no longer wanted are dropped with their reads. `open` says whether the
    /// market is open.
    pub fn sync(&mut self, session: Option<&Session>, wants: &[FeedWant], view: &ChartView, open: bool, now_us: u64) {
        self.open = open;
        let keep: BTreeSet<&str> = wants.iter().map(|w| w.symbol.as_str()).collect();
        self.states.retain(|s, _| keep.contains(s.as_str()));
        self.inflight.retain(|i| keep.contains(i.symbol.as_str()));
        for w in wants {
            let retry_us = self.retry_us;
            self.states.entry(w.symbol.clone()).or_insert_with(|| SymbolBars {
                chart: view.chart(1.0, retry_us),
                last_load_us: 0,
                loaded_us: 0,
            });
        }
        let Some(session) = session else {
            return;
        };
        if let Some(symbol) = self.plan_start(wants, open, now_us) {
            self.start(session, &symbol, now_us);
        }
    }

    /// Starts reading the bars of `symbol`.
    fn start(&mut self, session: &Session, symbol: &str, now_us: u64) {
        let Some(st) = self.states.get_mut(symbol) else {
            return;
        };
        st.last_load_us = now_us;
        let today = cna_today(now_us);
        let req = if st.chart.symbol.is_none() || st.chart.day != today {
            st.chart.follow(Some(symbol.to_string()), today, now_us)
        } else {
            st.chart.due(now_us).or_else(|| st.chart.reload(now_us))
        };
        let Some(req) = req else {
            return;
        };
        let started = req
            .bars_request()
            .ok_or_else(|| kunlun_client::ClientError::Config(format!("no trading sessions on day {}", req.day)))
            .and_then(|r| session.load_bars(r, req.max_pages(), self.waker.clone()));
        match started {
            Ok(pending) => self.inflight.push(Inflight {
                symbol: symbol.to_string(),
                req,
                pending,
            }),
            Err(e) => {
                tracing::warn!("chan.feed: load.not_started sym={symbol} err=\"{e}\"");
                st.chart.on_loaded(&req, Err(e), now_us);
            }
        }
    }

    /// Takes the reads that finished.
    pub fn poll(&mut self, now_us: u64) {
        let mut running = Vec::with_capacity(self.inflight.len());
        for read in std::mem::take(&mut self.inflight) {
            match read.pending.poll() {
                None => running.push(read),
                Some(result) => {
                    if let Some(st) = self.states.get_mut(&read.symbol) {
                        if let Err(e) = &result {
                            tracing::warn!("chan.feed: load.failed sym={} err=\"{e}\"", read.symbol);
                        }
                        if st.chart.on_loaded(&read.req, result, now_us) && matches!(st.chart.load, ChartLoad::Ready) {
                            st.loaded_us = now_us;
                        }
                    }
                }
            }
        }
        self.inflight = running;
    }

    /// Wants the bars of `symbol` read again at the next occasion.
    pub fn force(&mut self, symbol: &str) {
        if let Some(st) = self.states.get_mut(symbol) {
            st.last_load_us = 0;
        }
    }

    /// The bars of `symbol`.
    pub fn bars_of(&self, symbol: &str) -> Option<&ChartState> {
        self.states.get(symbol).map(|s| &s.chart)
    }

    /// Number of symbols kept.
    pub fn len(&self) -> usize {
        self.states.len()
    }

    /// Whether no symbol is kept.
    pub fn is_empty(&self) -> bool {
        self.states.is_empty()
    }

    /// Number of reads that run.
    pub fn running(&self) -> usize {
        self.inflight.len()
    }

    /// The age of the oldest bars, in microseconds; `None` while no symbol has bars.
    pub fn staleness(&self, now_us: u64) -> Option<u64> {
        self.states
            .values()
            .filter(|s| s.loaded_us > 0)
            .map(|s| now_us.saturating_sub(s.loaded_us))
            .max()
    }

    /// How long until a read is due that needs no event to start: the next start that waits for
    /// the gap, the next bar, a failed read's retry.
    pub fn next_wake(&self, now_us: u64) -> Option<Duration> {
        let mut waits: Vec<u64> = Vec::new();
        let gap = (self.last_start_us + START_GAP_US).saturating_sub(now_us);
        if self.inflight.len() < MAX_INFLIGHT {
            let waiting = self.states.keys().any(|s| self.due(s, self.open, now_us));
            if waiting {
                waits.push(gap.max(1));
            }
        }
        if self.open {
            let this = cycle_start(now_us) + POLL_DELAY_US;
            let next = if now_us < this { this } else { this + CYCLE_US };
            waits.push(next - now_us);
        }
        for st in self.states.values() {
            if let Some(t) = st.chart.retry_at_us {
                waits.push(t.saturating_sub(now_us).max(1));
            }
        }
        waits.into_iter().min().map(Duration::from_micros)
    }
}

/// The subscriptions as requests of at most [`MAX_MARKET_ITEMS`] symbols each.
pub fn in_requests(symbols: &[String]) -> impl Iterator<Item = &[String]> {
    symbols.chunks(MAX_MARKET_ITEMS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(symbols: &[&str]) -> BTreeSet<String> {
        symbols.iter().map(|s| s.to_string()).collect()
    }

    fn list(symbols: &[&str]) -> Vec<String> {
        symbols.iter().map(|s| s.to_string()).collect()
    }

    fn codes(from: u32, n: u32) -> Vec<String> {
        (from..from + n).map(|i| format!("{i:06}")).collect()
    }

    #[test]
    fn plan_extras_keeps_what_it_has_and_never_crowds_out_the_trading_app() {
        let attention = codes(300_000, 30);
        // The trading App holds 5, the reserve takes 2: 13 places.
        let app = set(&["600519", "000001", "000002", "000003", "000004"]);
        let first = plan_extras(&attention, &app, &BTreeSet::new(), 20, 2);
        assert_eq!(first.subscribe, attention[..13].to_vec());
        assert!(first.unsubscribe.is_empty());
        assert_eq!(first.polled_only, attention[13..].to_vec());
        assert_eq!(first.keep.len(), 13);
        // Nothing changes while nothing changed.
        let again = plan_extras(&attention, &app, &first.keep, 20, 2);
        assert!(again.subscribe.is_empty() && again.unsubscribe.is_empty());
        // A symbol that now matters most does not push out one held while the room is full.
        let mut reordered = attention.clone();
        reordered.rotate_right(1);
        let same = plan_extras(&reordered, &app, &first.keep, 20, 2);
        assert!(same.subscribe.is_empty() && same.unsubscribe.is_empty());
        // The trading App takes 4 places more: the 4 that matter least go.
        let bigger: BTreeSet<String> = app.iter().cloned().chain(codes(100, 4)).collect();
        let shrunk = plan_extras(&attention, &bigger, &first.keep, 20, 2);
        assert!(shrunk.subscribe.is_empty());
        assert_eq!(shrunk.unsubscribe, attention[9..13].to_vec());
        assert_eq!(shrunk.keep.len(), 9);
        assert_eq!(room(20, bigger.len(), 2), 9);
        // A symbol the trading App now holds is left to it: not subscribed, not unsubscribed.
        let adopted = set(&["300000", "600519", "000001", "000002", "000003", "000004"]);
        let plan = plan_extras(&attention, &adopted, &first.keep, 20, 2);
        assert!(!plan.unsubscribe.contains(&"300000".to_string()));
        assert!(!plan.keep.contains("300000"));
        assert!(plan.subscribe.contains(&"300013".to_string()) || plan.keep.len() == 12);
        // A symbol dropped from the attention is unsubscribed.
        let fewer = plan_extras(&attention[1..], &app, &first.keep, 20, 2);
        assert_eq!(fewer.unsubscribe, list(&["300000"]));
        assert_eq!(fewer.subscribe, list(&["300013"]));
        let only = plan_extras(&attention[2..4], &app, &first.keep, 20, 2);
        assert_eq!(only.unsubscribe.len(), 11);
        assert_eq!(only.keep, set(&["300002", "300003"]));
    }

    #[test]
    fn plan_extras_subscribes_nothing_when_the_room_is_gone() {
        let attention = list(&["300750", "000858", "300750"]);
        let full: BTreeSet<String> = codes(1, 18).into_iter().collect();
        let plan = plan_extras(&attention, &full, &BTreeSet::new(), 20, 2);
        assert_eq!(room(20, 18, 2), 0);
        assert!(plan.subscribe.is_empty() && plan.keep.is_empty());
        assert_eq!(plan.polled_only, list(&["300750", "000858"]));
        // Over the limit already: the room does not go below zero.
        let over: BTreeSet<String> = codes(1, 25).into_iter().collect();
        assert_eq!(room(20, over.len(), 2), 0);
        // What the program held is let go when the room is gone.
        let had = set(&["300750"]);
        let plan = plan_extras(&attention, &full, &had, 20, 2);
        assert_eq!(plan.unsubscribe, list(&["300750"]));
    }

    #[test]
    fn the_market_is_open_in_the_sessions_of_a_weekday() {
        // Monday 09:29, 09:30, 11:30, 11:31, 12:59, 13:00, 15:00 and 15:01 Shanghai time.
        let monday = 1_796_000_000_000_000u64 / 86_400_000_000 * 86_400_000_000;
        let local_midnight = |day_us: u64| {
            // Shanghai midnight at or before the instant.
            (day_us + 8 * 3_600_000_000) / 86_400_000_000 * 86_400_000_000 - 8 * 3_600_000_000
        };
        let mut midnight = local_midnight(monday);
        let weekday = |us: u64| {
            utc_to_market_local(Market::CnA, i64::try_from(us).unwrap())
                .unwrap()
                .weekday()
        };
        while weekday(midnight) != Weekday::Mon {
            midnight += 86_400_000_000;
        }
        let at = |h: u64, m: u64| midnight + (h * 60 + m) * 60_000_000;
        let expect = [
            (9, 29, false),
            (9, 30, true),
            (11, 30, true),
            (11, 31, false),
            (12, 59, false),
            (13, 0, true),
            (15, 0, true),
            (15, 1, false),
        ];
        for (h, m, open) in expect {
            assert_eq!(in_session(at(h, m)), open, "{h}:{m:02}");
        }
        // The Saturday of that week is closed all day.
        assert!(!in_session(at(10, 0) + 5 * 86_400_000_000));
    }

    /// A feed without a connection, holding the symbols of `wants`.
    fn feed_of(wants: &[FeedWant]) -> BarFeed {
        let waker: EventWaker = std::sync::Arc::new(|| {});
        let mut feed = BarFeed::new(waker, 60_000_000);
        let view = ChartView::of(&kunlun_trading_app::config::AppConfig::from_lookup(
            |_| None,
            kunlun_trading_app::config::ConnectionConfig::resolve(
                None,
                None,
                std::path::Path::new("."),
                |_| None,
                chrono::Utc::now(),
            )
            .0,
        ));
        feed.sync(None, wants, &view, true, 1);
        feed
    }

    /// A time in the middle of a cycle that starts at `cycle`, after the poll delay.
    const CYCLE: u64 = 1_795_996_800_000_000 / CYCLE_US * CYCLE_US;

    #[test]
    fn the_feed_paces_polls_and_refreshes_the_stalest_first_when_there_are_many() {
        let wants: Vec<FeedWant> = codes(300_000, 120)
            .into_iter()
            .enumerate()
            .map(|(i, symbol)| FeedWant {
                symbol,
                held: i < 3,
                hot: (3..6).contains(&i),
            })
            .collect();
        let mut feed = feed_of(&wants);
        // Every symbol waits for its first read; one start a second, held symbols first, then hot ones.
        let mut order = Vec::new();
        let mut now = CYCLE + CYCLE_US / 2;
        for _ in 0..120 {
            let s = feed.plan_start(&wants, true, now).expect("a read is due");
            feed.states.get_mut(&s).unwrap().last_load_us = now;
            feed.states.get_mut(&s).unwrap().loaded_us = now;
            assert!(
                feed.plan_start(&wants, true, now + START_GAP_US - 1).is_none(),
                "one start a second"
            );
            order.push(s);
            now += START_GAP_US;
        }
        assert_eq!(
            &order[..3],
            &wants[..3].iter().map(|w| w.symbol.clone()).collect::<Vec<_>>()[..]
        );
        assert_eq!(
            &order[3..6],
            &wants[3..6].iter().map(|w| w.symbol.clone()).collect::<Vec<_>>()[..]
        );
        assert_eq!(order.len(), 120);
        assert!(
            feed.plan_start(&wants, true, now).is_none(),
            "everything was read in this cycle"
        );
        // The staleness is the age of the oldest bars.
        assert_eq!(feed.staleness(now), Some(now - (CYCLE + CYCLE_US / 2)));

        // Next cycle: nothing before the poll delay, then the held symbols again, then the hot ones, then
        // the rest from the one read longest ago; 120 reads take 120 seconds, so the cycle ends first.
        let next = CYCLE + CYCLE_US;
        assert!(feed.plan_start(&wants, true, next + POLL_DELAY_US - 1).is_none());
        assert!(
            feed.plan_start(&wants, false, next + POLL_DELAY_US).is_none(),
            "closed market: no poll"
        );
        let mut now = next + POLL_DELAY_US;
        let mut polled = Vec::new();
        while now < next + CYCLE_US {
            let Some(s) = feed.plan_start(&wants, true, now) else {
                break;
            };
            feed.states.get_mut(&s).unwrap().last_load_us = now;
            polled.push(s);
            now += START_GAP_US;
        }
        assert_eq!(polled.len(), 120, "120 reads fit in the 285 seconds left of the cycle");
        assert_eq!(polled[0], wants[0].symbol);
        // The rest follow the order of the first cycle: the stalest first.
        assert_eq!(&polled[6..], &order[6..]);
        // A list too long for one cycle goes on in the next: 300 symbols, 285 seconds.
        let many: Vec<FeedWant> = codes(300_000, 300)
            .into_iter()
            .map(|symbol| FeedWant {
                symbol,
                held: false,
                hot: false,
            })
            .collect();
        let mut feed = feed_of(&many);
        for w in &many {
            let st = feed.states.get_mut(&w.symbol).unwrap();
            st.last_load_us = CYCLE;
            st.loaded_us = CYCLE;
        }
        let start = next + POLL_DELAY_US;
        let mut read = BTreeSet::new();
        let mut now = start;
        while now < next + CYCLE_US {
            let s = feed.plan_start(&many, true, now).unwrap();
            feed.states.get_mut(&s).unwrap().last_load_us = now;
            read.insert(s);
            now += START_GAP_US;
        }
        assert_eq!(read.len(), 285);
        // In the next cycle the 15 left over come first, as the stalest.
        let later = next + CYCLE_US + POLL_DELAY_US;
        let first: Vec<String> = (0..15)
            .map(|k| {
                let s = feed.plan_start(&many, true, later + k * START_GAP_US).unwrap();
                feed.states.get_mut(&s).unwrap().last_load_us = later + k * START_GAP_US;
                s
            })
            .collect();
        assert!(
            first.iter().all(|s| !read.contains(s)),
            "the symbols not read yet come first"
        );
    }

    #[test]
    fn the_feed_drops_symbols_no_longer_wanted_and_wakes_for_the_next_bar() {
        let wants = vec![
            FeedWant {
                symbol: "600519".into(),
                held: true,
                hot: false,
            },
            FeedWant {
                symbol: "300750".into(),
                held: false,
                hot: false,
            },
        ];
        let mut feed = feed_of(&wants);
        assert_eq!(feed.len(), 2);
        // Both wait for a first read: the wake is the gap from the last start.
        assert_eq!(feed.next_wake(CYCLE), Some(Duration::from_micros(1)));
        for w in &wants {
            feed.states.get_mut(&w.symbol).unwrap().last_load_us = CYCLE + POLL_DELAY_US + 1;
        }
        // Read in this cycle and the market open: the next wake is the next bar's poll time.
        let now = CYCLE + 20_000_000;
        assert_eq!(
            feed.next_wake(now),
            Some(Duration::from_micros(CYCLE + CYCLE_US + POLL_DELAY_US - now))
        );
        feed.force("600519");
        assert_eq!(feed.plan_start(&wants, true, now).as_deref(), Some("600519"));
        // Only one symbol remains wanted.
        let view = ChartView::of(&kunlun_trading_app::config::AppConfig::from_lookup(
            |_| None,
            kunlun_trading_app::config::ConnectionConfig::resolve(
                None,
                None,
                std::path::Path::new("."),
                |_| None,
                chrono::Utc::now(),
            )
            .0,
        ));
        feed.sync(None, &wants[1..], &view, true, now);
        assert!(feed.bars_of("600519").is_none() && feed.bars_of("300750").is_some());
        assert_eq!(in_requests(&codes(1, 45)).count(), 45usize.div_ceil(MAX_MARKET_ITEMS));
    }
}
