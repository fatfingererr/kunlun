//! Mark prices of every symbol.
//!
//! [`MarkBoard`] keeps, per [`SymbolKey`], the prices a mark can come from and picks the first
//! one available, in priority order:
//!
//! | Priority | Source | [`MarkKind`] | Set by |
//! |---|---|---|---|
//! | 1 | Manual override | `Manual` | the manual-mark file (`[marks] manual_file`), reloaded when it changes |
//! | 2 | Fresh quote | `Quote` | [`MarkBoard::set_quote`]; skipped once past its freshness deadline (or, for a quote without one, not received for `[quote] stale_ms`) or reported `stale` by the source, but still shown |
//! | 3 | Last trade of the symbol, any account | `LastTrade` | the applied fill with the latest transaction time; refused when it is further than `max_deviation_pct` from the frozen previous close |
//! | 4 | Previous close | `PrevClose` | the close frozen at the market's rollover; without one, the previous close a quote reported |
//! | 5 | Opening-lot price | `Seed` | imported opening lots, until the first close |
//! | — | none | `None` | — |
//!
//! A quote is fresh while its source does not report it `stale` and, when it carries a freshness
//! deadline (`fresh_until_us`, given by the quote service from its fetch schedule, so it spans
//! the lunch break and the night), until that deadline; a quote without a deadline is fresh for
//! `[quote] stale_ms` after it was received.
//!
//! The previous close `M_prev` follows the same order from priority 4: the frozen close, else the
//! quote's previous close, else the opening-lot price.
//!
//! At a market's rollover the close of each of its symbols is frozen ([`MarkBoard::closes`]): the
//! manual override, else the official close a quote reported for that trading day, else the
//! current mark. [`MarkBoard::roll`] makes the closes the previous closes and clears the day's
//! trade and quote prices, so the mark stays at the close until the next trade or quote. A close
//! corrected after the rollover replaces the frozen previous close
//! ([`MarkBoard::correct_prev_close`]).
//!
//! For PnL, [`MarkView`] implements [`MarkSource`]: `M` is the mark and `M_prev` the previous
//! close; a missing previous close falls back to `M` (a position opened today has no carry-in),
//! and a symbol without any price uses zero for both, which only happens for symbols nobody
//! holds.
//!
//! The board also keeps the high and low of every bar of a symbol's trading day, the latest
//! version of each bar by its end time ([`MarkBoard::on_bar`]). They never set a mark; they give
//! the symbol's price range of the day so far ([`MarkBoard::day_range`]), from which the drawdown
//! takes its adverse points ([`crate::engine::drawdown`]). At a market's rollover the ranges of
//! the ending day are frozen into the rollover record ([`MarkBoard::day_ranges`]) and its bars
//! are forgotten ([`MarkBoard::drop_bars`]). Bars are kept in the snapshot, not in the WAL.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::market::{Market, Price};
use kunlun_common::position::{Amount, MarkKind, MarkPrice, SymbolKey};
use kunlun_common::quote::QuoteStatus;

use super::calc::{MarkSource, SymMarks};
use super::drawdown::{DayRange, Extremes};

/// A price and the time it was observed (microseconds since the Unix epoch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MarkEntry {
    /// Price.
    pub price: Price,
    /// Observation time.
    pub ts_us: i64,
}

impl MarkEntry {
    /// Entry of `price` observed at `ts_us`.
    pub const fn new(price: Price, ts_us: i64) -> Self {
        Self { price, ts_us }
    }
}

/// The quote price of a symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuoteEntry {
    /// Mark price of the quote ([`kunlun_common::quote::mark_price_of`]).
    pub price: Price,
    /// Time of the quote at its source.
    pub ts_us: i64,
    /// Engine time the quote was last received; freshness of a quote without a deadline is
    /// measured from it.
    pub received_us: i64,
    /// Status the source reported.
    pub status: QuoteStatus,
    /// Time (microseconds since the Unix epoch) until which the source vouches for the price;
    /// `None` when the source gives no deadline.
    pub fresh_until_us: Option<i64>,
}

