//! Live price of the new order form's symbol.
//!
//! The form's symbol is followed only while it is valid and recognised as an A-share
//! ([`market_symbol`]) and, once the instrument master is held, listed in it
//! ([`followed_symbol`]). [`MarketWatch::plan`] is called once per frame with that symbol: a
//! symbol other than the subscribed one has to stay unchanged for [`DEBOUNCE_US`] before the
//! switch is due, so typing a code character by character subscribes only the code typed
//! last. A switch unsubscribes the old symbol and subscribes the new one. A form without such a
//! symbol (cleared, typed in part, a name being searched, an FX pair) keeps the last one: the
//! chart and its title stay with it until another symbol is followed, and logging out forgets it. The SDK keeps the subscription as its desired set and sends it again after
//! every reconnect, and closing the connection ends it at the gateway, so nothing is sent on login
//! or logout.
//!
//! The watch keeps the latest `MarketData` of the subscribed symbol and what answers and
//! notices said about it (refused, request failed, market data unavailable, market state). The
//! window shows the latest price in the chart's header, not under the symbol; the tests read the
//! watch through its price line (`MarketWatch::view`): last price, change against the previous
//! close, bar time in Shanghai time, whether the bar is still forming, whether the value is stale,
//! and the market state when the market is not trading.
//!
//! [`a_share_trading_hours`] tells whether the A-share market is in its trading hours, from the
//! market state the gateway last reported ([`MarketWatch::market_state`]) or, without one, from the
//! clock; the dialog that installs an update warns with it.

use std::cmp::Ordering;

use chrono::{Datelike, NaiveTime, Weekday};
use kunlun_client::{
    utc_to_market_local, Market, MarketData, MarketNotice, MarketNoticeKind, MarketRejectReason, MarketState, Price,
    SubscribeResponse,
};

use super::input::{check_symbol, symbol_hint, SymbolHint};
use super::instruments::InstrumentBook;

/// How long the form's symbol has to stay unchanged before the subscription follows it.
pub const DEBOUNCE_US: u64 = 400_000;

/// The form's symbol when it is valid and an A-share.
pub fn market_symbol(input: &str) -> Option<String> {
    let symbol = check_symbol(input).ok()?;
    matches!(symbol_hint(&symbol), SymbolHint::CnA(_)).then_some(symbol)
}

/// The symbol the price line and the chart follow: [`market_symbol`] of the form's text, listed in
/// the instrument master once one is held (`book`).
pub fn followed_symbol(input: &str, book: &InstrumentBook) -> Option<String> {
    market_symbol(input).filter(|s| book.set().is_none() || book.get(s).is_some())
}

/// Requests that move the subscription from one symbol to another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SymbolSwitch {
    /// Symbol to unsubscribe
    pub unsubscribe: Option<String>,
    /// Symbol to subscribe; always one, since a form without a symbol keeps the last
    pub subscribe: Option<String>,
}

/// What [`MarketWatch::plan`] asks the window to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    /// The subscription matches the form
    Idle,
    /// The form changed; look again after this many microseconds
    Wait(u64),
    /// The form's symbol settled: send these requests
    Switch(SymbolSwitch),
}

/// Change of a price against a reference price.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Change {
    /// Difference, at the larger scale of the two prices
    pub diff: Price,
    /// Difference in basis points of the reference, rounded half away from zero
    pub bp: i64,
}

impl Change {
    /// Change of `last` against `reference`; `None` when the reference is not positive or the
    /// numbers do not fit.
    pub fn of(last: Price, reference: Price) -> Option<Change> {
        if !reference.is_positive() {
            return None;
        }
        let scale = last.scale.max(reference.scale);
        let widen = |p: Price| i128::from(p.mantissa) * 10i128.pow(u32::from(scale - p.scale));
        let (a, b) = (widen(last), widen(reference));
        let diff = a - b;
        let num = diff * 10_000;
        let mut bp = num / b;
        if (num % b).abs() * 2 >= b {
            bp += num.signum();
        }
        Some(Change {
            diff: Price::new(i64::try_from(diff).ok()?, scale)?,
            bp: i64::try_from(bp).ok()?,
        })
    }

