//! Refusal texts: English, machine readable, `risk: <kind>` followed by `key=value` words
//! separated by one space. Quantities are integers in the market's unit; amounts carry the minor
//! unit of their currency (two places for CNY and USD, none for JPY) without grouping.
//!
//! | Code | Text |
//! |---|---|
//! | 5015 | `risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00` |
//! | 5016 | `risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000` |
//! | 5017 | `risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0` |
//! | 5018 | `risk: not_sellable market=cna symbol=600519 sellable=800 order=1200` |
//! | 5019 | `risk: market_order market=fx side=buy` |
//! | 6000 | `risk engine not ready: baseline pending`, `risk engine not ready: market cna`, `risk engine error: <detail>` |

use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{ccy_minor_dp, Amount, Ccy};

/// A refusal: the code the client sees and its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// Rejection code.
    pub code: RejectCode,
    /// Text.
    pub text: String,
}

impl Refusal {
    /// A refusal of `code` with `text`.
    pub fn new(code: RejectCode, text: impl Into<String>) -> Self {
        Self {
            code,
            text: text.into(),
        }
    }
}

/// An amount in the minor unit of `ccy`, rounded up when it has more places.
pub fn fmt_amount(amount: Amount, ccy: Ccy) -> String {
    let dp = ccy_minor_dp(ccy);
    amount.ceil_to(dp).format_dp(dp)
}

fn side_str(side: Side) -> &'static str {
    match side {
        Side::Buy => "buy",
        Side::Sell => "sell",
    }
}

/// 5015: the order's use would take the pool above its limit.
pub fn day_limit(ccy: Ccy, market: Market, used: Amount, limit: Amount, order: Amount) -> Refusal {
    Refusal::new(
        RejectCode::RiskDayLimit,
        format!(
            "risk: day_limit ccy={ccy} market={market} used={} limit={} order={}",
            fmt_amount(used, ccy),
            fmt_amount(limit, ccy),
            fmt_amount(order, ccy)
        ),
    )
}

/// 5016: a buy would take the position above the upper level.
pub fn above_upper(market: Market, symbol: &str, qty: i64, working: i64, order: i64, upper: i64) -> Refusal {
    Refusal::new(
        RejectCode::RiskAboveUpper,
        format!(
            "risk: above_upper market={market} symbol={symbol} qty={qty} working={working} order={order} upper={upper}"
        ),
    )
}

/// 5017: a sell would take the position below the lower level.
pub fn below_lower(market: Market, symbol: &str, qty: i64, working: i64, order: i64, lower: i64) -> Refusal {
    Refusal::new(
        RejectCode::RiskBelowLower,
        format!(
            "risk: below_lower market={market} symbol={symbol} qty={qty} working={working} order={order} lower={lower}"
        ),
    )
}

/// 5018: a sell above what the market's own rule lets the account sell.
pub fn not_sellable(market: Market, symbol: &str, sellable: i64, order: i64) -> Refusal {
    Refusal::new(
        RejectCode::RiskNotSellable,
        format!("risk: not_sellable market={market} symbol={symbol} sellable={sellable} order={order}"),
    )
}

/// 5019: a market order the market's rules do not accept.
pub fn market_order(market: Market, side: Side) -> Refusal {
    Refusal::new(
        RejectCode::RiskMarketOrder,
        format!("risk: market_order market={market} side={}", side_str(side)),
    )
}

/// 5010: a symbol whose pool currency cannot be told.
pub fn no_pool(market: Market, symbol: &str) -> Refusal {
    Refusal::new(
        RejectCode::RiskRejected,
        format!("risk: no_pool market={market} symbol={symbol}"),
    )
}

/// 6000: no baseline for the current risk day yet.
pub fn baseline_pending() -> Refusal {
    Refusal::new(RejectCode::ServiceNotReady, "risk engine not ready: baseline pending")
}

/// 6000: no baseline positions for `market` yet.
pub fn market_pending(market: Market) -> Refusal {
    Refusal::new(
        RejectCode::ServiceNotReady,
        format!("risk engine not ready: market {market}"),
    )
}

/// 6000: the engine failed (write-ahead log, arithmetic).
pub fn engine_error(detail: &str) -> Refusal {
    Refusal::new(RejectCode::ServiceNotReady, format!("risk engine error: {detail}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    #[test]
    fn texts_follow_the_shared_format() {
        let r = day_limit(Ccy::CNY, Market::CnA, amt("507850"), amt("600000"), amt("850000"));
        assert_eq!(r.code, RejectCode::RiskDayLimit);
        assert_eq!(
            r.text,
            "risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00"
        );
        assert_eq!(
            day_limit(Ccy::JPY, Market::Fx, Amount::ZERO, Amount::ZERO, amt("75125")).text,
            "risk: day_limit ccy=JPY market=fx used=0 limit=0 order=75125"
        );
        assert_eq!(
            above_upper(Market::CnA, "600519", 2300, 300, 800, 3000).text,
            "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000"
        );
        assert_eq!(
            below_lower(Market::Fx, "GBPUSD", 0, 0, 10000, 0).text,
            "risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0"
        );
        assert_eq!(
            not_sellable(Market::CnA, "600519", 800, 1200).text,
            "risk: not_sellable market=cna symbol=600519 sellable=800 order=1200"
        );
        assert_eq!(
            market_order(Market::Fx, Side::Buy).text,
            "risk: market_order market=fx side=buy"
        );
        assert_eq!(baseline_pending().text, "risk engine not ready: baseline pending");
        assert_eq!(market_pending(Market::CnA).text, "risk engine not ready: market cna");
        assert_eq!(engine_error("disk full").code, RejectCode::ServiceNotReady);
        assert_eq!(fmt_amount(amt("0.001"), Ccy::USD), "0.01");
        assert_eq!(fmt_amount(amt("-27850"), Ccy::CNY), "-27850.00");
    }
}