impl QuoteEntry {
    /// Whether the quote is fresh at `now_us`: never while reported stale; until its deadline
    /// when it has one; else while received at most `stale_us` microseconds ago.
    pub fn is_fresh(&self, now_us: i64, stale_us: i64) -> bool {
        if self.status == QuoteStatus::Stale {
            return false;
        }
        match self.fresh_until_us {
            Some(until) => now_us <= until,
            None => now_us.saturating_sub(self.received_us) <= stale_us,
        }
    }
}

/// Official close of one trading day reported by a quote.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayClose {
    /// Trading day (`YYYYMMDD`).
    pub day: u32,
    /// Close.
    pub price: Price,
    /// Time of the quote at its source.
    pub ts_us: i64,
}

/// One bar of a symbol's trading day: its high and low, and when it ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayBar {
    /// Symbol.
    pub sym: SymbolKey,
    /// Trading day of the bar (`YYYYMMDD`).
    pub trading_day: u32,
    /// End of the bar (microseconds since the Unix epoch); a later version of the bar has the
    /// same end.
    pub end_us: i64,
    /// Highest price of the bar.
    pub high: Price,
    /// Lowest price of the bar.
    pub low: Price,
}

/// Everything a [`MarkBoard`] holds; the content of a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkState {
    /// Manual overrides.
    pub manual: BTreeMap<SymbolKey, MarkEntry>,
    /// Quote prices.
    pub quote: BTreeMap<SymbolKey, QuoteEntry>,
    /// Last trade prices of the current trading day.
    pub last_trade: BTreeMap<SymbolKey, MarkEntry>,
    /// Previous closes frozen at rollovers.
    pub prev_close: BTreeMap<SymbolKey, MarkEntry>,
    /// Opening-lot prices.
    pub seed: BTreeMap<SymbolKey, MarkEntry>,
    /// Previous closes reported by quotes.
    pub quote_prev_close: BTreeMap<SymbolKey, MarkEntry>,
    /// Official closes reported by quotes.
    pub quote_close: BTreeMap<SymbolKey, DayClose>,
    /// High and low of every bar per (symbol, trading day), by the bar's end time (microseconds
    /// since the Unix epoch); the latest version of each bar.
    pub bars: BTreeMap<(SymbolKey, u32), BTreeMap<i64, DayRange>>,
}

/// Mark sources of every symbol.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MarkBoard {
    state: MarkState,
    max_deviation_pct: u32,
    quote_stale_us: i64,
}

/// Default age after which a quote price no longer becomes the mark.
pub const DEFAULT_QUOTE_STALE_MS: u64 = 30_000;

impl MarkBoard {
    /// Empty board refusing trade prices further than `max_deviation_pct` percent from the
    /// previous close (0 accepts every trade price).
    pub fn new(max_deviation_pct: u32) -> Self {
        Self {
            state: MarkState::default(),
            max_deviation_pct,
            quote_stale_us: i64::try_from(DEFAULT_QUOTE_STALE_MS * 1_000).unwrap_or(i64::MAX),
        }
    }

    /// Board holding `state`.
    pub fn restore(max_deviation_pct: u32, state: MarkState) -> Self {
        Self {
            state,
            ..Self::new(max_deviation_pct)
        }
    }

    /// Complete state.
    pub fn state(&self) -> &MarkState {
        &self.state
    }

    /// Age (milliseconds since it was received) after which a quote price without a freshness
    /// deadline is skipped.
    pub fn set_quote_stale_ms(&mut self, ms: u64) {
        self.quote_stale_us = i64::try_from(ms.saturating_mul(1_000)).unwrap_or(i64::MAX);
    }

    /// Age (milliseconds) after which a quote price is skipped.
    pub fn quote_stale_ms(&self) -> u64 {
        u64::try_from(self.quote_stale_us / 1_000).unwrap_or(0)
    }

    fn quote_is_fresh(&self, e: &QuoteEntry, now_us: i64) -> bool {
        e.is_fresh(now_us, self.quote_stale_us)
    }