    /// Whether the price went up, down, or stayed.
    pub fn direction(&self) -> Ordering {
        self.diff.mantissa.cmp(&0)
    }

    /// `+10.00 (+0.59%)`; a fall carries `-`, no change neither sign.
    pub fn text(&self) -> String {
        let sign = if self.diff.mantissa > 0 { "+" } else { "" };
        let pct_sign = match self.bp.cmp(&0) {
            Ordering::Greater => "+",
            Ordering::Less => "-",
            Ordering::Equal => "",
        };
        let abs = self.bp.unsigned_abs();
        format!("{sign}{} ({pct_sign}{}.{:02}%)", self.diff, abs / 100, abs % 100)
    }
}

/// End time of a bar in Shanghai time: `HH:MM` on the day of `now_us`, `MM-DD HH:MM` on
/// another day.
pub fn bar_time_label(bar_end_us: i64, now_us: u64) -> String {
    let Some(end) = utc_to_market_local(Market::CnA, bar_end_us) else {
        return "—".to_string();
    };
    let today = utc_to_market_local(Market::CnA, i64::try_from(now_us).unwrap_or(i64::MAX)).map(|n| n.date());
    if today == Some(end.date()) {
        end.format("%H:%M").to_string()
    } else {
        end.format("%m-%d %H:%M").to_string()
    }
}

/// The value part of the price line.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceValue {
    /// Close of the latest bar (the latest price while the bar forms)
    pub close: Price,
    /// Change against the previous trading day's close, when known
    pub change: Option<Change>,
    /// Bar end time ([`bar_time_label`])
    pub time: String,
    /// The bar is still forming
    pub forming: bool,
    /// The value is past its freshness deadline, or the connection dropped since it arrived
    pub stale: bool,
    /// `MarketState` code when the market is not trading (break, closed, non-trading day,
    /// data source failing)
    pub state: Option<u8>,
}

/// What the price line of the subscribed symbol says.
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PriceLine {
    /// Nothing: no A-share symbol, or the subscription has not followed the form yet
    Hidden,
    /// Subscribed, no value yet
    Waiting,
    /// The gateway refused the symbol (`MarketRejectReason` code)
    Refused(u8),
    /// The subscribe request failed (reject code)
    Failed(u16),
    /// Market data is unavailable (the gateway lost the quote service, or the source fails)
    Unavailable,
    /// The latest value
    Value(PriceValue),
}

/// Subscription and latest value of the form's symbol.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MarketWatch {
    /// Symbol in the SDK's desired set
    subscribed: Option<String>,
    /// Symbol the form showed when it last differed from `subscribed`, and since when
    pending: Option<(String, u64)>,
    /// Latest value of `subscribed`
    latest: Option<MarketData>,
    /// State of the A-share market from the last `market_state` notice
    notice_state: u8,
    /// Market data unavailable (gateway without the quote service, or a failing source)
    degraded: bool,
    /// Why the gateway refused `subscribed`
    refused: Option<u8>,
    /// Reject code of a failed subscribe request
    failed: Option<u16>,
    /// The connection dropped after `latest` arrived
    interrupted: bool,
}

impl MarketWatch {
    /// The subscribed symbol.
    #[cfg(test)]
    pub fn symbol(&self) -> Option<&str> {
        self.subscribed.as_deref()
    }

    /// The latest value of the subscribed symbol. The window shows it through
    /// [`MarketWatch::view`].
    #[cfg(test)]
    pub fn latest(&self) -> Option<&MarketData> {
        self.latest.as_ref()
    }

