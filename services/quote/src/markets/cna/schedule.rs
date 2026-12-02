//! A-share fetch schedule as pure functions of the local time, the session table and the
//! `[markets.cna.schedule]` settings.
//!
//! Symbols: `C` = `cycle_s` (300, 600 or 900), `P` = bar period (300), `m` = `min_interval_ms`,
//! `r` = `reserve_pct`, `N` = active symbols.
//!
//! | Concept | Rule |
//! |---|---|
//! | Fetch windows ([`fetch_windows`]) | The continuous and closing-auction sessions, touching ones merged: 09:30–11:30 and 13:00–15:00. Bars of a window end at `start + k x P` up to its end: 09:35 ... 11:30, 13:05 ... 15:00 (48 a day) |
//! | Rounds ([`rounds`]) | In each window, at every `C` boundary after its start and before its end, plus `settle_s` (C = 300: 09:35:30, 09:40:30, ...; C = 600: 09:40:30, 09:50:30, ...). After each window a sweep round at `end + sweep_delay_s` fetches every active symbol once: the break sweep at 11:30:30 and the close sweep at 15:00:30 |
//! | Spacing ([`spacing_ms`]) | `d = max(m, C x (1 - r) / N)`; symbol `i` of a round is fetched at `start + i x d`, moved by up to `jitter_pct` of `d` either way ([`slot_offset_ms`]) |
//! | Overload ([`effective_cycle_s`]) | When `N x m > C x (1 - r)` a round does not fit: with `overflow = "stretch"` the effective cycle is `C' = ceil(N x m / (1 - r) / C) x C` |
//! | Order in a round ([`round_order`]) | By tier (1 first: the smallest `tier` of the symbol's subscribers, 4 for the watchlist, 5 while lingering), then the oldest last successful fetch, then by symbol |
//! | Bars per request ([`regular_datalen`], [`gap_datalen`]) | `ceil(C' / P) + 2` in a regular round; `min(max_datalen, missing + 2)` after a gap; `initial_bars` without history |
//! | History window ([`history_window_start`]) | The newest `history_bars` bars of the schedule that ended by now, on trading days: it starts at the end of the oldest of them |
//! | History covered ([`history_covered`]) | The store holds at least `history_bars` minus one trading day's bars inside the window |
//! | History retry ([`history_retry_s`]) | A failed history fetch is tried again after `backoff_initial_s`, doubling per failure up to `backoff_max_s` |
//! | Global pace ([`TokenBucket`]) | One token per `m`, shared by every request of the market (sweeps and first fetches included): at most one request per `m` |
//! | Market state ([`market_phase`]) | Open inside a window, break between windows, closed before the first and after the last, non-trading on holidays and off weekdays |
//! | Freshness ([`fresh_until`]) | Inside a window: the symbol's next fetch plus one effective cycle. Outside: the first regular round of the next window (on the next trading day when the day is over) plus one effective cycle, so a price stays valid through the lunch break and the night |

use std::cmp::Ordering;

use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use kunlun_common::market::{SessionKind, SessionWindow};
use kunlun_common::quote::sub::MarketPhase;

/// Days searched for the next trading day.
pub const MAX_DAYS_AHEAD: u32 = 60;
/// Days searched back for the start of the history window.
const MAX_HISTORY_DAYS_BACK: u32 = 1_000;

/// A span of the trading day during which bars form: `[start, end]` (local time).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchWindow {
    /// First instant of the span.
    pub start: NaiveTime,
    /// End of the span: the end of its last bar.
    pub end: NaiveTime,
}

/// The fetch windows of a session table: continuous and closing-auction sessions in time order,
/// sessions that touch merged into one.
pub fn fetch_windows(sessions: &[SessionWindow]) -> Vec<FetchWindow> {
    let mut spans: Vec<(NaiveTime, NaiveTime)> = sessions
        .iter()
        .filter(|w| matches!(w.kind, SessionKind::Continuous | SessionKind::ClosingAuction))
        .map(|w| (w.start, w.end))
        .collect();
    spans.sort();
    let mut out: Vec<FetchWindow> = Vec::new();
    for (start, end) in spans {
        match out.last_mut() {
            Some(last) if start <= last.end => {
                last.end = last.end.max(end);
            }
            _ => out.push(FetchWindow { start, end }),
        }
    }
    out
}

