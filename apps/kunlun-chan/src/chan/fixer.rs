//! The format of an order: what the exchange takes, made of what was asked. Quantities go down to a
//! whole lot of 100 shares and prices go to the 0.01 tick. Nothing else is judged here: whether a
//! price is sensible, affordable or inside the limits is the server's to answer.

use kunlun_client::{Price, Side};

use super::decision::PriceSpec;

/// Shares in a lot.
pub const LOT: u64 = 100;

/// What was changed to make an order take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Note {
    /// The quantity was rounded down to whole lots
    Lots,
    /// The price was rounded to 0.01
    Cent,
}

/// An order's quantity and price after the fixing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fixed {
    /// Shares; 0 when nothing is left to send
    pub qty: u64,
    /// The limit price; `None` for a market order
    pub price: Option<Price>,
    /// What was changed
    pub notes: Vec<Note>,
}

/// `p` rounded half up to 0.01 with two decimals; `None` when it is not positive or does not fit.
pub fn round_to_cent(p: Price) -> Option<Price> {
    if p.mantissa <= 0 {
        return None;
    }
    let mantissa = if p.scale <= 2 {
        i128::from(p.mantissa).checked_mul(10i128.checked_pow(u32::from(2 - p.scale))?)?
    } else {
        let f = 10i128.checked_pow(u32::from(p.scale - 2))?;
        (i128::from(p.mantissa) + f / 2) / f
    };
    if mantissa <= 0 {
        return None;
    }
    Price::new(i64::try_from(mantissa).ok()?, 2)
}

/// Fixes an order of `qty_req` shares at `price`. A buy goes down to whole lots. A sell does too,
/// except that the whole of what may be sold today goes out as it is (`sellable_today`), odd lot
/// and all.
pub fn fix(side: Side, qty_req: u64, price: &PriceSpec, sellable_today: Option<u64>) -> Fixed {
    let mut notes = Vec::new();
    let whole_sale = side == Side::Sell && sellable_today == Some(qty_req);
    let qty = if whole_sale { qty_req } else { qty_req / LOT * LOT };
    if qty != qty_req {
        notes.push(Note::Lots);
    }
    let price = match price {
        PriceSpec::Market => None,
        PriceSpec::Limit(p) => {
            let fixed = round_to_cent(*p);
            if fixed.is_some_and(|f| !f.eq_value(p)) {
                notes.push(Note::Cent);
            }
            fixed
        }
    };
    Fixed { qty, price, notes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_trading_app::model::input::on_cna_tick;

    fn px(text: &str) -> Price {
        text.parse().unwrap()
    }

    #[test]
    fn fixer_rounds_buys_down_to_lots_and_allows_the_full_odd_lot_sell() {
        let market = PriceSpec::Market;
        let cases = [
            (Side::Buy, 250, None, 200, vec![Note::Lots]),
            (Side::Buy, 200, None, 200, vec![]),
            (Side::Buy, 99, None, 0, vec![Note::Lots]),
            (Side::Buy, 0, None, 0, vec![]),
            // A buy is never whole-sold, whatever the sellable quantity says.
            (Side::Buy, 250, Some(250), 200, vec![Note::Lots]),
            (Side::Sell, 250, None, 200, vec![Note::Lots]),
            (Side::Sell, 250, Some(300), 200, vec![Note::Lots]),
            // The whole of what may be sold goes out, odd lot included.
            (Side::Sell, 250, Some(250), 250, vec![]),
            (Side::Sell, 50, Some(50), 50, vec![]),
            (Side::Sell, 50, Some(150), 0, vec![Note::Lots]),
            (Side::Sell, 300, Some(300), 300, vec![]),
        ];
        for (side, req, sellable, qty, notes) in cases {
            let fixed = fix(side, req, &market, sellable);
            assert_eq!(
                (fixed.qty, fixed.notes.clone()),
                (qty, notes),
                "{side:?} {req} {sellable:?}"
            );
            assert_eq!(fixed.price, None);
        }
    }

    #[test]
    fn fixer_rounds_prices_half_up_to_the_cent_and_the_result_is_on_the_tick() {
        let cases = [
            ("1523.10", "1523.10", false),
            ("1523.1", "1523.10", false),
            ("1523", "1523.00", false),
            ("1523.104", "1523.10", true),
            ("1523.105", "1523.11", true),
            ("1523.109", "1523.11", true),
            ("0.004", "0.00", true),
            ("11.345", "11.35", true),
        ];
        for (given, want, changed) in cases {
            let fixed = fix(Side::Buy, 100, &PriceSpec::Limit(px(given)), None);
            if want == "0.00" {
                assert_eq!(fixed.price, None, "a price that rounds to zero is no price");
                continue;
            }
            let price = fixed.price.expect("a price");
            assert_eq!(price.to_string(), want, "{given}");
            assert_eq!(price.scale, 2);
            assert!(on_cna_tick(&price), "{given} is on the tick");
            assert_eq!(fixed.notes.contains(&Note::Cent), changed, "{given}");
        }
        assert_eq!(round_to_cent(px("-1")), None);
        assert_eq!(round_to_cent(px("0")), None);
        assert_eq!(round_to_cent(Price::new(15_231_049, 4).unwrap()), Some(px("1523.10")));
        assert_eq!(round_to_cent(Price::new(15_231_050, 4).unwrap()), Some(px("1523.11")));
    }
}
