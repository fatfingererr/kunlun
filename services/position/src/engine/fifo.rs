//! FIFO lots with fee and tax in the cost.
//!
//! A position track keeps a queue of lots, oldest first. Every lot in a queue has the same sign
//! (all long or all short). Each lot remembers the fill and order that opened it, its trading
//! day, its price, and the part of its opening fee and tax not yet released ([`Lot::ch`]); the
//! signed cost of a lot is `px × qty + fee + tax`.
//!
//! [`apply_fill`] applies one fill (`s = +1` buy, `-1` sell; `q > 0`):
//!
//! ```text
//! close_total = queue non-empty and front lot has the opposite sign ? min(q, |Q|) : 0
//! close_ch    = floor(ch × close_total / q)            per component, to the minor unit
//! open_ch     = ch − close_ch                          the opening part takes the remainder
//! while close quantity remains:                        oldest lot first
//!     m   = min(remaining, |lot.qty|)
//!     oc  = m == |lot.qty| ? lot.ch : floor(lot.ch × m / |lot.qty|)    remainder stays in the lot
//!     rc  = lot.px × (sign(lot)·m) + |oc|              signed cost released by the match
//!     lot.qty += s·m ; lot.ch −= oc ; drop the lot when it reaches zero
//! close_ch is split over the matches by quantity, the last match taking the remainder
//! realized(match) = (−s)·px × m − rc − |close_ch(match)|
//! q > close_total: open a lot of s·(q − close_total) at px carrying open_ch
//! ```
//!
//! Fee and tax are split independently, so both stay separate at every level. The splits never
//! lose a minor unit: `close_ch + open_ch == ch`, the matches' close charges add up to
//! `close_ch`, and a lot that is closed in full releases all of its remaining charges.
//!
//! Selling a long lot realizes `sale − (cost of the lot part, including its share of the opening
//! charges) − closing charges`; covering a short lot realizes `(short proceeds net of the lot's
//! share of opening charges) − cover cost − closing charges`.

use std::collections::VecDeque;
use std::sync::Arc;

use kunlun_common::market::Price;
use kunlun_common::position::{Amount, Charges, OrderKey, Qty};

use super::Fill;

/// An open lot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lot {
    /// ExecID of the fill that opened the lot.
    pub open_exec_id: Arc<str>,
    /// Order that opened the lot.
    pub open_order: OrderKey,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Signed remaining quantity.
    pub qty: Qty,
    /// Opening price.
    pub px: Price,
    /// Opening fee and tax not yet released (each component ≥ 0).
    pub ch: Charges,
}

impl Lot {
    /// Signed value at the opening price, `px × qty`, without charges.
    pub fn gross(&self) -> Amount {
        Amount::per_unit(&self.px).saturating_mul_qty(self.qty)
    }

    /// Signed cost: `px × qty + fee + tax`.
    pub fn cost(&self) -> Amount {
        self.gross() + self.ch.total()
    }

    /// The match that closes this whole lot at `px` per share without a fill: no closing fee or
    /// tax, every remaining opening charge released, realized PnL `px × qty − cost` (signed
    /// quantity, so a short lot realizes its proceeds less `px` per share).
    pub fn closed_at(&self, px: &Price) -> Match {
        let cost = self.cost();
        Match {
            open_exec_id: self.open_exec_id.clone(),
            open_order: self.open_order,
            open_day: self.open_day,
            qty: self.qty.saturating_abs(),
            open_px: self.px,
            close_px: *px,
            open_ch: self.ch,
            close_ch: Charges::ZERO,
            cost,
            realized: Amount::per_unit(px).saturating_mul_qty(self.qty) - cost,
        }
    }
}

/// One fill closing (part of) one lot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Match {
    /// ExecID of the fill that opened the lot.
    pub open_exec_id: Arc<str>,
    /// Order that opened the lot.
    pub open_order: OrderKey,
    /// Trading day the lot was opened.
    pub open_day: u32,
    /// Quantity closed (positive).
    pub qty: Qty,
    /// Opening price of the lot.
    pub open_px: Price,
    /// Price of the closing fill.
    pub close_px: Price,
    /// Opening fee and tax released from the lot by this match.
    pub open_ch: Charges,
    /// Part of the closing fill's fee and tax assigned to this match.
    pub close_ch: Charges,
    /// Signed cost released from the queue: `open_px × (sign(lot)·qty) + |open_ch|`.
    pub cost: Amount,
    /// Realized PnL of this match, net of `open_ch` and `close_ch`.
    pub realized: Amount,
}