fn secs(t: NaiveTime) -> i64 {
    i64::from(t.num_seconds_from_midnight())
}

fn add_secs(t: NaiveTime, s: i64) -> NaiveTime {
    t.overflowing_add_signed(Duration::seconds(s)).0
}

/// End times of every bar of a trading day.
pub fn bar_ends(windows: &[FetchWindow], period_s: u32) -> Vec<NaiveTime> {
    let p = i64::from(period_s.max(1));
    let mut out = Vec::new();
    for w in windows {
        let mut t = secs(w.start) + p;
        while t <= secs(w.end) {
            out.push(add_secs(NaiveTime::MIN, t));
            t += p;
        }
    }
    out
}

/// Whether `t` is the end of a bar of the day: inside `(start, end]` of a window and on the
/// period's grid from the window's start.
pub fn is_bar_end(windows: &[FetchWindow], period_s: u32, t: NaiveTime) -> bool {
    let p = i64::from(period_s.max(1));
    windows.iter().any(|w| {
        let (s, e, x) = (secs(w.start), secs(w.end), secs(t));
        x > s && x <= e && (x - s) % p == 0
    })
}

/// Kind of a fetch round.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RoundKind {
    /// A round at a cycle boundary inside a window.
    Regular,
    /// The sweep after a window that another window follows (A-shares: the lunch break).
    BreakSweep,
    /// The sweep after the last window; its end announces the close of the day.
    CloseSweep,
}

impl RoundKind {
    /// Name in views and logs.
    pub const fn as_str(self) -> &'static str {
        match self {
            RoundKind::Regular => "regular",
            RoundKind::BreakSweep => "break_sweep",
            RoundKind::CloseSweep => "close_sweep",
        }
    }
}

/// A fetch round of the day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Round {
    /// Start (local time).
    pub at: NaiveTime,
    /// Kind.
    pub kind: RoundKind,
}

/// Every round of a trading day in time order.
pub fn rounds(windows: &[FetchWindow], cycle_s: u32, settle_s: u32, sweep_delay_s: u32) -> Vec<Round> {
    let c = i64::from(cycle_s.max(1));
    let mut out = Vec::new();
    for (i, w) in windows.iter().enumerate() {
        let mut b = secs(w.start) + c;
        while b < secs(w.end) {
            out.push(Round {
                at: add_secs(NaiveTime::MIN, b + i64::from(settle_s)),
                kind: RoundKind::Regular,
            });
            b += c;
        }
        let kind = if i + 1 == windows.len() {
            RoundKind::CloseSweep
        } else {
            RoundKind::BreakSweep
        };
        out.push(Round {
            at: add_secs(w.end, i64::from(sweep_delay_s)),
            kind,
        });
    }
    out
}

/// The first round starting at or after `t`.
pub fn next_round(rounds: &[Round], t: NaiveTime) -> Option<Round> {
    rounds.iter().copied().find(|r| r.at >= t)
}

/// Where a local time lies relative to the windows of a trading day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    /// Before the first window.
    BeforeOpen,
    /// Inside window `i` (`start <= t < end`).
    InWindow(usize),
    /// Between window `i` and the next one.
    Break(usize),
    /// After the last window.
    AfterClose,
}

/// Where `t` lies on a trading day.
pub fn moment(windows: &[FetchWindow], t: NaiveTime) -> Moment {
    for (i, w) in windows.iter().enumerate() {
        if t < w.start {
            return if i == 0 {
                Moment::BeforeOpen
            } else {
                Moment::Break(i - 1)
            };
        }
        if t < w.end {
            return Moment::InWindow(i);
        }
    }
    Moment::AfterClose
}

/// Market state at `t` on a day that is (or is not) a trading day.
pub fn market_phase(trading_day: bool, windows: &[FetchWindow], t: NaiveTime) -> MarketPhase {
    if !trading_day {
        return MarketPhase::NonTrading;
    }
    match moment(windows, t) {
        Moment::InWindow(_) => MarketPhase::Open,
        Moment::Break(_) => MarketPhase::Break,
        Moment::BeforeOpen | Moment::AfterClose => MarketPhase::Closed,
    }
}