    /// Mark of `sym` at `now_us`: the first available source in priority order.
    pub fn mark(&self, sym: &SymbolKey, now_us: i64) -> Option<MarkPrice> {
        let s = &self.state;
        let pick = |e: &MarkEntry, kind| MarkPrice {
            price: e.price,
            kind,
            ts_us: e.ts_us,
            stale: false,
        };
        if let Some(e) = s.manual.get(sym) {
            return Some(pick(e, MarkKind::Manual));
        }
        if let Some(e) = s.quote.get(sym).filter(|e| self.quote_is_fresh(e, now_us)) {
            return Some(MarkPrice {
                price: e.price,
                kind: MarkKind::Quote,
                ts_us: e.ts_us,
                stale: false,
            });
        }
        if let Some(e) = s.last_trade.get(sym) {
            return Some(pick(e, MarkKind::LastTrade));
        }
        if let Some(e) = s.prev_close.get(sym).or_else(|| s.quote_prev_close.get(sym)) {
            return Some(pick(e, MarkKind::PrevClose));
        }
        s.seed.get(sym).map(|e| pick(e, MarkKind::Seed))
    }

    /// Previous close `M_prev` of `sym`: the frozen close, else the previous close a quote
    /// reported, else the opening-lot price.
    pub fn prev_close(&self, sym: &SymbolKey) -> Option<Price> {
        let s = &self.state;
        s.prev_close
            .get(sym)
            .or_else(|| s.quote_prev_close.get(sym))
            .or_else(|| s.seed.get(sym))
            .map(|e| e.price)
    }

    /// Quote price of `sym` with whether it is stale at `now_us` (past its freshness deadline, or
    /// without one not received for the freshness limit, or reported stale by the source).
    pub fn quote(&self, sym: &SymbolKey, now_us: i64) -> Option<MarkPrice> {
        self.state.quote.get(sym).map(|e| MarkPrice {
            price: e.price,
            kind: MarkKind::Quote,
            ts_us: e.ts_us,
            stale: !self.quote_is_fresh(e, now_us),
        })
    }

    /// Quote entry of `sym`.
    pub fn quote_entry(&self, sym: &SymbolKey) -> Option<&QuoteEntry> {
        self.state.quote.get(sym)
    }

    /// Whether `sym` has a fresh quote at `now_us`.
    pub fn has_fresh_quote(&self, sym: &SymbolKey, now_us: i64) -> bool {
        self.state
            .quote
            .get(sym)
            .is_some_and(|e| self.quote_is_fresh(e, now_us))
    }

