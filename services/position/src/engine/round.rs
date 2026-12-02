//! Rounds of a position track and their liquidation cost (LC).
//!
//! A round runs from the fill or lot that opens a position from flat to the close that brings the
//! position back to flat. Its established cost (EC) is the FIFO average cost of the lots still open
//! ([`super::calc::avg_cost`]); its liquidation cost is the average price of the round's closes,
//! net of their fee and tax ([`Leg::cost`]):
//!
//! ```text
//! long round  (closed by sells): LC = (amt − fee − tax) ÷ qty
//! short round (closed by buys) : LC = (amt + fee + tax) ÷ qty
//! truncated toward zero to price_scale + 4 places, like the average cost
//! ```
//!
//! | Event | Effect on the round |
//! |---|---|
//! | a fill closes lots | its closing part (quantity, price × quantity, the closing fee and tax of [`FillEffect::close_ch`]) enters the LC leg |
//! | the lots are empty after the closing part | the round ends: [`Round::ended_today`] takes its side and LC leg, the LC leg and `since_day` are cleared |
//! | a fill opens a lot while no round runs | a round starts on the book's day, on the side of the lot |
//! | a close at an explicit amount ([`Round::close_at`]) | the quantity, amount, fee, and tax enter the LC leg; the round ends when the lots are empty |
//! | lots booked without a fill while flat ([`Round::start_from_flat`]) | a round starts on the given day; the lots never enter the LC leg |
//! | rollover ([`Round::end_day`]) | `ended_today` is cleared; a running round carries on with its `since_day` and LC leg |
//!
//! A fill that crosses zero closes the round with its closing part and starts the next round with
//! the rest. `since_day = 0` marks a position held before tracking started: its LC counts the
//! closes from then on. Only the order of the closes and opens decides when a round ends, so a
//! track's round is rebuilt together with its lots whenever its fills are replayed in ExecID order.

use kunlun_common::market::Price;
use kunlun_common::position::{Amount, Charges, Qty, RoundCosts};

use super::calc::AVG_EXTRA_PLACES;
use super::fifo::FillEffect;
use super::Fill;

/// Sign of a quantity as a round side: `1` long, `-1` short, `0` flat.
pub fn side_of(qty: Qty) -> i8 {
    match qty.signum() {
        1 => 1,
        -1 => -1,
        _ => 0,
    }
}

/// Closes of a round: quantity, notional, fee, and tax.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Leg {
    /// Quantity closed (positive).
    pub qty: Qty,
    /// Notional of the closes without charges (positive): Σ price × quantity.
    pub amt: Amount,
    /// Fee of the closes.
    pub fee: Amount,
    /// Tax of the closes.
    pub tax: Amount,
}

impl Leg {
    /// Whether nothing was closed.
    pub const fn is_empty(&self) -> bool {
        self.qty == 0
    }

    fn add(&mut self, qty: Qty, amt: Amount, ch: Charges) {
        self.qty = self.qty.saturating_add(qty);
        self.amt += amt;
        self.fee += ch.fee;
        self.tax += ch.tax;
    }

    /// Amount of the closes net of their fee and tax, for a round on `side`: a long round receives
    /// the notional less the charges, a short round pays the notional plus the charges.
    pub fn net(&self, side: i8) -> Amount {
        if side < 0 {
            self.amt + self.fee + self.tax
        } else {
            self.amt - self.fee - self.tax
        }
    }

    /// Liquidation cost of a round on `side`: [`Leg::net`] ÷ quantity, truncated toward zero to
    /// `price_scale + 4` places; `None` without closes.
    pub fn cost(&self, side: i8, price_scale: u8) -> Option<Price> {
        self.net(side)
            .per_qty_trunc(self.qty, price_scale.saturating_add(AVG_EXTRA_PLACES))
    }

    /// Average closing price without charges, notional ÷ quantity, truncated toward zero to
    /// `price_scale + 4` places; `None` without closes.
    pub fn avg_px(&self, price_scale: u8) -> Option<Price> {
        self.amt
            .per_qty_trunc(self.qty, price_scale.saturating_add(AVG_EXTRA_PLACES))
    }
}