/// Milliseconds of a round available for regular fetches: `C x (1 - r)`.
pub fn round_budget_ms(cycle_s: u32, reserve_pct: u8) -> u64 {
    u64::from(cycle_s) * 1_000 * u64::from(100 - reserve_pct.min(99)) / 100
}

/// Symbols one round fetches without stretching: `C x (1 - r) / m`.
pub fn capacity(cycle_s: u32, reserve_pct: u8, min_interval_ms: u64) -> usize {
    usize::try_from(round_budget_ms(cycle_s, reserve_pct) / min_interval_ms.max(1)).unwrap_or(usize::MAX)
}

/// Spacing (milliseconds) of `n` fetches in a round: `max(m, C x (1 - r) / n)`.
pub fn spacing_ms(cycle_s: u32, reserve_pct: u8, min_interval_ms: u64, n: usize) -> u64 {
    let budget = round_budget_ms(cycle_s, reserve_pct);
    let n = u64::try_from(n.max(1)).unwrap_or(u64::MAX);
    (budget / n).max(min_interval_ms)
}

/// Effective cycle (seconds) for `n` symbols: `C` when they fit, else
/// `ceil(n x m / (C x (1 - r))) x C`.
pub fn effective_cycle_s(cycle_s: u32, reserve_pct: u8, min_interval_ms: u64, n: usize) -> u32 {
    let budget = round_budget_ms(cycle_s, reserve_pct).max(1);
    let need = u64::try_from(n).unwrap_or(u64::MAX).saturating_mul(min_interval_ms);
    if need <= budget {
        return cycle_s;
    }
    let rounds = need.div_ceil(budget);
    u32::try_from(rounds.saturating_mul(u64::from(cycle_s))).unwrap_or(u32::MAX)
}

/// Offset (milliseconds from the round start) of fetch `i` with spacing `d`, moved by
/// `jitter_permille` thousandths (-1000 ..= 1000) of `jitter_pct` percent of `d`.
pub fn slot_offset_ms(i: usize, d: u64, jitter_pct: u8, jitter_permille: i32) -> u64 {
    let base = u64::try_from(i).unwrap_or(u64::MAX).saturating_mul(d);
    let span = i128::from(d) * i128::from(jitter_pct.min(100)) / 100;
    let shift = span * i128::from(jitter_permille.clamp(-1_000, 1_000)) / 1_000;
    u64::try_from((i128::from(base) + shift).max(0)).unwrap_or(u64::MAX)
}

/// Bounds of [`slot_offset_ms`] for fetch `i`: `i x d` moved by at most `jitter_pct` of `d`.
pub fn slot_bounds_ms(i: usize, d: u64, jitter_pct: u8) -> (u64, u64) {
    (
        slot_offset_ms(i, d, jitter_pct, -1_000),
        slot_offset_ms(i, d, jitter_pct, 1_000),
    )
}

/// Order of the symbols `(symbol, tier, last success)` in a round: by tier (1 first), then the
/// oldest last successful fetch (none first), then by symbol.
pub fn round_order(entries: &mut [(String, u8, Option<i64>)]) {
    entries.sort_by(|a, b| {
        a.1.cmp(&b.1)
            .then_with(|| match (a.2, b.2) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Less,
                (Some(_), None) => Ordering::Greater,
                (Some(x), Some(y)) => x.cmp(&y),
            })
            .then_with(|| a.0.cmp(&b.0))
    });
}

/// Bars to ask for in a regular round: `ceil(C' / P) + 2`.
pub fn regular_datalen(effective_cycle_s: u32, period_s: u32) -> u32 {
    effective_cycle_s.div_ceil(period_s.max(1)) + 2
}

/// Bars to ask for after a gap of `missing` bars: `min(max_datalen, missing + 2)`.
pub fn gap_datalen(missing: u32, max_datalen: u32) -> u32 {
    missing.saturating_add(2).min(max_datalen)
}