    /// Symbols whose quote is fresh at `now_us`.
    pub fn fresh_quotes(&self, now_us: i64) -> BTreeSet<SymbolKey> {
        self.state
            .quote
            .iter()
            .filter(|(_, e)| self.quote_is_fresh(e, now_us))
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Record a trade of `sym` at `px` transacted at `ts_us`; it becomes the last trade unless
    /// the last trade recorded is a later one. Returns `false` when the price is refused as a mark
    /// because it is further than `max_deviation_pct` from the frozen previous close.
    pub fn on_trade(&mut self, sym: &SymbolKey, px: Price, ts_us: i64) -> bool {
        if !self.within_deviation(sym, &px) {
            return false;
        }
        if self.state.last_trade.get(sym).is_none_or(|e| ts_us >= e.ts_us) {
            self.state.last_trade.insert(sym.clone(), MarkEntry::new(px, ts_us));
        }
        true
    }

    /// Frozen previous close of `sym`, when one was frozen at a rollover.
    pub fn frozen_prev_close(&self, sym: &SymbolKey) -> Option<Price> {
        self.state.prev_close.get(sym).map(|e| e.price)
    }

    /// Replace the frozen previous close of `sym` with a corrected close.
    pub fn correct_prev_close(&mut self, sym: &SymbolKey, px: Price, ts_us: i64) {
        self.state.prev_close.insert(sym.clone(), MarkEntry::new(px, ts_us));
    }

    fn within_deviation(&self, sym: &SymbolKey, px: &Price) -> bool {
        if self.max_deviation_pct == 0 {
            return true;
        }
        let Some(prev) = self.state.prev_close.get(sym).map(|e| e.price) else {
            return true;
        };
        let prev = Amount::per_unit(&prev);
        let diff = (Amount::per_unit(px) - prev).abs();
        diff.saturating_mul_qty(100) <= prev.saturating_mul_qty(i64::from(self.max_deviation_pct))
    }

    /// Record the quote price of `sym`.
    pub fn set_quote(&mut self, sym: &SymbolKey, entry: QuoteEntry) {
        self.state.quote.insert(sym.clone(), entry);
    }

    /// Forget the quote price of `sym` (its latest quote has no price for a mark); returns
    /// whether there was one.
    pub fn clear_quote(&mut self, sym: &SymbolKey) -> bool {
        self.state.quote.remove(sym).is_some()
    }

    /// Record the previous close a quote reported for `sym`.
    pub fn set_quote_prev_close(&mut self, sym: &SymbolKey, px: Price, ts_us: i64) {
        self.state
            .quote_prev_close
            .insert(sym.clone(), MarkEntry::new(px, ts_us));
    }

    /// Record the official close of trading day `day` a quote reported for `sym`.
    pub fn set_quote_close(&mut self, sym: &SymbolKey, day: u32, px: Price, ts_us: i64) {
        self.state
            .quote_close
            .insert(sym.clone(), DayClose { day, price: px, ts_us });
    }

    /// Official close of `sym` for trading day `day`, when a quote reported one.
    pub fn quote_close(&self, sym: &SymbolKey, day: u32) -> Option<Price> {
        self.state
            .quote_close
            .get(sym)
            .filter(|c| c.day == day)
            .map(|c| c.price)
    }

    /// Replace every manual override.
    pub fn set_manual(&mut self, manual: BTreeMap<SymbolKey, MarkEntry>) {
        self.state.manual = manual;
    }

    /// Manual overrides.
    pub fn manual(&self) -> &BTreeMap<SymbolKey, MarkEntry> {
        &self.state.manual
    }

    /// Record the opening-lot price of `sym`, used until its first close.
    pub fn set_seed(&mut self, sym: &SymbolKey, px: Price, ts_us: i64) {
        self.state.seed.insert(sym.clone(), MarkEntry::new(px, ts_us));
    }

    /// Every symbol with at least one price.
    pub fn symbols(&self) -> BTreeSet<SymbolKey> {
        let s = &self.state;
        s.manual
            .keys()
            .chain(s.quote.keys())
            .chain(s.last_trade.keys())
            .chain(s.prev_close.keys())
            .chain(s.seed.keys())
            .chain(s.quote_prev_close.keys())
            .chain(s.quote_close.keys())
            .cloned()
            .collect()
    }

    /// Closes of `market` for its trading day `day` at `now_us`, for every symbol of the market
    /// with a price plus `extra` symbols (those holding positions): the manual override, else the
    /// official close a quote reported for `day`, else the current mark; symbols with none of them
    /// have no close.
    pub fn closes<'a>(
        &self,
        market: Market,
        day: u32,
        extra: impl IntoIterator<Item = &'a SymbolKey>,
        now_us: i64,
    ) -> Vec<(SymbolKey, Price)> {
        let mut syms = self.symbols();
        syms.extend(extra.into_iter().cloned());
        syms.into_iter()
            .filter(|s| s.market == market)
            .filter_map(|s| {
                let close = self
                    .state
                    .manual
                    .get(&s)
                    .map(|e| e.price)
                    .or_else(|| self.quote_close(&s, day))
                    .or_else(|| self.mark(&s, now_us).map(|m| m.price));
                close.map(|px| (s, px))
            })
            .collect()
    }

    /// Start the next trading day of `market`: `closes` become the previous closes, and the
    /// day's trade and quote prices, the quotes' previous and official closes, and the
    /// opening-lot prices of the market are cleared.
    pub fn roll(&mut self, market: Market, closes: &[(SymbolKey, Price)], ts_us: i64) {
        let s = &mut self.state;
        s.last_trade.retain(|k, _| k.market != market);
        s.quote.retain(|k, _| k.market != market);
        s.seed.retain(|k, _| k.market != market);
        s.quote_prev_close.retain(|k, _| k.market != market);
        s.quote_close.retain(|k, _| k.market != market);
        for (sym, px) in closes {
            s.prev_close.insert(sym.clone(), MarkEntry::new(*px, ts_us));
        }
    }