    /// Compares the form's followed symbol `wanted` ([`followed_symbol`]) with the subscription at
    /// `now_us`. A form without one (`None`) keeps the subscription and stops a switch waiting to
    /// settle.
    pub fn plan(&mut self, wanted: Option<&str>, now_us: u64) -> Plan {
        let Some(wanted) = wanted.filter(|w| Some(*w) != self.subscribed.as_deref()) else {
            self.pending = None;
            return Plan::Idle;
        };
        let since = match &self.pending {
            Some((symbol, since)) if symbol == wanted => *since,
            _ => {
                self.pending = Some((wanted.to_string(), now_us));
                now_us
            }
        };
        let waited = now_us.saturating_sub(since);
        if waited < DEBOUNCE_US {
            return Plan::Wait(DEBOUNCE_US - waited);
        }
        let switch = SymbolSwitch {
            unsubscribe: self.subscribed.take(),
            subscribe: Some(wanted.to_string()),
        };
        // Market-wide knowledge carries over; everything about the old symbol goes.
        *self = MarketWatch {
            subscribed: switch.subscribe.clone(),
            notice_state: self.notice_state,
            degraded: self.degraded,
            ..MarketWatch::default()
        };
        Plan::Switch(switch)
    }

    /// Takes a value; `false` when it is not about the subscribed symbol.
    pub fn on_data(&mut self, d: &MarketData) -> bool {
        if d.market != Market::CnA || self.subscribed.as_deref() != Some(d.symbol.as_str()) {
            return false;
        }
        self.latest = Some(d.clone());
        self.interrupted = false;
        self.refused = None;
        self.failed = None;
        // A value carries its own state, a failing source included.
        self.degraded = false;
        true
    }

    /// Takes the answer to a subscribe or unsubscribe request.
    pub fn on_result(&mut self, r: &SubscribeResponse) {
        let Some(symbol) = self.subscribed.as_deref() else {
            return;
        };
        let ours = |market: Market, s: &str| market == Market::CnA && s == symbol;
        if r.status != 0 {
            if !r.active.iter().any(|i| ours(i.market, &i.symbol)) {
                self.failed = Some(r.status);
            }
            return;
        }
        let refused = r
            .rejected
            .iter()
            .find(|x| ours(x.item.market, &x.item.symbol) && x.reason != MarketRejectReason::NotSubscribed.as_u8());
        if let Some(x) = refused {
            self.refused = Some(x.reason);
        } else if r.active.iter().any(|i| ours(i.market, &i.symbol)) {
            self.refused = None;
            self.failed = None;
        }
    }

    /// Takes a market-data notice.
    pub fn on_notice(&mut self, n: &MarketNotice) {
        if n.market.is_some_and(|m| m != Market::CnA) {
            return;
        }
        match n.notice_kind() {
            Some(MarketNoticeKind::MarketState) => {
                self.notice_state = n.state;
            }
            Some(MarketNoticeKind::SourceDegraded | MarketNoticeKind::ServiceShutdown) => {
                self.degraded = true;
            }
            Some(MarketNoticeKind::SourceRecovered) => {
                self.degraded = false;
            }
            Some(MarketNoticeKind::SymbolUnknown) if self.subscribed.as_deref() == Some(n.symbol.as_str()) => {
                self.refused = Some(MarketRejectReason::UnknownSymbol.as_u8());
            }
            _ => {}
        }
    }

    /// The connection dropped: the value is no longer kept up to date until the next one.
    pub fn on_disconnected(&mut self) {
        self.interrupted = true;
    }

    /// The price line at `now_us` while the form's followed symbol is `wanted`: that of the
    /// subscribed symbol, also while the form has none (`None`); hidden while the form shows another
    /// symbol the subscription has not followed yet.
    #[cfg(test)]
    pub fn view(&self, wanted: Option<&str>, now_us: u64) -> PriceLine {
        let Some(symbol) = self.subscribed.as_deref() else {
            return PriceLine::Hidden;
        };
        if wanted.is_some_and(|w| w != symbol) {
            return PriceLine::Hidden;
        }
        if let Some(reason) = self.refused {
            return PriceLine::Refused(reason);
        }
        let Some(d) = &self.latest else {
            return match (self.failed, self.degraded) {
                (Some(code), _) => PriceLine::Failed(code),
                (None, true) => PriceLine::Unavailable,
                (None, false) => PriceLine::Waiting,
            };
        };
        let now = i64::try_from(now_us).unwrap_or(i64::MAX);
        // A value without a deadline (0) does not go stale by time.
        let expired = d.fresh_until_us > 0 && now > d.fresh_until_us;
        let state = if self.degraded {
            MarketState::SourceDegraded.as_u8()
        } else if d.state != 0 {
            d.state
        } else {
            self.notice_state
        };
        PriceLine::Value(PriceValue {
            close: d.close,
            change: d.prev_close.and_then(|p| Change::of(d.close, p)),
            time: bar_time_label(d.bar_end_us, now_us),
            forming: !d.is_final,
            stale: self.interrupted || expired,
            state: (state != 0 && state != MarketState::Open.as_u8()).then_some(state),
        })
    }