/// Bars that end after `from` (exclusive) and at or before `to` (inclusive) on trading days.
pub fn bars_between(
    windows: &[FetchWindow],
    period_s: u32,
    from: NaiveDateTime,
    to: NaiveDateTime,
    is_trading_day: impl Fn(NaiveDate) -> bool,
) -> u32 {
    if to <= from {
        return 0;
    }
    let ends = bar_ends(windows, period_s);
    let mut count = 0u32;
    let mut day = from.date();
    while day <= to.date() {
        if is_trading_day(day) {
            let n = ends
                .iter()
                .map(|t| day.and_time(*t))
                .filter(|e| *e > from && *e <= to)
                .count();
            count = count.saturating_add(u32::try_from(n).unwrap_or(u32::MAX));
        }
        match day.succ_opt() {
            Some(d) => {
                day = d;
            }
            None => {
                break;
            }
        }
    }
    count
}

/// Start of the history window of `n` bars at `now`: the end of the oldest of the newest `n` bars
/// that ended by `now` on trading days. `None` when `n` is 0 or the calendar holds fewer such bars
/// within the days searched.
pub fn history_window_start(
    windows: &[FetchWindow],
    period_s: u32,
    now: NaiveDateTime,
    n: u32,
    is_trading_day: impl Fn(NaiveDate) -> bool,
) -> Option<NaiveDateTime> {
    let ends = bar_ends(windows, period_s);
    let mut left = n;
    let mut day = now.date();
    for _ in 0..MAX_HISTORY_DAYS_BACK {
        if is_trading_day(day) {
            for e in ends.iter().rev() {
                let end = day.and_time(*e);
                if end <= now && left > 0 {
                    left -= 1;
                    if left == 0 {
                        return Some(end);
                    }
                }
            }
        }
        day = day.pred_opt()?;
    }
    None
}

/// Whether `stored` bars inside the history window of `n` bars cover it: at most one trading
/// day's bars (`day_bars`) may be missing (bars of a short outage, which the next fetch asks
/// for anyway, or one unlisted holiday).
pub fn history_covered(stored: usize, n: u32, day_bars: usize) -> bool {
    stored.saturating_add(day_bars) >= usize::try_from(n).unwrap_or(usize::MAX)
}

/// Seconds before history fetch attempt `failures + 1`: `initial_s` doubled per failure after the
/// first, at most `max_s`.
pub fn history_retry_s(failures: u32, initial_s: u32, max_s: u32) -> u32 {
    let shift = failures.saturating_sub(1).min(31);
    initial_s.saturating_mul(1u32 << shift).min(max_s).max(1)
}

/// Start of the next window strictly after `now` (on this day or a later trading day).
pub fn next_window_start(
    now: NaiveDateTime,
    windows: &[FetchWindow],
    is_trading_day: impl Fn(NaiveDate) -> bool,
) -> Option<NaiveDateTime> {
    let mut day = now.date();
    for _ in 0..=MAX_DAYS_AHEAD {
        if is_trading_day(day) {
            if let Some(w) = windows.iter().find(|w| day.and_time(w.start) > now) {
                return Some(day.and_time(w.start));
            }
        }
        day = day.succ_opt()?;
    }
    None
}

/// Freshness deadline (local) of a price at `now`: inside a window of a trading day, the
/// symbol's next scheduled fetch (`now` when unknown) plus one effective cycle; otherwise the
/// first regular round of the next window plus one effective cycle.
pub fn fresh_until(
    now: NaiveDateTime,
    next_fetch: Option<NaiveDateTime>,
    windows: &[FetchWindow],
    cycle_s: u32,
    effective_cycle_s: u32,
    settle_s: u32,
    is_trading_day: impl Fn(NaiveDate) -> bool,
) -> Option<NaiveDateTime> {
    let cycle = Duration::seconds(i64::from(effective_cycle_s));
    if is_trading_day(now.date()) && matches!(moment(windows, now.time()), Moment::InWindow(_)) {
        return Some(next_fetch.unwrap_or(now).max(now) + cycle);
    }
    let start = next_window_start(now, windows, is_trading_day)?;
    Some(start + Duration::seconds(i64::from(cycle_s) + i64::from(settle_s)) + cycle)
}