    /// Read-only view at `now_us`, usable as a [`MarkSource`].
    pub fn view(&self, now_us: i64) -> MarkView<'_> {
        MarkView { board: self, now_us }
    }

    /// Record the `high` and `low` of the bar of `sym` that ends at `bar_end_us` on trading day
    /// `day`, replacing an earlier version of the same bar. Returns whether the symbol's range of
    /// the day changed; a bar whose low is not above zero or is above its high is refused
    /// (`false`).
    pub fn on_bar(&mut self, sym: &SymbolKey, day: u32, bar_end_us: i64, high: Price, low: Price) -> bool {
        let Some(bar) = DayRange::new(low, high) else {
            return false;
        };
        let before = self.day_range(sym, day);
        self.state
            .bars
            .entry((sym.clone(), day))
            .or_default()
            .insert(bar_end_us, bar);
        self.day_range(sym, day) != before
    }

    /// Price range of `sym` over trading day `day` so far: the lowest low and the highest high of
    /// its bars; `None` without a bar.
    pub fn day_range(&self, sym: &SymbolKey, day: u32) -> Option<DayRange> {
        self.state
            .bars
            .get(&(sym.clone(), day))?
            .values()
            .copied()
            .reduce(DayRange::union)
    }

    /// Price ranges of every symbol of `market` with a bar of trading day `day`.
    pub fn day_ranges(&self, market: Market, day: u32) -> Extremes {
        self.state
            .bars
            .iter()
            .filter(|((s, d), _)| s.market == market && *d == day)
            .filter_map(|((s, _), bars)| bars.values().copied().reduce(DayRange::union).map(|r| (s.clone(), r)))
            .collect()
    }

    /// Forget the bars of `market` of trading day `through` and earlier.
    pub fn drop_bars(&mut self, market: Market, through: u32) {
        self.state.bars.retain(|(s, d), _| s.market != market || *d > through);
    }
}

/// A [`MarkBoard`] read at one instant.
#[derive(Clone, Copy, Debug)]
pub struct MarkView<'a> {
    board: &'a MarkBoard,
    now_us: i64,
}

impl MarkView<'_> {
    /// Mark of `sym` with its source.
    pub fn mark(&self, sym: &SymbolKey) -> Option<MarkPrice> {
        self.board.mark(sym, self.now_us)
    }

    /// Instant of the view.
    pub fn now_us(&self) -> i64 {
        self.now_us
    }
}