    /// Microseconds until the latest value turns stale; `None` when it has no deadline ahead.
    #[cfg(test)]
    pub fn stale_in(&self, now_us: u64) -> Option<u64> {
        let d = self.latest.as_ref().filter(|_| !self.interrupted)?;
        let deadline = u64::try_from(d.fresh_until_us).ok()?;
        (deadline >= now_us).then(|| deadline - now_us + 1)
    }

    /// The `MarketState` code of the A-share market as last reported: by the latest value when it
    /// carries one, else by the last `market_state` notice; `None` when neither did.
    pub fn market_state(&self) -> Option<u8> {
        self.latest
            .as_ref()
            .map(|d| d.state)
            .filter(|s| *s != 0)
            .or((self.notice_state != 0).then_some(self.notice_state))
    }
}

/// Start of the A-share trading hours by the clock, Shanghai time: the opening call auction.
const TRADING_FROM: (u32, u32) = (9, 15);
/// End of the A-share trading hours by the clock, Shanghai time.
const TRADING_UNTIL: (u32, u32) = (15, 0);

/// Whether the A-share market is in its trading hours at `now_us`. A reported state decides when it
/// is clear: open or the midday break is inside them, a non-trading day outside. Otherwise (closed,
/// which is also the state before the opening auction ends, a failing data source, or no state)
/// the clock decides: Monday to Friday, 09:15 to 15:00 Shanghai time. The clock knows no holidays.
pub fn a_share_trading_hours(state: Option<u8>, now_us: u64) -> bool {
    match state.and_then(MarketState::from_u8) {
        Some(MarketState::Open | MarketState::Break) => true,
        Some(MarketState::NonTrading) => false,
        Some(MarketState::Closed | MarketState::SourceDegraded) | None => trading_hours_by_clock(now_us),
    }
}

fn trading_hours_by_clock(now_us: u64) -> bool {
    let Some(local) = utc_to_market_local(Market::CnA, i64::try_from(now_us).unwrap_or(i64::MAX)) else {
        return false;
    };
    let at = |(h, m): (u32, u32)| NaiveTime::from_hms_opt(h, m, 0).unwrap_or_default();
    !matches!(local.weekday(), Weekday::Sat | Weekday::Sun)
        && local.time() >= at(TRADING_FROM)
        && local.time() < at(TRADING_UNTIL)
}

#[cfg(test)]
mod tests {
    use kunlun_client::{DayStatus, MarketItem, RejectedItem};

    use super::*;
    use crate::model::instruments::tests::{book, item, DAY};

    /// 2026-11-02 10:35 Shanghai.
    const BAR_END: i64 = 1_793_586_900_000_000;
    const NOW: u64 = 1_793_586_960_000_000;

    fn px(m: i64) -> Price {
        Price::new(m, 2).unwrap()
    }

    fn data(symbol: &str, close: i64) -> MarketData {
        MarketData {
            market: Market::CnA,
            symbol: symbol.into(),
            trading_day: 20_261_102,
            period_s: 300,
            bar_end_us: BAR_END,
            open: px(170_000),
            high: px(171_200),
            low: px(169_900),
            close: px(close),
            volume: 12_300,
            is_final: false,
            prev_close: Some(px(170_000)),
            fresh_until_us: BAR_END + 600_000_000,
            state: MarketState::Open.as_u8(),
        }
    }

    fn subscribed(symbol: &str) -> MarketWatch {
        let mut w = MarketWatch::default();
        assert!(matches!(w.plan(Some(symbol), 0), Plan::Wait(_)));
        assert!(matches!(w.plan(Some(symbol), DEBOUNCE_US), Plan::Switch(_)));
        w
    }