/// Global request pace: one token per `interval`, no burst.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TokenBucket {
    interval_us: i64,
    next_us: i64,
}

impl TokenBucket {
    /// A bucket granting one request per `min_interval_ms`.
    pub fn new(min_interval_ms: u64) -> Self {
        Self {
            interval_us: i64::try_from(min_interval_ms.saturating_mul(1_000)).unwrap_or(i64::MAX),
            next_us: i64::MIN,
        }
    }

    /// Take the token at `now_us`; when it is not free yet, the time (UTC unix microseconds) it frees.
    pub fn take(&mut self, now_us: i64) -> Result<(), i64> {
        if now_us < self.next_us {
            return Err(self.next_us);
        }
        self.next_us = now_us.saturating_add(self.interval_us);
        Ok(())
    }

    /// When the next token frees.
    pub fn next_free_us(&self) -> i64 {
        self.next_us
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;
    use kunlun_common::market::MarketParams;

    fn t(h: u32, m: u32, s: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, s).unwrap()
    }

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn windows() -> Vec<FetchWindow> {
        fetch_windows(&MarketParams::cna_default().sessions)
    }

    /// Weekdays except 2026-10-01..07 (the National Day holidays in this test).
    fn trading(day: NaiveDate) -> bool {
        day.weekday().number_from_monday() <= 5 && !(d(2026, 10, 1)..=d(2026, 10, 7)).contains(&day)
    }

    #[test]
    fn windows_drop_the_opening_auction_and_merge_the_closing_one() {
        assert_eq!(
            windows(),
            vec![
                FetchWindow {
                    start: t(9, 30, 0),
                    end: t(11, 30, 0)
                },
                FetchWindow {
                    start: t(13, 0, 0),
                    end: t(15, 0, 0)
                }
            ]
        );
        let ends = bar_ends(&windows(), 300);
        assert_eq!(ends.len(), 48);
        assert_eq!(
            (ends[0], ends[23], ends[24], ends[47]),
            (t(9, 35, 0), t(11, 30, 0), t(13, 5, 0), t(15, 0, 0))
        );
        let w = windows();
        for ok in [t(9, 35, 0), t(11, 30, 0), t(13, 5, 0), t(15, 0, 0)] {
            assert!(is_bar_end(&w, 300, ok), "{ok}");
        }
        for bad in [
            t(9, 30, 0),
            t(9, 33, 0),
            t(12, 0, 0),
            t(13, 0, 0),
            t(15, 5, 0),
            t(9, 35, 1),
        ] {
            assert!(!is_bar_end(&w, 300, bad), "{bad}");
        }
    }

    #[test]
    fn rounds_follow_the_cycle_with_lunch_and_close_sweeps() {
        let w = windows();
        let r5 = rounds(&w, 300, 30, 30);
        assert_eq!(
            r5[0],
            Round {
                at: t(9, 35, 30),
                kind: RoundKind::Regular
            }
        );
        assert_eq!(r5[1].at, t(9, 40, 30));
        let lunch = r5.iter().position(|r| r.kind == RoundKind::BreakSweep).unwrap();
        assert_eq!((r5[lunch - 1].at, r5[lunch].at), (t(11, 25, 30), t(11, 30, 30)));
        assert_eq!(
            r5[lunch + 1],
            Round {
                at: t(13, 5, 30),
                kind: RoundKind::Regular
            }
        );
        assert_eq!(
            *r5.last().unwrap(),
            Round {
                at: t(15, 0, 30),
                kind: RoundKind::CloseSweep
            }
        );
        assert_eq!(r5.iter().filter(|r| r.kind == RoundKind::Regular).count(), 46);
        let r10 = rounds(&w, 600, 30, 30);
        assert_eq!((r10[0].at, r10[1].at), (t(9, 40, 30), t(9, 50, 30)));
        assert_eq!(r10.iter().filter(|r| r.kind == RoundKind::Regular).count(), 22);
        let r15 = rounds(&w, 900, 30, 30);
        assert_eq!(r15[0].at, t(9, 45, 30));
        // The next round from any time of the day.
        assert_eq!(next_round(&r5, t(9, 20, 0)).unwrap().at, t(9, 35, 30));
        assert_eq!(next_round(&r5, t(12, 0, 0)).unwrap().at, t(13, 5, 30));
        assert_eq!(next_round(&r5, t(15, 0, 30)).unwrap().kind, RoundKind::CloseSweep);
        assert_eq!(next_round(&r5, t(15, 0, 31)), None);
    }