impl MarkSource for MarkView<'_> {
    fn marks(&self, sym: &SymbolKey) -> SymMarks {
        let m = self.board.mark(sym, self.now_us).map(|m| m.price);
        let m_prev = self.board.prev_close(sym);
        match (m, m_prev) {
            (Some(m), Some(p)) => SymMarks::new(m, p),
            (Some(m), None) => SymMarks::new(m, m),
            (None, Some(p)) => SymMarks::new(p, p),
            (None, None) => SymMarks::new(Price::ZERO, Price::ZERO),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn sym(m: Market, s: &str) -> SymbolKey {
        SymbolKey::new(m, s)
    }

    fn quote(price: &str, received_us: i64) -> QuoteEntry {
        QuoteEntry {
            price: px(price),
            ts_us: received_us - 100,
            received_us,
            status: QuoteStatus::Normal,
            fresh_until_us: None,
        }
    }

    #[test]
    fn priority_order() {
        let x = sym(Market::CnA, "600519");
        let mut b = MarkBoard::new(0);
        assert_eq!(b.mark(&x, 0), None);
        assert_eq!(b.view(0).marks(&x), SymMarks::new(Price::ZERO, Price::ZERO));
        b.set_seed(&x, px("99"), 1);
        assert_eq!(b.mark(&x, 0).unwrap().kind, MarkKind::Seed);
        assert_eq!(b.view(0).marks(&x), SymMarks::new(px("99"), px("99")));
        b.roll(Market::CnA, &[(x.clone(), px("100"))], 2);
        assert_eq!(
            b.mark(&x, 0).unwrap(),
            MarkPrice {
                price: px("100"),
                kind: MarkKind::PrevClose,
                ts_us: 2,
                stale: false
            }
        );
        assert!(b.on_trade(&x, px("101"), 3));
        assert_eq!(b.mark(&x, 0).unwrap().kind, MarkKind::LastTrade);
        b.set_quote(&x, quote("102", 1_000_000));
        let m = b.mark(&x, 1_000_000).unwrap();
        assert_eq!(
            (m.kind, m.ts_us),
            (MarkKind::Quote, 999_900),
            "the mark time is the quote's source time"
        );
        // A stale quote is skipped for the mark but still reported.
        let late = 1_000_000 + 31_000_000;
        assert_eq!(b.mark(&x, late).unwrap().kind, MarkKind::LastTrade);
        assert!(b.quote(&x, late).unwrap().stale);
        assert!(!b.quote(&x, 1_000_000).unwrap().stale);
        assert_eq!(b.fresh_quotes(late), BTreeSet::new());
        assert_eq!(b.fresh_quotes(1_000_000), BTreeSet::from([x.clone()]));
        let mut manual = BTreeMap::new();
        manual.insert(x.clone(), MarkEntry::new(px("110"), 5));
        b.set_manual(manual);
        assert_eq!(b.mark(&x, late).unwrap().kind, MarkKind::Manual);
        assert_eq!(b.view(late).marks(&x), SymMarks::new(px("110"), px("100")));
    }

    #[test]
    fn freshness_follows_the_limit_and_the_reported_status() {
        let x = sym(Market::Fx, "EURUSD");
        let mut b = MarkBoard::new(0);
        b.set_quote_stale_ms(2_000);
        assert_eq!(b.quote_stale_ms(), 2_000);
        b.set_quote(&x, quote("1.08345", 10_000_000));
        assert_eq!(
            b.mark(&x, 12_000_000).unwrap().kind,
            MarkKind::Quote,
            "exactly the limit is fresh"
        );
        assert_eq!(b.mark(&x, 12_000_001), None, "nothing else to fall back to");
        // Received again: fresh again.
        b.set_quote(&x, quote("1.08345", 12_500_000));
        assert_eq!(b.mark(&x, 13_000_000).unwrap().kind, MarkKind::Quote);
        // A quote the source reports stale is shown but never the mark.
        b.set_quote(
            &x,
            QuoteEntry {
                status: QuoteStatus::Stale,
                ..quote("1.08400", 13_000_000)
            },
        );
        assert_eq!(b.mark(&x, 13_000_000), None);
        assert!(b.quote(&x, 13_000_000).unwrap().stale);
        assert!(b.clear_quote(&x));
        assert!(!b.clear_quote(&x));
        assert_eq!(b.quote(&x, 13_000_000), None);
    }

    #[test]
    fn a_freshness_deadline_outranks_the_limit() {
        let x = sym(Market::CnA, "600519");
        let mut b = MarkBoard::new(0);
        b.set_quote_stale_ms(30_000);
        assert!(b.on_trade(&x, px("101"), 1));
        // Received at 10 s, vouched for until 1,000 s: fresh long after the limit.
        b.set_quote(
            &x,
            QuoteEntry {
                fresh_until_us: Some(1_000_000_000),
                ..quote("102", 10_000_000)
            },
        );
        assert_eq!(
            b.mark(&x, 999_999_999).unwrap().kind,
            MarkKind::Quote,
            "fresh through a break without pushes"
        );
        assert_eq!(
            b.mark(&x, 1_000_000_000).unwrap().kind,
            MarkKind::Quote,
            "exactly the deadline is fresh"
        );
        assert_eq!(
            b.mark(&x, 1_000_000_001).unwrap().kind,
            MarkKind::LastTrade,
            "past the deadline: the last trade"
        );
        assert!(b.quote(&x, 1_000_000_001).unwrap().stale);
        // A deadline before the limit ends freshness early, whenever the quote was received.
        b.set_quote(
            &x,
            QuoteEntry {
                fresh_until_us: Some(12_000_000),
                ..quote("102", 11_000_000)
            },
        );
        assert!(b.has_fresh_quote(&x, 12_000_000));
        assert!(!b.has_fresh_quote(&x, 12_000_001));
        // Reported stale: never fresh, deadline or not.
        b.set_quote(
            &x,
            QuoteEntry {
                status: QuoteStatus::Stale,
                fresh_until_us: Some(i64::MAX),
                ..quote("102", 11_000_000)
            },
        );
        assert!(b.fresh_quotes(11_000_000).is_empty());
        assert_eq!(b.mark(&x, 11_000_000).unwrap().kind, MarkKind::LastTrade);
    }

    #[test]
    fn quote_previous_close_fills_in_when_no_close_was_frozen() {
        let x = sym(Market::CnA, "600519");
        let mut b = MarkBoard::new(0);
        b.set_seed(&x, px("95"), 1);
        assert_eq!(b.prev_close(&x), Some(px("95")));
        b.set_quote_prev_close(&x, px("98.50"), 2);
        assert_eq!(
            b.prev_close(&x),
            Some(px("98.50")),
            "the quote's previous close outranks the opening-lot price"
        );
        assert_eq!(
            b.mark(&x, 3).unwrap(),
            MarkPrice {
                price: px("98.50"),
                kind: MarkKind::PrevClose,
                ts_us: 2,
                stale: false
            }
        );
        assert!(b.on_trade(&x, px("101"), 4));
        assert_eq!(b.view(5).marks(&x), SymMarks::new(px("101"), px("98.50")));
        // A frozen close outranks the quote's previous close.
        b.roll(Market::CnA, &[(x.clone(), px("100"))], 6);
        assert_eq!(b.prev_close(&x), Some(px("100")));
        b.set_quote_prev_close(&x, px("99"), 7);
        assert_eq!(b.prev_close(&x), Some(px("100")));
    }

    #[test]
    fn closes_prefer_manual_then_the_official_close_of_the_day() {
        let a = sym(Market::CnA, "600519");
        let c = sym(Market::CnA, "000001");
        let d = sym(Market::CnA, "601318");
        let mut b = MarkBoard::new(0);
        b.set_quote(&a, quote("1711", 10));
        b.set_quote_close(&a, 20261030, px("1712.00"), 11);
        b.on_trade(&c, px("12.30"), 12);
        b.set_quote_close(&c, 20261029, px("12.00"), 13);
        b.set_quote(&d, quote("45", 14));
        b.set_quote_close(&d, 20261030, px("45.10"), 15);
        let mut manual = BTreeMap::new();
        manual.insert(d.clone(), MarkEntry::new(px("44"), 16));
        b.set_manual(manual);
        assert_eq!(b.quote_close(&a, 20261030), Some(px("1712.00")));
        assert_eq!(b.quote_close(&a, 20261031), None);
        let closes: BTreeMap<SymbolKey, Price> = b.closes(Market::CnA, 20261030, [], 20).into_iter().collect();
        assert_eq!(closes[&a], px("1712.00"), "the official close of the day");
        assert_eq!(
            closes[&c],
            px("12.30"),
            "a close of another day is ignored: the current mark"
        );
        assert_eq!(closes[&d], px("44"), "the manual override first");
        b.roll(Market::CnA, &closes.into_iter().collect::<Vec<_>>(), 30);
        let s = b.state();
        assert!(
            s.quote.is_empty() && s.quote_close.is_empty() && s.quote_prev_close.is_empty() && s.last_trade.is_empty()
        );
        assert_eq!(
            b.mark(&a, 31).unwrap(),
            MarkPrice {
                price: px("1712.00"),
                kind: MarkKind::PrevClose,
                ts_us: 30,
                stale: false
            }
        );
    }

    #[test]
    fn roll_freezes_closes_and_clears_the_day() {
        let a = sym(Market::CnA, "600519");
        let f = sym(Market::Fx, "EURUSD");
        let mut b = MarkBoard::new(0);
        b.on_trade(&a, px("108"), 1);
        b.on_trade(&f, px("1.08345"), 1);
        b.set_quote(&f, quote("1.08350", 2));
        let closes = b.closes(Market::CnA, 20261030, [&a, &sym(Market::CnA, "000001")], 2);
        assert_eq!(
            closes,
            vec![(a.clone(), px("108"))],
            "symbols without a mark have no close"
        );
        b.roll(Market::CnA, &closes, 2);
        assert_eq!(b.mark(&a, 3).unwrap().kind, MarkKind::PrevClose);
        assert_eq!(b.prev_close(&a), Some(px("108")));
        // The other market keeps its day.
        assert_eq!(b.mark(&f, 3).unwrap().kind, MarkKind::Quote);
        assert_eq!(b.prev_close(&f), None);
        let restored = MarkBoard::restore(0, b.state().clone());
        assert_eq!(restored, b);
    }

    #[test]
    fn deviation_limit_refuses_far_trade_prices() {
        let a = sym(Market::CnA, "600519");
        let mut b = MarkBoard::new(10);
        // Without a previous close every price is accepted.
        assert!(b.on_trade(&a, px("1"), 1));
        b.roll(Market::CnA, &[(a.clone(), px("100"))], 2);
        assert!(b.on_trade(&a, px("110"), 3), "exactly 10% is accepted");
        assert!(!b.on_trade(&a, px("110.01"), 4));
        assert!(!b.on_trade(&a, px("89.99"), 5));
        assert_eq!(b.mark(&a, 6).unwrap().price, px("110"));
    }

    #[test]
    fn bars_give_the_range_of_the_day_and_never_a_mark() {
        let a = sym(Market::CnA, "601899");
        let f = sym(Market::Fx, "EURUSD");
        let mut b = MarkBoard::new(0);
        let range = |lo: &str, hi: &str| DayRange {
            low: px(lo),
            high: px(hi),
        };
        assert_eq!(b.day_range(&a, 20261120), None);
        assert!(b.on_bar(&a, 20261120, 1_000, px("23.10"), px("22.90")));
        assert!(b.on_bar(&a, 20261120, 2_000, px("23.05"), px("22.56")));
        assert!(
            !b.on_bar(&a, 20261120, 3_000, px("23.00"), px("22.80")),
            "inside the range so far"
        );
        assert_eq!(b.day_range(&a, 20261120), Some(range("22.56", "23.10")));
        // A revised bar replaces the earlier version of the same bar.
        assert!(b.on_bar(&a, 20261120, 2_000, px("23.05"), px("22.70")));
        assert_eq!(b.day_range(&a, 20261120), Some(range("22.70", "23.10")));
        // A bar that is not a range is refused.
        assert!(!b.on_bar(&a, 20261120, 4_000, px("22.00"), px("22.50")));
        assert!(!b.on_bar(&a, 20261120, 4_000, px("23.00"), Price::ZERO));
        assert_eq!(b.day_range(&a, 20261120), Some(range("22.70", "23.10")));
        // Bars are not marks.
        assert_eq!(b.mark(&a, 5_000), None);
        assert!(b.symbols().is_empty());
        // The ranges of a market's day; the next day and the other market are their own.
        b.on_bar(&a, 20261123, 1_000, px("24.36"), px("23.70"));
        b.on_bar(&f, 20261120, 1_000, px("1.0850"), px("1.0820"));
        assert_eq!(
            b.day_ranges(Market::CnA, 20261120),
            Extremes::from([(a.clone(), range("22.70", "23.10"))])
        );
        assert_eq!(b.day_ranges(Market::CnA, 20261121), Extremes::new());
        let restored = MarkBoard::restore(0, b.state().clone());
        assert_eq!(restored, b, "the bars are part of the state");
        // The rollover of the 20th forgets the market's bars of that day and earlier only.
        b.drop_bars(Market::CnA, 20261120);
        assert_eq!(b.day_range(&a, 20261120), None);
        assert_eq!(b.day_range(&a, 20261123), Some(range("23.70", "24.36")));
        assert_eq!(b.day_range(&f, 20261120), Some(range("1.0820", "1.0850")));
    }

    #[test]
    fn the_latest_trade_is_the_mark_whatever_the_arrival_order() {
        let a = sym(Market::CnA, "600519");
        let mut b = MarkBoard::new(0);
        assert!(b.on_trade(&a, px("101"), 20));
        assert!(b.on_trade(&a, px("100"), 10), "an earlier trade is not refused");
        assert_eq!(
            b.mark(&a, 30).unwrap().price,
            px("101"),
            "but the later one stays the mark"
        );
        assert!(b.on_trade(&a, px("102"), 20));
        assert_eq!(
            b.mark(&a, 30).unwrap().price,
            px("102"),
            "the same time: the one applied last"
        );
        b.roll(Market::CnA, &[(a.clone(), px("102"))], 40);
        assert_eq!(b.frozen_prev_close(&a), Some(px("102")));
        b.correct_prev_close(&a, px("103"), 50);
        assert_eq!(
            (b.prev_close(&a), b.mark(&a, 60).unwrap().price),
            (Some(px("103")), px("103"))
        );
    }
}