    #[test]
    fn trading_hours_follow_the_reported_state_else_the_clock() {
        // 2026-11-02, a Monday, 00:00 Shanghai time.
        const MONDAY: u64 = 1_793_548_800;
        let at = |day: u64, h: u64, m: u64| (MONDAY + day * 86_400 + h * 3_600 + m * 60) * 1_000_000;
        let state = |s: MarketState| Some(s.as_u8());
        assert!(a_share_trading_hours(None, at(0, 9, 15)));
        assert!(!a_share_trading_hours(None, at(0, 9, 14)));
        assert!(a_share_trading_hours(None, at(0, 14, 59)));
        assert!(!a_share_trading_hours(None, at(0, 15, 0)));
        assert!(
            a_share_trading_hours(None, at(4, 12, 0)),
            "Friday's midday break is inside"
        );
        assert!(!a_share_trading_hours(None, at(5, 10, 0)), "Saturday");
        // A clear state decides.
        assert!(a_share_trading_hours(state(MarketState::Open), at(5, 10, 0)));
        assert!(a_share_trading_hours(state(MarketState::Break), at(0, 20, 0)));
        assert!(
            !a_share_trading_hours(state(MarketState::NonTrading), at(0, 10, 0)),
            "a holiday"
        );
        // Closed, a failing source and unknown codes leave it to the clock.
        assert!(
            a_share_trading_hours(state(MarketState::Closed), at(0, 9, 20)),
            "the opening call auction"
        );
        assert!(!a_share_trading_hours(state(MarketState::Closed), at(0, 16, 0)));
        assert!(a_share_trading_hours(state(MarketState::SourceDegraded), at(0, 10, 0)));
        assert!(a_share_trading_hours(Some(99), at(0, 10, 0)));
    }

    #[test]
    fn the_market_state_comes_from_the_value_else_the_notice() {
        let mut w = subscribed("600519");
        assert_eq!(w.market_state(), None);
        let notice = MarketNotice {
            market: Some(Market::CnA),
            kind: MarketNoticeKind::MarketState.as_u8(),
            state: MarketState::Break.as_u8(),
            symbol: String::new(),
            until_us: 0,
            text: String::new(),
        };
        w.on_notice(&notice);
        assert_eq!(w.market_state(), Some(MarketState::Break.as_u8()));
        assert!(w.on_data(&data("600519", 170_100)));
        assert_eq!(w.market_state(), Some(MarketState::Open.as_u8()));
        let mut stateless = data("600519", 170_200);
        stateless.state = 0;
        assert!(w.on_data(&stateless));
        assert_eq!(
            w.market_state(),
            Some(MarketState::Break.as_u8()),
            "a value without a state leaves the notice's"
        );
    }

    #[test]
    fn only_valid_a_share_symbols_are_followed() {
        assert_eq!(market_symbol(" 600519 ").as_deref(), Some("600519"));
        assert_eq!(market_symbol("000001").as_deref(), Some("000001"));
        assert_eq!(market_symbol("6005"), None);
        assert_eq!(market_symbol("EURUSD"), None);
        assert_eq!(market_symbol(""), None);
        assert_eq!(market_symbol("600|19"), None);
    }