    #[test]
    fn moments_and_phases() {
        let w = windows();
        assert_eq!(moment(&w, t(9, 29, 59)), Moment::BeforeOpen);
        assert_eq!(moment(&w, t(9, 30, 0)), Moment::InWindow(0));
        assert_eq!(moment(&w, t(11, 30, 0)), Moment::Break(0));
        assert_eq!(moment(&w, t(13, 0, 0)), Moment::InWindow(1));
        assert_eq!(moment(&w, t(15, 0, 0)), Moment::AfterClose);
        assert_eq!(market_phase(true, &w, t(10, 0, 0)), MarketPhase::Open);
        assert_eq!(market_phase(true, &w, t(12, 0, 0)), MarketPhase::Break);
        assert_eq!(market_phase(true, &w, t(8, 0, 0)), MarketPhase::Closed);
        assert_eq!(market_phase(true, &w, t(16, 0, 0)), MarketPhase::Closed);
        assert_eq!(market_phase(false, &w, t(10, 0, 0)), MarketPhase::NonTrading);
    }

    /// The capacity table: m = 1 s, r = 10%.
    #[test]
    fn spreading_and_capacity() {
        assert_eq!(round_budget_ms(300, 10), 270_000);
        assert_eq!(
            (
                capacity(300, 10, 1_000),
                capacity(600, 10, 1_000),
                capacity(900, 10, 1_000)
            ),
            (270, 540, 810)
        );
        assert_eq!(spacing_ms(300, 10, 1_000, 50), 5_400);
        assert_eq!(spacing_ms(600, 10, 1_000, 50), 10_800);
        assert_eq!(spacing_ms(900, 10, 1_000, 50), 16_200);
        assert_eq!(
            spacing_ms(300, 10, 1_000, 1_000),
            1_000,
            "never below the minimum interval"
        );
        assert_eq!(spacing_ms(300, 10, 1_000, 0), 270_000);
        // The last of 50 symbols is fetched about 30 + 49 x 5.4 = 294.6 s after the bar ends.
        assert_eq!(30_000 + 49 * spacing_ms(300, 10, 1_000, 50), 294_600);
        // Overload stretches the cycle by whole cycles.
        assert_eq!(effective_cycle_s(300, 10, 1_000, 270), 300);
        assert_eq!(effective_cycle_s(300, 10, 1_000, 271), 600);
        assert_eq!(effective_cycle_s(300, 10, 1_000, 541), 900);
        assert_eq!(effective_cycle_s(600, 10, 1_000, 600), 1_200);
        assert_eq!(effective_cycle_s(300, 10, 1_000, 0), 300);
    }

    #[test]
    fn jitter_stays_within_its_bounds_and_the_order() {
        let d = spacing_ms(300, 10, 1_000, 50);
        assert_eq!(slot_bounds_ms(0, d, 20), (0, 1_080));
        assert_eq!(slot_bounds_ms(10, d, 20), (54_000 - 1_080, 54_000 + 1_080));
        assert_eq!(slot_offset_ms(10, d, 20, 0), 54_000);
        assert_eq!(slot_offset_ms(10, d, 20, 500), 54_540);
        assert_eq!(slot_offset_ms(10, d, 20, 5_000), 55_080, "clamped to the bound");
        assert_eq!(slot_offset_ms(10, d, 0, 1_000), 54_000, "no jitter");
        // Neighbours never swap with jitter_pct <= 50, and the last fetch stays inside the round.
        for i in 1..50 {
            assert!(slot_bounds_ms(i - 1, d, 50).1 <= slot_bounds_ms(i, d, 50).0, "{i}");
        }
        assert!(slot_bounds_ms(49, d, 20).1 <= round_budget_ms(300, 10));
    }