/// Result of applying one fill.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FillEffect {
    /// Realized PnL of the fill (sum over the matches).
    pub realized: Amount,
    /// Lots closed, oldest first.
    pub matches: Vec<Match>,
    /// Lot opened by the remaining quantity, when any.
    pub opened: Option<Lot>,
    /// Part of the fill's charges on the closing quantity.
    pub close_ch: Charges,
    /// Part of the fill's charges on the opening quantity (`close_ch + open_ch == fill.ch`).
    pub open_ch: Charges,
}

impl FillEffect {
    /// Quantity closed.
    pub fn closed_qty(&self) -> Qty {
        self.matches.iter().map(|m| m.qty).sum()
    }

    /// Signed cost released from the queue by the matches.
    pub fn released_cost(&self) -> Amount {
        self.matches.iter().map(|m| m.cost).sum()
    }
}

/// FIFO queue of one position track with its running totals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Lots {
    queue: VecDeque<Lot>,
    qty: Qty,
    cost: Amount,
}

impl Lots {
    /// Empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Signed position: the sum of the lot quantities.
    pub fn qty(&self) -> Qty {
        self.qty
    }

    /// Signed cost including unreleased charges: the sum of the lot costs.
    pub fn cost(&self) -> Amount {
        self.cost
    }

    /// Number of lots.
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    /// Whether the queue is empty.
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }

    /// Lots, oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Lot> {
        self.queue.iter()
    }

    /// Oldest lot.
    pub fn front(&self) -> Option<&Lot> {
        self.queue.front()
    }

    /// Sum of `px × qty` over the lots (cost without charges).
    pub fn gross(&self) -> Amount {
        self.queue.iter().map(Lot::gross).sum()
    }

    /// Sum of the unreleased charges over the lots.
    pub fn charges(&self) -> Charges {
        self.queue.iter().map(|l| l.ch).sum()
    }

    /// Take `qty` shares (positive) from the oldest lots of a long queue: a lot taken in part
    /// gives the part its share of fee and tax ([`Charges::share_floor`]; the remainder stays
    /// in the lot), a lot taken whole gives all of them. Returns the parts taken, oldest first;
    /// nothing when the queue holds fewer long shares.
    pub fn take_front(&mut self, qty: Qty, dp: u8) -> Vec<Lot> {
        let mut out = Vec::new();
        if qty <= 0 || self.qty < qty || self.queue.front().is_some_and(|l| l.qty < 0) {
            return out;
        }
        let mut left = qty;
        while left > 0 {
            let Some(lot) = self.queue.front_mut() else {
                break;
            };
            let m = left.min(lot.qty);
            let part = if m == lot.qty {
                match self.queue.pop_front() {
                    Some(l) => l,
                    None => break,
                }
            } else {
                let ch = lot.ch.share_floor(m, lot.qty, dp);
                lot.qty -= m;
                lot.ch -= ch;
                Lot {
                    qty: m,
                    ch,
                    ..lot.clone()
                }
            };
            self.qty -= part.qty;
            self.cost -= part.cost();
            left -= part.qty;
            out.push(part);
        }
        out
    }

    /// Append a lot as the newest; ignored when its quantity is zero. The caller keeps every lot
    /// of a queue on the same side.
    pub fn push_back(&mut self, lot: Lot) {
        if lot.qty == 0 {
            return;
        }
        self.qty = self.qty.saturating_add(lot.qty);
        self.cost += lot.cost();
        self.queue.push_back(lot);
    }
}