    #[test]
    fn a_symbol_is_switched_to_only_after_it_settles() {
        let mut w = MarketWatch::default();
        assert_eq!(w.plan(None, 0), Plan::Idle);
        assert_eq!(w.plan(Some("600519"), 1_000), Plan::Wait(DEBOUNCE_US));
        assert_eq!(w.plan(Some("600519"), 1_000 + DEBOUNCE_US - 1), Plan::Wait(1));
        let first = SymbolSwitch {
            unsubscribe: None,
            subscribe: Some("600519".into()),
        };
        assert_eq!(w.plan(Some("600519"), 1_000 + DEBOUNCE_US), Plan::Switch(first));
        assert_eq!(w.symbol(), Some("600519"));
        assert_eq!(w.plan(Some("600519"), 5_000_000), Plan::Idle);

        // Every change restarts the wait; only the symbol that stayed is subscribed.
        assert_eq!(w.plan(Some("000001"), 6_000_000), Plan::Wait(DEBOUNCE_US));
        assert_eq!(w.plan(Some("000002"), 6_200_000), Plan::Wait(DEBOUNCE_US));
        assert_eq!(w.plan(Some("000002"), 6_500_000), Plan::Wait(100_000));
        let second = SymbolSwitch {
            unsubscribe: Some("600519".into()),
            subscribe: Some("000002".into()),
        };
        assert_eq!(w.plan(Some("000002"), 6_600_000), Plan::Switch(second));

        // Typing back the subscribed symbol in time cancels the switch.
        assert!(matches!(w.plan(Some("000003"), 7_000_000), Plan::Wait(_)));
        assert_eq!(w.plan(Some("000002"), 7_100_000), Plan::Idle);
        assert_eq!(w.plan(Some("000002"), 9_000_000), Plan::Idle);

        // A form without an A-share symbol (cleared, typed in part, a name searched, an FX pair)
        // keeps the subscription and stops a switch waiting to settle.
        assert!(matches!(w.plan(Some("000003"), 9_100_000), Plan::Wait(_)));
        assert_eq!(w.plan(None, 9_200_000), Plan::Idle);
        assert_eq!(w.plan(None, 20_000_000), Plan::Idle);
        assert_eq!(w.symbol(), Some("000002"));
        assert_eq!(
            w.plan(Some("000003"), 20_100_000),
            Plan::Wait(DEBOUNCE_US),
            "the wait starts again"
        );
    }

    #[test]
    fn the_price_line_stays_with_the_last_symbol_while_the_form_has_none() {
        let mut w = subscribed("600519");
        assert!(w.on_data(&data("600519", 171_000)));
        assert!(
            matches!(w.view(None, NOW), PriceLine::Value(_)),
            "cleared or typed in part"
        );
        assert!(matches!(w.view(Some("600519"), NOW), PriceLine::Value(_)));
        assert_eq!(
            w.view(Some("000001"), NOW),
            PriceLine::Hidden,
            "another symbol, not followed yet"
        );
        assert_eq!(MarketWatch::default().view(None, NOW), PriceLine::Hidden);

        // Followed: a valid A-share code, listed in the master once one is held.
        let none = InstrumentBook::default();
        assert_eq!(followed_symbol(" 600519 ", &none).as_deref(), Some("600519"));
        assert_eq!(
            followed_symbol("600001", &none).as_deref(),
            Some("600001"),
            "without a master the shape decides"
        );
        let held = book(DAY, 1, (DAY, DayStatus::Ready), vec![item("600519", "贵州茅台")]);
        assert_eq!(followed_symbol("600519", &held).as_deref(), Some("600519"));
        assert_eq!(followed_symbol("600001", &held), None, "not in the master");
        for typed in ["", "6005", "贵州", "EURUSD"] {
            assert_eq!(followed_symbol(typed, &held), None, "{typed}");
        }
    }

    #[test]
    fn changes_are_exact_and_rounded_in_basis_points() {
        let c = Change::of(px(171_000), px(170_000)).unwrap();
        assert_eq!((c.diff, c.bp, c.text()), (px(1_000), 59, "+10.00 (+0.59%)".to_string()));
        assert_eq!(c.direction(), Ordering::Greater);
        let c = Change::of(px(169_500), px(170_000)).unwrap();
        assert_eq!(c.text(), "-5.00 (-0.29%)");
        assert_eq!(c.direction(), Ordering::Less);
        let c = Change::of(Price::new(1_700, 0).unwrap(), px(170_000)).unwrap();
        assert_eq!((c.text(), c.direction()), ("0.00 (0.00%)".to_string(), Ordering::Equal));
        // Different scales compare by value: 10.005 against 10.00.
        let c = Change::of(Price::new(10_005, 3).unwrap(), px(1_000)).unwrap();
        assert_eq!(c.text(), "+0.005 (+0.05%)");
        assert_eq!(Change::of(px(100), Price::ZERO), None);
    }

    #[test]
    fn bar_times_are_shanghai_times() {
        assert_eq!(bar_time_label(BAR_END, NOW), "10:35");
        assert_eq!(bar_time_label(BAR_END, NOW + 86_400_000_000), "11-02 10:35");
    }

