//! The day's fills of a position track matched against each other, first in, first out, in
//! ExecID order, whatever the track held at the open ([`IntradayFigures`]): what a day trader made
//! with the day's round trips, and the one-sided rest of the day's fills.
//!
//! A fill first takes the unmatched fills of the opposite side, oldest first; what is left of it
//! joins the unmatched fills of its own side. The unmatched fills are therefore always of one side.
//! Each part of a fill takes its share of the fill's notional (`px × qty`, gross of fee and tax),
//! the last part what is left of it, so the round-trip and unmatched notionals of each side add up
//! exactly to the day's buy and sell totals.
//!
//! The figures are computed when read from the fills the book keeps for its day
//! ([`ClassBook::day_fills`]); a late fill that rebuilds the day therefore changes them like every
//! other figure of the day. A book that no longer keeps every fill of its day has none.

use std::collections::VecDeque;

use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, IntradayFigures, Qty};

use super::book::ClassBook;
use super::Fill;

/// The day's fills of `book` matched against each other; `None` when the book does not keep every
/// fill of its day ([`ClassBook::can_replay`]).
pub fn intraday(book: &ClassBook) -> Option<IntradayFigures> {
    book.can_replay().then(|| match_fills(&book.day_fills))
}

/// The unmatched part of one fill.
struct Unmatched {
    /// Shares left
    qty: Qty,
    /// Notional of the shares left
    amount: Amount,
    /// Notional of one share
    unit: Amount,
}

impl Unmatched {
    /// Takes `qty` shares off, returning their notional: the share at the unit price, or all that
    /// is left with the last share.
    fn take(&mut self, qty: Qty) -> Amount {
        let amount = if qty == self.qty {
            self.amount
        } else {
            self.unit.saturating_mul_qty(qty)
        };
        self.qty -= qty;
        self.amount -= amount;
        amount
    }
}