/// Apply one fill to the queue with fee and tax in the cost; `dp` is the minor-unit decimal
/// places of the trade currency.
///
/// A fill with a non-positive quantity leaves the queue unchanged and returns an empty effect.
pub fn apply_fill(lots: &mut Lots, fill: &Fill, dp: u8) -> FillEffect {
    let mut effect = FillEffect::default();
    let q = fill.qty;
    if q <= 0 {
        return effect;
    }
    let s = fill.sign();
    let closing = lots.queue.front().is_some_and(|lot| lot.qty.signum() != s);
    let close_total = if closing { q.min(lots.qty.saturating_abs()) } else { 0 };
    let close_ch = fill.ch.share_floor(close_total, q, dp);
    let open_ch = fill.ch - close_ch;

    let mut remaining = close_total;
    while remaining > 0 {
        let Some(lot) = lots.queue.front_mut() else {
            break;
        };
        let lot_abs = lot.qty.saturating_abs();
        let m = remaining.min(lot_abs);
        let oc = if m == lot_abs {
            lot.ch
        } else {
            lot.ch.share_floor(m, lot_abs, dp)
        };
        let cost = Amount::per_unit(&lot.px).saturating_mul_qty(lot.qty.signum() * m) + oc.total();
        effect.matches.push(Match {
            open_exec_id: lot.open_exec_id.clone(),
            open_order: lot.open_order,
            open_day: lot.open_day,
            qty: m,
            open_px: lot.px,
            close_px: fill.px,
            open_ch: oc,
            close_ch: Charges::ZERO,
            cost,
            realized: Amount::ZERO,
        });
        lot.qty += s * m;
        lot.ch -= oc;
        let emptied = lot.qty == 0;
        lots.qty += s * m;
        lots.cost -= cost;
        if emptied {
            lots.queue.pop_front();
        }
        remaining -= m;
    }

    let weights: Vec<Qty> = effect.matches.iter().map(|m| m.qty).collect();
    let close_px = Amount::per_unit(&fill.px);
    for (m, cc) in effect.matches.iter_mut().zip(close_ch.alloc_floor(&weights, dp)) {
        m.close_ch = cc;
        m.realized = close_px.saturating_mul_qty(-s * m.qty) - m.cost - cc.total();
        effect.realized += m.realized;
    }

    if q > close_total {
        let lot = Lot {
            open_exec_id: fill.exec_id.clone(),
            open_order: fill.order_key(),
            open_day: fill.trading_day,
            qty: s * (q - close_total),
            px: fill.px,
            ch: open_ch,
        };
        lots.push_back(lot.clone());
        effect.opened = Some(lot);
    }
    effect.close_ch = close_ch;
    effect.open_ch = open_ch;
    effect
}

#[cfg(test)]
mod tests {
    use kunlun_common::market::Market;
    use kunlun_common::order_types::Side;
    use kunlun_common::position::{Ccy, ChargeSource, PositionKey, SymbolKey, TradeClass};