    #[test]
    fn the_price_line_follows_values_answers_and_notices() {
        let mut w = subscribed("600519");
        assert_eq!(w.view(Some("600519"), NOW), PriceLine::Waiting);
        assert_eq!(
            w.view(Some("000001"), NOW),
            PriceLine::Hidden,
            "not while the form shows another symbol"
        );

        assert!(
            !w.on_data(&data("000001", 171_000)),
            "values of other symbols are ignored"
        );
        assert!(w.on_data(&data("600519", 171_000)));
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert_eq!(
            (v.close, v.time.as_str(), v.forming, v.stale, v.state),
            (px(171_000), "10:35", true, false, None)
        );
        assert_eq!(v.change.unwrap().text(), "+10.00 (+0.59%)");
        assert_eq!(w.stale_in(NOW), Some((BAR_END + 600_000_000) as u64 - NOW + 1));

        // Past the deadline the value is stale; a break is shown.
        let late = (BAR_END + 600_000_001) as u64;
        let PriceLine::Value(v) = w.view(Some("600519"), late) else {
            panic!()
        };
        assert!(v.stale);
        assert_eq!(w.stale_in(late), None);
        let mut lunch = data("600519", 171_000);
        lunch.state = MarketState::Break.as_u8();
        lunch.is_final = true;
        w.on_data(&lunch);
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert_eq!((v.state, v.forming), (Some(MarketState::Break.as_u8()), false));

        // The gateway losing the quote service greys nothing by itself but marks the state.
        let unavailable = MarketNotice {
            market: None,
            kind: 2,
            state: 5,
            symbol: String::new(),
            until_us: 0,
            text: "quote unavailable".into(),
        };
        w.on_notice(&unavailable);
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert_eq!(v.state, Some(MarketState::SourceDegraded.as_u8()));
        w.on_notice(&MarketNotice {
            kind: 3,
            state: 0,
            text: "quote available".into(),
            ..unavailable.clone()
        });
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert_eq!(v.state, Some(MarketState::Break.as_u8()));

        // A dropped connection makes the value stale until the next one.
        w.on_disconnected();
        assert_eq!(w.stale_in(NOW), None);
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert!(v.stale);
        w.on_data(&data("600519", 171_100));
        let PriceLine::Value(v) = w.view(Some("600519"), NOW) else {
            panic!()
        };
        assert!(!v.stale);

        // Refusals and failed requests of a symbol without a value.
        let mut w = subscribed("600000");
        let item = MarketItem::new(Market::CnA, "600000");
        w.on_result(&SubscribeResponse {
            request_id: 1,
            status: 0,
            active: vec![],
            rejected: vec![RejectedItem {
                item: item.clone(),
                reason: 1,
            }],
        });
        assert_eq!(w.view(Some("600000"), NOW), PriceLine::Refused(1));
        w.on_result(&SubscribeResponse {
            request_id: 2,
            status: 0,
            active: vec![item.clone()],
            rejected: vec![],
        });
        assert_eq!(w.view(Some("600000"), NOW), PriceLine::Waiting);
        w.on_notice(&MarketNotice {
            market: Some(Market::CnA),
            kind: 4,
            state: 0,
            symbol: "600000".into(),
            until_us: 0,
            text: "unknown".into(),
        });
        assert_eq!(
            w.view(Some("600000"), NOW),
            PriceLine::Refused(MarketRejectReason::UnknownSymbol.as_u8())
        );
        let mut w = subscribed("600000");
        w.on_result(&SubscribeResponse {
            request_id: 3,
            status: 4004,
            active: vec![],
            rejected: vec![],
        });
        assert_eq!(w.view(Some("600000"), NOW), PriceLine::Failed(4004));
        let mut w = subscribed("600000");
        w.on_notice(&unavailable);
        assert_eq!(w.view(Some("600000"), NOW), PriceLine::Unavailable);
        // Notices of another market change nothing.
        let mut w = subscribed("600000");
        w.on_notice(&MarketNotice {
            market: Some(Market::Fx),
            ..unavailable
        });
        assert_eq!(w.view(Some("600000"), NOW), PriceLine::Waiting);
    }
}