/// The round of one position track.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// Trading day the running round started; `0` for a position held before tracking started,
    /// and while no round runs.
    pub since_day: u32,
    /// Side of the running round's position: `1` long, `-1` short; `0` while flat.
    pub side: i8,
    /// Closes of the running round; empty while no round runs.
    pub lc: Leg,
    /// Side and closes of the last round that ended on the book's current trading day.
    pub ended_today: Option<(i8, Leg)>,
}

impl Round {
    /// The round of a position of `qty` whose start is unknown: a round with `since_day = 0` and
    /// no closes on the position's side, or no round for a flat position.
    pub fn of_position(qty: Qty) -> Round {
        Round {
            side: side_of(qty),
            ..Round::default()
        }
    }

    /// Whether a round runs (the position is not flat).
    pub const fn is_running(&self) -> bool {
        self.side != 0
    }

    /// Book the FIFO effect of `fill` on trading day `day`: its closing part enters the LC leg at
    /// the fill price with the effect's closing charges, the round ends when `empty_after_close`
    /// (the lots are empty after the closing part), and a lot opened while no round runs starts
    /// one on `day`.
    pub fn on_fill(&mut self, fill: &Fill, effect: &FillEffect, empty_after_close: bool, day: u32) {
        let closed = effect.closed_qty();
        if closed > 0 {
            let amt = Amount::per_unit(&fill.px).saturating_mul_qty(closed);
            self.close_at(side_of(-fill.sign()), closed, amt, effect.close_ch, empty_after_close);
        }
        if let Some(lot) = &effect.opened {
            self.start_from_flat(day, side_of(lot.qty));
        }
    }

    /// Close `qty` (positive) of a position on `side` at the notional `amt` with the charges `ch`;
    /// the round ends when `flat_after`. A close while no round runs closes a position held before
    /// tracking started: the round runs on `side` from day `0`.
    pub fn close_at(&mut self, side: i8, qty: Qty, amt: Amount, ch: Charges, flat_after: bool) {
        if qty <= 0 {
            return;
        }
        if !self.is_running() {
            *self = Round {
                side,
                ended_today: self.ended_today,
                ..Round::default()
            };
        }
        self.lc.add(qty, amt, ch);
        if flat_after {
            self.ended_today = Some((self.side, std::mem::take(&mut self.lc)));
            self.since_day = 0;
            self.side = 0;
        }
    }

    /// Start a round on `side` from trading day `day` when none runs (lots booked from flat
    /// without a fill); a running round is left as it is.
    pub fn start_from_flat(&mut self, day: u32, side: i8) {
        if !self.is_running() && side != 0 {
            self.since_day = day;
            self.side = side;
        }
    }

    /// Start the next trading day: the round that ended on the day is forgotten, a running round
    /// carries on.
    pub fn end_day(&mut self) {
        self.ended_today = None;
    }

    /// Liquidation cost of the running round ([`Leg::cost`]); `None` while it has no closes or no
    /// round runs.
    pub fn lc(&self, price_scale: u8) -> Option<Price> {
        self.lc.cost(self.side, price_scale)
    }

    /// Liquidation cost of the last round that ended on the book's current day; `None` when none
    /// did.
    pub fn ended_lc(&self, price_scale: u8) -> Option<Price> {
        self.ended_today
            .as_ref()
            .and_then(|(side, leg)| leg.cost(*side, price_scale))
    }