    use super::*;
    use crate::engine::FillSource;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn fill(seq: u64, order: u64, side: Side, qty: Qty, px: &str, fee: &str) -> Fill {
        let px: Price = px.parse().unwrap();
        Fill {
            exec_id: Arc::from(format!("A20261030{seq:010}")),
            exec_seq: seq,
            trading_day: 20261030,
            order_id: order,
            key: PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::CnA, "600000"),
                TradeClass::Cash,
            ),
            ccy: Ccy::CNY,
            side,
            qty,
            amount: Amount::of(&px, qty).unwrap(),
            px,
            ch: Charges::new(amt(fee), Amount::ZERO),
            ch_source: ChargeSource::Config,
            transact_time_us: 0,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        }
    }

    #[test]
    fn opens_adds_and_closes_oldest_first() {
        let mut lots = Lots::new();
        let e1 = apply_fill(&mut lots, &fill(1, 1, Side::Buy, 2000, "100", "200"), 2);
        assert!(e1.matches.is_empty());
        assert_eq!(e1.open_ch.fee, amt("200"));
        apply_fill(&mut lots, &fill(2, 2, Side::Buy, 1000, "106", "106"), 2);
        assert_eq!((lots.qty(), lots.cost()), (3000, amt("306306")));
        let e3 = apply_fill(&mut lots, &fill(3, 3, Side::Sell, 1000, "110", "110"), 2);
        assert_eq!(e3.matches.len(), 1);
        let m = &e3.matches[0];
        assert_eq!(
            (m.open_order.order_id, m.qty, m.open_ch.fee, m.cost),
            (1, 1000, amt("100"), amt("100100"))
        );
        assert_eq!(m.close_ch.fee, amt("110"));
        assert_eq!(e3.realized, amt("9790"));
        assert!(e3.opened.is_none());
        assert_eq!((lots.qty(), lots.cost(), lots.len()), (2000, amt("206206"), 2));
        assert_eq!(lots.front().unwrap().ch.fee, amt("100"));
        assert_eq!(lots.gross(), amt("206000"));
        assert_eq!(lots.charges().fee, amt("206"));
    }

    #[test]
    fn flip_splits_the_fill_charges() {
        let mut lots = Lots::new();
        apply_fill(&mut lots, &fill(1, 5, Side::Buy, 1000, "100", "100"), 2);
        let e = apply_fill(&mut lots, &fill(2, 6, Side::Sell, 3000, "110", "330"), 2);
        assert_eq!((e.close_ch.fee, e.open_ch.fee), (amt("110"), amt("220")));
        assert_eq!(e.realized, amt("9790"));
        let opened = e.opened.clone().unwrap();
        assert_eq!(
            (opened.qty, opened.ch.fee, opened.cost()),
            (-2000, amt("220"), amt("-219780"))
        );
        assert_eq!((lots.qty(), lots.cost(), lots.len()), (-2000, amt("-219780"), 1));
        assert_eq!(e.closed_qty(), 1000);
        assert_eq!(e.released_cost(), amt("100100"));
    }

    #[test]
    fn short_cover_realizes_proceeds_minus_cover_cost() {
        let mut lots = Lots::new();
        apply_fill(&mut lots, &fill(1, 1, Side::Sell, 500, "109", "54.5"), 2);
        assert_eq!(lots.cost(), amt("-54445.5"));
        let e = apply_fill(&mut lots, &fill(2, 2, Side::Buy, 500, "100", "50"), 2);
        // (54,500 − 54.50) − 50,000 − 50
        assert_eq!(e.realized, amt("4395.5"));
        assert!(lots.is_empty());
        assert_eq!((lots.qty(), lots.cost()), (0, Amount::ZERO));
    }

    #[test]
    fn zero_quantity_is_a_no_op() {
        let mut lots = Lots::new();
        apply_fill(&mut lots, &fill(1, 1, Side::Buy, 10, "1", "0"), 2);
        let before = lots.clone();
        let e = apply_fill(&mut lots, &fill(2, 2, Side::Sell, 0, "1", "0"), 2);
        assert_eq!(e, FillEffect::default());
        assert_eq!(lots, before);
        lots.push_back(Lot {
            qty: 0,
            ..before.front().unwrap().clone()
        });
        assert_eq!(lots, before);
    }

    #[test]
    fn a_lot_closed_at_a_price_releases_its_cost_without_closing_charges() {
        let mut lots = Lots::new();
        apply_fill(&mut lots, &fill(1, 4, Side::Buy, 1000, "12", "12"), 2);
        let part = lots.take_front(500, 2).remove(0);
        let m = part.closed_at(&"14".parse().unwrap());
        // 500 @ 12 with 6.00 of the fee: 7,000 − 6,006.
        assert_eq!(
            (
                m.qty,
                m.open_order.order_id,
                m.open_ch.fee,
                m.close_ch,
                m.cost,
                m.realized
            ),
            (500, 4, amt("6"), Charges::ZERO, amt("6006"), amt("994"))
        );
        assert_eq!((m.open_px, m.close_px), ("12".parse().unwrap(), "14".parse().unwrap()));
        // A short lot realizes its proceeds net of its charges less the price.
        let short = Lot {
            qty: -100,
            ch: Charges::new(amt("1"), amt("0")),
            ..part
        };
        assert_eq!(
            (
                short.closed_at(&"11".parse().unwrap()).qty,
                short.closed_at(&"11".parse().unwrap()).realized
            ),
            (100, amt("99"))
        );
    }
}