/// `fills`, in ExecID order, matched against each other first in, first out.
pub fn match_fills(fills: &[Fill]) -> IntradayFigures {
    let mut f = IntradayFigures::default();
    let mut open: VecDeque<Unmatched> = VecDeque::new();
    let mut open_side = Side::Buy;
    for fill in fills {
        let mut part = Unmatched {
            qty: fill.qty,
            amount: fill.amount,
            unit: Amount::per_unit(&fill.px),
        };
        if fill.side != open_side {
            while part.qty > 0 {
                let Some(oldest) = open.front_mut() else {
                    break;
                };
                let qty = part.qty.min(oldest.qty);
                let (theirs, ours) = (oldest.take(qty), part.take(qty));
                let (buy, sell) = if fill.side == Side::Sell {
                    (theirs, ours)
                } else {
                    (ours, theirs)
                };
                f.round_qty += qty;
                f.round_buy_amt += buy;
                f.round_sell_amt += sell;
                if oldest.qty == 0 {
                    open.pop_front();
                }
            }
        }
        if part.qty > 0 {
            open_side = fill.side;
            open.push_back(part);
        }
    }
    let sign: Qty = if open_side == Side::Sell { -1 } else { 1 };
    for u in &open {
        f.open_qty += sign * u.qty;
        f.open_cost += if sign < 0 { -u.amount } else { u.amount };
    }
    f
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kunlun_common::market::{Market, Price};
    use kunlun_common::position::{Ccy, ChargeSource, Charges, PositionKey, SymbolKey, TradeClass};

    use super::*;
    use crate::engine::FillSource;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn fill(seq: u64, side: Side, qty: Qty, px: &str) -> Fill {
        let px: Price = px.parse().unwrap();
        Fill {
            exec_id: Arc::from(format!("A20261111{seq:010}")),
            exec_seq: seq,
            trading_day: 20261111,
            order_id: seq,
            key: PositionKey::new(
                "A0010000004".parse().unwrap(),
                SymbolKey::new(Market::CnA, "300433"),
                TradeClass::Cash,
            ),
            ccy: Ccy::CNY,
            side,
            qty,
            amount: Amount::of(&px, qty).unwrap(),
            px,
            ch: Charges::new(amt("5"), Amount::ZERO),
            ch_source: ChargeSource::Config,
            transact_time_us: 0,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        }
    }

    fn figures(round: (Qty, &str, &str), open: (Qty, &str)) -> IntradayFigures {
        IntradayFigures {
            round_qty: round.0,
            round_buy_amt: amt(round.1),
            round_sell_amt: amt(round.2),
            open_qty: open.0,
            open_cost: amt(open.1),
        }
    }

    /// The round trips and the unmatched rest add up to the day's trading figure at any mark.
    fn adds_up(fills: &[Fill], f: &IntradayFigures) {
        let total = |side: Side| -> (Qty, Amount) {
            fills
                .iter()
                .filter(|x| x.side == side)
                .fold((0, Amount::ZERO), |(q, a), x| (q + x.qty, a + x.amount))
        };
        let ((b, ab), (s, as_)) = (total(Side::Buy), total(Side::Sell));
        for m in ["0", "9.99", "28.74", "1700"] {
            let m = amt(m);
            assert_eq!(
                f.realized() + f.unrealized_at(m),
                as_ - ab + m.saturating_mul_qty(b - s),
                "at {m}"
            );
        }
        assert_eq!(f.open_qty, b - s);
    }

    #[test]
    fn one_sided_days_have_no_round_trip() {
        // A0010000004 on 2026-11-11: 600 sold at 28.62, nothing bought.
        let fills = [fill(1, Side::Sell, 600, "28.62")];
        let f = match_fills(&fills);
        assert_eq!(f, figures((0, "0", "0"), (-600, "-17172")));
        assert_eq!(
            (f.realized(), f.unrealized_at(amt("28.74"))),
            (Amount::ZERO, amt("-72"))
        );
        adds_up(&fills, &f);
        let fills = [fill(1, Side::Buy, 100, "13"), fill(2, Side::Buy, 200, "14")];
        let f = match_fills(&fills);
        assert_eq!(f, figures((0, "0", "0"), (300, "4100")));
        adds_up(&fills, &f);
        assert_eq!(match_fills(&[]), IntradayFigures::default());
    }

    #[test]
    fn sells_take_the_oldest_buys_first() {
        // 100 at 10 and 100 at 12 bought, then 100 sold at 11: the round trip is the buy at 10.
        let fills = [
            fill(1, Side::Buy, 100, "10"),
            fill(2, Side::Buy, 100, "12"),
            fill(3, Side::Sell, 100, "11"),
        ];
        let f = match_fills(&fills);
        assert_eq!(f, figures((100, "1000", "1100"), (100, "1200")));
        assert_eq!((f.realized(), f.unrealized_at(amt("15"))), (amt("100"), amt("300")));
        adds_up(&fills, &f);
        // A sell larger than the open buys reverses the day: what is left of it is unmatched.
        let fills = [
            fill(1, Side::Buy, 100, "10"),
            fill(2, Side::Sell, 250, "11"),
            fill(3, Side::Buy, 50, "10.5"),
        ];
        let f = match_fills(&fills);
        assert_eq!(f, figures((150, "1525", "1650"), (-100, "-1100")));
        adds_up(&fills, &f);
    }

    #[test]
    fn a_partial_take_keeps_the_rest_of_the_fill_exactly() {
        // Prices with odd cents: each part takes its share, the last one what is left.
        let fills = [
            fill(1, Side::Sell, 7, "3.337"),
            fill(2, Side::Buy, 3, "3.331"),
            fill(3, Side::Buy, 1, "3.333"),
            fill(4, Side::Sell, 2, "3.339"),
            fill(5, Side::Buy, 9, "3.329"),
        ];
        let f = match_fills(&fills);
        assert_eq!((f.round_qty, f.open_qty), (9, 4));
        adds_up(&fills, &f);
        let sold: Amount = fills.iter().filter(|x| x.side == Side::Sell).map(|x| x.amount).sum();
        assert_eq!(f.round_sell_amt, sold, "every sell was matched");
    }

    #[test]
    fn a_book_without_every_fill_has_none() {
        let mut book = ClassBook::new(20261111);
        assert_eq!(intraday(&book), Some(IntradayFigures::default()));
        book.day_fills.push(fill(1, Side::Buy, 100, "10"));
        book.fills = 1;
        assert_eq!(intraday(&book), Some(figures((0, "0", "0"), (100, "1000"))));
        book.fills = 2;
        assert_eq!(intraday(&book), None);
    }
}