    #[test]
    fn round_order_puts_the_most_behind_first() {
        let mut e = vec![
            ("600519".to_string(), 3, Some(30)),
            ("000001".to_string(), 3, Some(30)),
            ("300750".to_string(), 3, None),
            ("601318".to_string(), 3, Some(10)),
        ];
        round_order(&mut e);
        let order: Vec<&str> = e.iter().map(|(s, _, _)| s.as_str()).collect();
        assert_eq!(order, ["300750", "601318", "000001", "600519"]);
    }

    #[test]
    fn round_order_goes_by_tier_then_the_most_behind() {
        let e = |s: &str, tier: u8, last: Option<i64>| (s.to_string(), tier, last);
        let mut v = vec![
            e("600000", 5, None),
            e("600519", 3, Some(10)),
            e("000001", 2, Some(30)),
            e("300750", 1, Some(40)),
            e("601318", 1, Some(20)),
            e("000002", 4, Some(1)),
            e("002594", 2, None),
            e("600036", 1, Some(20)),
        ];
        round_order(&mut v);
        let order: Vec<(&str, u8)> = v.iter().map(|(s, t, _)| (s.as_str(), *t)).collect();
        assert_eq!(
            order,
            [
                ("600036", 1),
                ("601318", 1),
                ("300750", 1),
                ("002594", 2),
                ("000001", 2),
                ("600519", 3),
                ("000002", 4),
                ("600000", 5)
            ]
        );
        let names: Vec<&str> = [RoundKind::Regular, RoundKind::BreakSweep, RoundKind::CloseSweep]
            .iter()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(names, ["regular", "break_sweep", "close_sweep"]);
    }

    #[test]
    fn datalen_rules() {
        assert_eq!(
            (
                regular_datalen(300, 300),
                regular_datalen(600, 300),
                regular_datalen(900, 300)
            ),
            (3, 4, 5)
        );
        assert_eq!(gap_datalen(10, 240), 12);
        assert_eq!(gap_datalen(500, 240), 240);
        // Missing bars across the lunch break and a weekend.
        let w = windows();
        let fri = d(2026, 10, 30);
        let mon = d(2026, 11, 2);
        assert_eq!(
            bars_between(&w, 300, fri.and_time(t(11, 20, 0)), fri.and_time(t(13, 10, 0)), trading),
            4,
            "11:25, 11:30, 13:05, 13:10"
        );
        assert_eq!(
            bars_between(&w, 300, fri.and_time(t(14, 50, 0)), mon.and_time(t(9, 40, 0)), trading),
            4,
            "14:55, 15:00, 09:35, 09:40"
        );
        assert_eq!(
            bars_between(&w, 300, fri.and_time(t(15, 0, 0)), fri.and_time(t(15, 0, 0)), trading),
            0
        );
        // The National Day week holds no bars.
        assert_eq!(
            bars_between(
                &w,
                300,
                d(2026, 9, 30).and_time(t(15, 0, 0)),
                d(2026, 10, 8).and_time(t(9, 35, 0)),
                trading
            ),
            1
        );
    }

