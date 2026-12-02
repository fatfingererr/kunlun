//! The summary line of an order, `side instrument quantity unit @ price currency`
//! (`买入 贵州茅台 (600519) 3 @ 1457.00 CNY`): the replace and cancel panels name their target with
//! it, the notifications the order a notice concerns. The instrument is `名称 (代码)` with the name
//! the instrument master gives, the code alone without one (`买入 600519 3 @ 1457.00 CNY`). A partly
//! filled order shows its quantity as `filled/ordered`; an order without a limit price has no
//! `@ price` part. A-shares are counted in lots (1 lot = 100 shares, shown as a bare number) and
//! priced in CNY with two decimals, FX pairs in the base and quote currency.

use kunlun_client::{instrument_label, Describe, Lang, Market};

use super::price_in;
use crate::model::input::{symbol_hint, SymbolHint};
use crate::model::lots::{is_cna, qty_text};
use crate::model::orders::OrderBrief;

/// Currency of A-share prices.
const CNY: &str = "CNY";

/// Unit of an order's quantity and currency of its price: no unit (lots) and CNY for A-shares,
/// the base and quote currency for FX; empty when the market is unknown.
pub(crate) fn units(o: &OrderBrief) -> (String, String) {
    match (o.market, symbol_hint(&o.symbol)) {
        (Some(Market::CnA), _) | (None, SymbolHint::CnA(_)) => (String::new(), CNY.to_string()),
        (Some(Market::Fx) | None, SymbolHint::Fx(pair)) => {
            let (base, quote) = pair.split_once('/').unwrap_or((pair.as_str(), ""));
            (base.to_string(), quote.to_string())
        }
        _ => (String::new(), String::new()),
    }
}

/// `value unit`, or the value alone when the unit is unknown.
pub(crate) fn with_unit(value: impl std::fmt::Display, unit: &str) -> String {
    if unit.is_empty() {
        value.to_string()
    } else {
        format!("{value} {unit}")
    }
}

/// A quantity of the order in its unit's numbers: lots for A-shares, as is otherwise.
pub(crate) fn amount(o: &OrderBrief, shares: u64) -> String {
    qty_text(is_cna(o.market, &o.symbol), shares)
}

/// The summary after the side: `instrument quantity unit @ price currency`.
pub(crate) fn terms(o: &OrderBrief) -> String {
    let (unit, currency) = units(o);
    let qty = if o.cum_qty > 0 && o.cum_qty < o.qty {
        format!("{}/{}", amount(o, o.cum_qty), amount(o, o.qty))
    } else {
        amount(o, o.qty)
    };
    let mut out = format!(
        "{} {}",
        instrument_label(&o.symbol, o.name.as_deref()),
        with_unit(qty, &unit)
    );
    if o.price.is_some() {
        out.push_str(&format!(
            " @ {}",
            with_unit(price_in(o.price, is_cna(o.market, &o.symbol)), &currency)
        ));
    }
    out
}

/// The whole summary: the side in `lang` (`—` when unknown), then [`terms`].
pub(crate) fn text(lang: Lang, o: &OrderBrief) -> String {
    format!("{} {}", o.side.map_or("—", |s| s.describe(lang)), terms(o))
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Price, Side};

    use super::*;

    fn brief(market: Option<Market>, symbol: &str) -> OrderBrief {
        OrderBrief {
            market,
            symbol: symbol.into(),
            name: None,
            side: None,
            price: None,
            qty: 0,
            cum_qty: 0,
        }
    }

    #[test]
    fn units_follow_the_market() {
        assert_eq!(
            units(&brief(Some(Market::CnA), "600519")),
            (String::new(), "CNY".to_string())
        );
        assert_eq!(units(&brief(None, "000001")), (String::new(), "CNY".to_string()));
        assert_eq!(
            units(&brief(Some(Market::Fx), "EURUSD")),
            ("EUR".to_string(), "USD".to_string())
        );
        assert_eq!(units(&brief(Some(Market::CnA), "600519")).0, "");
        assert_eq!(units(&brief(None, "ABCDEF")), (String::new(), String::new()));
        assert_eq!(with_unit(400, "股"), "400 股");
        assert_eq!(with_unit("1.5", ""), "1.5");
        // A-share quantities in lots, FX quantities as they are.
        let cna = brief(Some(Market::CnA), "600519");
        assert_eq!(with_unit(amount(&cna, 150), &units(&cna).0), "1.5");
        let fx = brief(Some(Market::Fx), "EURUSD");
        assert_eq!(with_unit(amount(&fx, 100_000), &units(&fx).0), "100000 EUR");
    }

    #[test]
    fn the_summary_names_side_symbol_quantity_and_price() {
        let buy = OrderBrief {
            side: Some(Side::Buy),
            price: Price::new(145_700, 2),
            qty: 300,
            ..brief(Some(Market::CnA), "600519")
        };
        assert_eq!(text(Lang::ZhCn, &buy), "买入 600519 3 @ 1457.00 CNY");
        assert_eq!(text(Lang::En, &buy), "Buy 600519 3 @ 1457.00 CNY");
        // A-share prices with two decimals; a partly filled order shows filled/ordered.
        let partly = OrderBrief {
            price: Price::new(14_570, 1),
            cum_qty: 100,
            ..buy.clone()
        };
        assert_eq!(terms(&partly), "600519 1/3 @ 1457.00 CNY");
        // FX in the base and quote currency; a market order has no price part.
        let fx = OrderBrief {
            side: Some(Side::Sell),
            price: Price::new(108_345, 5),
            qty: 1_000,
            ..brief(Some(Market::Fx), "EURUSD")
        };
        assert_eq!(text(Lang::En, &fx), "Sell EURUSD 1000 EUR @ 1.08345 USD");
        let market = OrderBrief {
            price: None,
            qty: 13,
            ..fx
        };
        assert_eq!(text(Lang::ZhCn, &market), "卖出 EURUSD 13 EUR");
        assert_eq!(
            text(
                Lang::En,
                &OrderBrief {
                    qty: 200,
                    ..brief(None, "600000")
                }
            ),
            "— 600000 2"
        );
        // With the name the instrument master gives: `名称 (代码)`, the name as it is.
        let named = OrderBrief {
            name: Some("贵州茅台".into()),
            ..buy.clone()
        };
        assert_eq!(text(Lang::ZhCn, &named), "买入 贵州茅台 (600519) 3 @ 1457.00 CNY");
        assert_eq!(
            terms(&OrderBrief {
                name: Some("万  科Ａ".into()),
                ..brief(Some(Market::CnA), "000002")
            }),
            "万  科Ａ (000002) 0"
        );
    }
}