    /// The round as clients and kunlun-data see it ([`RoundCosts`]), liquidation costs at
    /// `price_scale + 4` places; `None` when no round runs and none ended on the book's day.
    pub fn costs(&self, price_scale: u8) -> Option<RoundCosts> {
        if !self.is_running() && self.ended_today.is_none() {
            return None;
        }
        Some(RoundCosts {
            since_day: self.since_day,
            lc: self.lc(price_scale),
            lc_qty: self.lc.qty,
            lc_amt: self.lc.amt,
            lc_fee: self.lc.fee,
            lc_tax: self.lc.tax,
            ended_lc: self.ended_lc(price_scale),
            ended_qty: self.ended_today.map_or(0, |(_, leg)| leg.qty),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kunlun_common::market::Market;
    use kunlun_common::order_types::Side;
    use kunlun_common::position::{Ccy, ChargeSource, PositionKey, SymbolKey, TradeClass};

    use super::*;
    use crate::engine::book::ClassBook;
    use crate::engine::FillSource;

    const DAY: u32 = 20261030;
    /// Price scale of the A-share used here: averages carry six places.
    const SCALE: u8 = 2;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn fill(seq: u64, side: Side, qty: Qty, price: &str, fee: &str, tax: &str) -> Fill {
        let p = px(price);
        Fill {
            exec_id: Arc::from(format!("A{DAY}{seq:010}")),
            exec_seq: seq,
            trading_day: DAY,
            order_id: seq,
            key: PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::CnA, "600000"),
                TradeClass::Cash,
            ),
            ccy: Ccy::CNY,
            side,
            qty,
            amount: Amount::of(&p, qty).unwrap(),
            px: p,
            ch: Charges::new(amt(fee), amt(tax)),
            ch_source: ChargeSource::Report,
            transact_time_us: 0,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        }
    }

    /// A book on `DAY` with `fills` applied in order (fee and tax in fen).
    fn book_of(fills: &[Fill]) -> ClassBook {
        let mut b = ClassBook::new(DAY);
        for f in fills {
            b.apply_fill(f, 2);
        }
        b
    }

    fn leg(qty: Qty, notional: &str, fee: &str, tax: &str) -> Leg {
        Leg {
            qty,
            amt: amt(notional),
            fee: amt(fee),
            tax: amt(tax),
        }
    }

    #[test]
    fn a_long_round_through_a_flip() {
        // (fill, EC, LC) after each step; EC is the FIFO average cost of the open lots.
        let steps = [
            (fill(1, Side::Buy, 1000, "10", "0", "0"), Some("10.000000"), None),
            (fill(2, Side::Buy, 1000, "12", "0", "0"), Some("11.000000"), None),
            (
                fill(3, Side::Sell, 500, "13", "0", "0"),
                Some("11.333333"),
                Some("13.000000"),
            ),
            (
                fill(4, Side::Buy, 500, "11", "0", "0"),
                Some("11.250000"),
                Some("13.000000"),
            ),
            (fill(5, Side::Sell, 2500, "14", "0", "0"), Some("14.000000"), None),
        ];
        // FIFO lots after each step.
        let lots: [&[(Qty, &str)]; 5] = [
            &[(1000, "10")],
            &[(1000, "10"), (1000, "12")],
            &[(500, "10"), (1000, "12")],
            &[(500, "10"), (1000, "12"), (500, "11")],
            &[(-500, "14")],
        ];
        let mut b = ClassBook::new(DAY);
        for (i, (f, ec, lc)) in steps.iter().enumerate() {
            b.apply_fill(f, 2);
            let got: Vec<(Qty, Price)> = b.lots.iter().map(|l| (l.qty, l.px)).collect();
            assert_eq!(
                got,
                lots[i].iter().map(|(q, p)| (*q, px(p))).collect::<Vec<_>>(),
                "lots after step {}",
                i + 1
            );
            assert_eq!(b.avg_cost(SCALE), ec.map(px), "EC after step {}", i + 1);
            assert_eq!(b.round.lc(SCALE), lc.map(px), "LC after step {}", i + 1);
        }
        // The flip closes 2,000 @ 14: the round ends with (500 × 13 + 2,000 × 14) ÷ 2,500.
        assert_eq!(b.round.ended_today, Some((1, leg(2500, "34500", "0", "0"))));
        assert_eq!(b.round.ended_lc(SCALE), Some(px("13.800000")));
        // The opening rest starts a short round on the day, with 500 @ 14 as its only lot.
        assert_eq!((b.round.since_day, b.round.side, b.round.lc), (DAY, -1, Leg::default()));
        assert_eq!(b.round.ended_today.unwrap().1.avg_px(SCALE), Some(px("13.800000")));
    }

    #[test]
    fn closes_are_net_of_fee_and_tax() {
        let b = book_of(&[
            fill(1, Side::Buy, 1000, "10", "0", "0"),
            fill(2, Side::Sell, 500, "13", "1.63", "3.25"),
        ]);
        assert_eq!(b.round.lc, leg(500, "6500", "1.63", "3.25"));
        // (6,500 − 1.63 − 3.25) ÷ 500; without charges the closes average 13.
        assert_eq!(b.round.lc(SCALE), Some(px("12.990240")));
        assert_eq!(b.round.lc.avg_px(SCALE), Some(px("13.000000")));
        assert_eq!((b.round.since_day, b.round.side, b.round.ended_today), (DAY, 1, None));
    }

    #[test]
    fn a_flip_splits_its_charges_between_the_two_rounds() {
        // Sell 3,000 against 1,000 long with fee 3.33 and tax 1.00: the closing third carries
        // floor(3.33 / 3) = 1.11 and floor(1.00 / 3) = 0.33, the opening rest the remainder.
        let flip = fill(2, Side::Sell, 3000, "13", "3.33", "1.00");
        let b = book_of(&[fill(1, Side::Buy, 1000, "10", "0", "0"), flip.clone()]);
        assert_eq!(b.round.ended_today, Some((1, leg(1000, "13000", "1.11", "0.33"))));
        assert_eq!(b.round.ended_lc(SCALE), Some(px("12.998560")));
        let rest = b.lots.front().unwrap();
        assert_eq!((rest.qty, rest.ch), (-2000, Charges::new(amt("2.22"), amt("0.67"))));
        // No minor unit is lost: the ended round and the new lot share the fill's charges.
        let (_, ended) = b.round.ended_today.unwrap();
        assert_eq!(Charges::new(ended.fee, ended.tax) + rest.ch, flip.ch);
        assert_eq!((b.round.since_day, b.round.side, b.round.lc), (DAY, -1, Leg::default()));
    }

    #[test]
    fn short_rounds_add_the_charges_of_the_covers() {
        let mut b = book_of(&[fill(1, Side::Sell, 1000, "20", "2.00", "1.00")]);
        assert_eq!((b.round.since_day, b.round.side), (DAY, -1));
        b.apply_fill(&fill(2, Side::Buy, 400, "18", "0.72", "0.36"), 2);
        // (7,200 + 0.72 + 0.36) ÷ 400
        assert_eq!(b.round.lc(SCALE), Some(px("18.002700")));
        b.apply_fill(&fill(3, Side::Buy, 600, "19", "1.14", "0.57"), 2);
        // (7,200 + 11,400 + 1.86 + 0.93) ÷ 1,000
        assert_eq!(b.round.ended_today, Some((-1, leg(1000, "18600", "1.86", "0.93"))));
        assert_eq!(b.round.ended_lc(SCALE), Some(px("18.602790")));
        assert!(!b.round.is_running());
        assert_eq!(b.qty(), 0);
    }

    #[test]
    fn a_close_to_exactly_zero_ends_the_round() {
        let mut b = book_of(&[
            fill(1, Side::Buy, 1000, "10", "0", "0"),
            fill(2, Side::Sell, 600, "12", "0", "0"),
        ]);
        b.apply_fill(&fill(3, Side::Sell, 400, "13", "0", "0"), 2);
        assert_eq!(
            b.round,
            Round {
                ended_today: Some((1, leg(1000, "12400", "0", "0"))),
                ..Round::default()
            }
        );
        assert_eq!(
            (b.round.lc(SCALE), b.round.ended_lc(SCALE)),
            (None, Some(px("12.400000")))
        );
        // A later open starts the next round; the ended one stays until the rollover.
        b.apply_fill(&fill(4, Side::Buy, 100, "11", "0", "0"), 2);
        assert_eq!(
            (b.round.since_day, b.round.side, b.round.ended_lc(SCALE)),
            (DAY, 1, Some(px("12.400000")))
        );
        // A second round ending the same day replaces the first.
        b.apply_fill(&fill(5, Side::Sell, 100, "15", "0", "0"), 2);
        assert_eq!(b.round.ended_today, Some((1, leg(100, "1500", "0", "0"))));
    }

    #[test]
    fn the_rollover_clears_the_ended_round_and_keeps_the_running_one() {
        let mut flat = book_of(&[
            fill(1, Side::Buy, 1000, "10", "0", "0"),
            fill(2, Side::Sell, 1000, "12", "0", "0"),
        ]);
        flat.roll(DAY + 1);
        assert_eq!(
            (flat.round.clone(), flat.round_open.clone()),
            (Round::default(), Round::default())
        );

        let mut held = book_of(&[
            fill(1, Side::Buy, 1000, "10", "0", "0"),
            fill(2, Side::Sell, 1000, "12", "0", "0"),
            fill(3, Side::Buy, 800, "11", "0", "0"),
            fill(4, Side::Sell, 300, "12.5", "0.38", "0.19"),
        ]);
        held.roll(DAY + 1);
        let expected = Round {
            since_day: DAY,
            side: 1,
            lc: leg(300, "3750", "0.38", "0.19"),
            ended_today: None,
        };
        assert_eq!((&held.round, &held.round_open), (&expected, &expected));
        // Closes on the next day add to the same round until it ends.
        let next = |seq: u64, qty: Qty| Fill {
            trading_day: DAY + 1,
            ..fill(seq, Side::Sell, qty, "13", "0", "0")
        };
        held.apply_fill(&next(5, 200), 2);
        assert_eq!(
            (held.round.since_day, held.round.lc, held.round.ended_today),
            (DAY, leg(500, "6350", "0.38", "0.19"), None)
        );
        held.apply_fill(&next(6, 300), 2);
        assert_eq!(held.round.ended_today, Some((1, leg(800, "10250", "0.38", "0.19"))));
        assert_eq!(held.round_open, expected, "the day's start is the round carried over");
    }

    /// Closes held by a round: its LC leg, plus the ended round when `ended` is set.
    fn in_rounds(r: &Round, ended: bool) -> Leg {
        let mut out = r.lc;
        if let (true, Some((_, e))) = (ended, r.ended_today) {
            out.add(e.qty, e.amt, Charges::new(e.fee, e.tax));
        }
        out
    }

    #[test]
    fn minor_units_of_the_closes_are_never_lost() {
        // Long 7; sell 3; sell 5 closes 4 and opens 1 short; buy 9 covers 1 and opens 8 long;
        // buy 2 adds. Odd fees split between closing and opening parts.
        let fills = [
            fill(1, Side::Buy, 7, "10.01", "0.07", "0"),
            fill(2, Side::Sell, 3, "10.33", "0.05", "0.01"),
            fill(3, Side::Sell, 5, "10.37", "0.11", "0.03"),
            fill(4, Side::Buy, 9, "10.29", "0.13", "0.02"),
            fill(5, Side::Buy, 2, "10.11", "0.01", "0.01"),
        ];
        let mut b = ClassBook::new(DAY);
        let mut ended = Vec::new();
        for f in &fills {
            let before = b.round.clone();
            let e = b.apply_fill(f, 2);
            let new_end = b.round.ended_today != before.ended_today;
            // Every closed share, its notional, and every closing fen of fee and tax enter the round.
            let mut want = before.lc;
            want.add(
                e.closed_qty(),
                Amount::per_unit(&f.px).saturating_mul_qty(e.closed_qty()),
                e.close_ch,
            );
            assert_eq!(in_rounds(&b.round, new_end), want, "fill {}", f.exec_seq);
            assert_eq!(e.close_ch + e.open_ch, f.ch);
            if new_end {
                ended.push(b.round.ended_today.unwrap());
            }
        }
        // floor(0.11 × 4 ÷ 5) = 0.08 and floor(0.03 × 4 ÷ 5) = 0.02 close the long round;
        // floor(0.13 ÷ 9) = 0.01 and floor(0.02 ÷ 9) = 0 close the short one.
        assert_eq!(
            ended,
            vec![(1, leg(7, "72.47", "0.13", "0.03")), (-1, leg(1, "10.29", "0.01", "0"))]
        );
        assert_eq!(
            (b.round.since_day, b.round.side, b.round.lc, b.qty()),
            (DAY, 1, Leg::default(), 10)
        );
        assert_eq!(b.round.ended_lc(SCALE), Some(px("10.300000")));
    }

    #[test]
    fn closes_at_an_explicit_amount() {
        let mut r = Round::default();
        r.start_from_flat(DAY, 1);
        r.start_from_flat(DAY + 1, -1);
        assert_eq!((r.since_day, r.side), (DAY, 1), "a running round is kept");
        r.close_at(1, 300, amt("3600.90"), Charges::ZERO, false);
        assert_eq!(r.lc(SCALE), Some(px("12.003000")));
        r.close_at(1, 0, amt("1"), Charges::ZERO, true);
        assert!(r.is_running(), "an empty close changes nothing");
        r.close_at(1, 200, amt("2600"), Charges::new(amt("1.30"), amt("0.65")), true);
        assert_eq!(r.ended_today, Some((1, leg(500, "6200.90", "1.30", "0.65"))));
        assert_eq!(r.ended_lc(SCALE), Some(px("12.397900")));
        assert_eq!((r.since_day, r.side, r.lc), (0, 0, Leg::default()));
        // A close without a running round closes a position held before tracking started.
        let mut held = Round::default();
        held.close_at(-1, 100, amt("1000"), Charges::ZERO, false);
        assert_eq!(
            held,
            Round {
                side: -1,
                lc: leg(100, "1000", "0", "0"),
                ..Round::default()
            }
        );
        assert_eq!(
            Round::of_position(-7),
            Round {
                side: -1,
                ..Round::default()
            }
        );
        assert_eq!(Round::of_position(0), Round::default());
    }

    #[test]
    fn costs_show_the_running_and_the_ended_round() {
        // No round: nothing to show.
        assert_eq!(Round::default().costs(SCALE), None);
        // A position held before tracking started, without closes yet.
        assert_eq!(Round::of_position(500).costs(SCALE), Some(RoundCosts::default()));
        // A partial close: the running round's closes and their cost.
        let mut b = book_of(&[
            fill(1, Side::Buy, 1000, "10", "0", "0"),
            fill(2, Side::Sell, 500, "13", "1.63", "3.25"),
        ]);
        let want = RoundCosts {
            since_day: DAY,
            lc: Some(px("12.990240")),
            lc_qty: 500,
            lc_amt: amt("6500"),
            lc_fee: amt("1.63"),
            lc_tax: amt("3.25"),
            ended_lc: None,
            ended_qty: 0,
        };
        assert_eq!(b.round.costs(SCALE), Some(want));
        // The close to zero: only the ended round is left until the rollover.
        b.apply_fill(&fill(3, Side::Sell, 500, "12", "0", "0"), 2);
        let ended = RoundCosts {
            ended_lc: Some(px("12.495120")),
            ended_qty: 1000,
            ..RoundCosts::default()
        };
        assert_eq!(b.round.costs(SCALE), Some(ended));
        // A new round on the same day shows both.
        b.apply_fill(&fill(4, Side::Sell, 200, "11", "0", "0"), 2);
        assert_eq!(
            b.round.costs(SCALE),
            Some(RoundCosts {
                since_day: DAY,
                ..ended
            })
        );
        b.roll(DAY + 1);
        assert_eq!(
            b.round.costs(SCALE),
            Some(RoundCosts {
                since_day: DAY,
                ..RoundCosts::default()
            })
        );
    }
}