    #[test]
    fn the_history_window_counts_bars_back_over_trading_days() {
        let w = windows();
        let mon = d(2026, 11, 2);
        let fri = d(2026, 10, 30);
        // 10:02 on Monday: 09:35 ... 10:00 are six bars; 48 bars are these and Friday's last 42.
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(10, 2, 0)), 1, trading),
            Some(mon.and_time(t(10, 0, 0)))
        );
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(10, 2, 0)), 6, trading),
            Some(mon.and_time(t(9, 35, 0)))
        );
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(10, 2, 0)), 7, trading),
            Some(fri.and_time(t(15, 0, 0)))
        );
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(10, 2, 0)), 48, trading),
            Some(fri.and_time(t(10, 5, 0)))
        );
        // Before the open the window ends with the previous trading day; it skips weekends and holidays.
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(8, 0, 0)), 48, trading),
            Some(fri.and_time(t(9, 35, 0)))
        );
        assert_eq!(
            history_window_start(&w, 300, d(2026, 10, 8).and_time(t(9, 0, 0)), 49, trading),
            Some(d(2026, 9, 29).and_time(t(15, 0, 0)))
        );
        // 480 bars are ten trading days; the default 5025 about 105.
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(16, 0, 0)), 480, trading),
            Some(d(2026, 10, 20).and_time(t(9, 35, 0)))
        );
        let start = history_window_start(&w, 300, mon.and_time(t(16, 0, 0)), 5_025, trading).unwrap();
        assert_eq!(
            bars_between(
                &w,
                300,
                start - Duration::seconds(1),
                mon.and_time(t(16, 0, 0)),
                trading
            ),
            5_025
        );
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(16, 0, 0)), 0, trading),
            None
        );
        assert_eq!(
            history_window_start(&w, 300, mon.and_time(t(16, 0, 0)), 48, |_| false),
            None
        );
        // Covered with at most one day's bars missing.
        assert!(history_covered(480, 480, 48));
        assert!(history_covered(432, 480, 48));
        assert!(!history_covered(431, 480, 48));
        assert!(!history_covered(0, 480, 48));
        assert!(history_covered(0, 0, 48));
        // Retries back off from the breaker's first pause to its longest.
        let r: Vec<u32> = (1..=7).map(|f| history_retry_s(f, 30, 600)).collect();
        assert_eq!(r, [30, 60, 120, 240, 480, 600, 600]);
        assert_eq!(history_retry_s(0, 30, 600), 30);
        assert_eq!(history_retry_s(99, 30, 600), 600);
    }

    #[test]
    fn freshness_through_the_break_and_the_night() {
        let w = windows();
        let mon = d(2026, 11, 2);
        let at = |day: NaiveDate, h, m, s| day.and_time(t(h, m, s));
        // Inside a window: the next fetch plus one cycle.
        assert_eq!(
            fresh_until(at(mon, 10, 1, 0), Some(at(mon, 10, 5, 40)), &w, 300, 300, 30, trading),
            Some(at(mon, 10, 10, 40))
        );
        assert_eq!(
            fresh_until(at(mon, 10, 1, 0), None, &w, 300, 300, 30, trading),
            Some(at(mon, 10, 6, 0))
        );
        // A stretched cycle stretches the deadline.
        assert_eq!(
            fresh_until(at(mon, 10, 1, 0), Some(at(mon, 10, 5, 40)), &w, 300, 600, 30, trading),
            Some(at(mon, 10, 15, 40))
        );
        // Lunch break: the first afternoon round (13:05:30) plus one cycle.
        assert_eq!(
            fresh_until(at(mon, 11, 31, 0), None, &w, 300, 300, 30, trading),
            Some(at(mon, 13, 10, 30))
        );
        // After the close on Friday: Monday's first round plus one cycle.
        let fri = d(2026, 10, 30);
        assert_eq!(
            fresh_until(at(fri, 15, 20, 0), None, &w, 300, 300, 30, trading),
            Some(at(mon, 9, 40, 30))
        );
        // Before the open and on a holiday.
        assert_eq!(
            fresh_until(at(mon, 8, 0, 0), None, &w, 600, 600, 30, trading),
            Some(at(mon, 9, 50, 30))
        );
        assert_eq!(
            fresh_until(at(d(2026, 10, 1), 10, 0, 0), None, &w, 300, 300, 30, trading),
            Some(at(d(2026, 10, 8), 9, 40, 30))
        );
        assert_eq!(
            next_window_start(at(mon, 12, 0, 0), &w, trading),
            Some(at(mon, 13, 0, 0))
        );
        assert_eq!(next_window_start(at(mon, 12, 0, 0), &w, |_| false), None);
    }

    #[test]
    fn token_bucket_paces_requests() {
        let mut b = TokenBucket::new(1_000);
        assert_eq!(b.take(0), Ok(()));
        assert_eq!(b.take(999_999), Err(1_000_000));
        assert_eq!(b.take(1_000_000), Ok(()));
        assert_eq!(b.next_free_us(), 2_000_000);
        assert_eq!(b.take(5_000_000), Ok(()), "no burst after idling: one token at a time");
        assert_eq!(b.take(5_000_001), Err(6_000_000));
    }
}
