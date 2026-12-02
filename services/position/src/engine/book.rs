//! Books and the ledger that owns them.
//!
//! | Type | Holds |
//! |---|---|
//! | [`ClassBook`] | One account × symbol × trade class: the FIFO lots, the opening position, the carry row, the day's legs, realized PnL, fee and tax, the totals of earlier days, the round of the position ([`Round`]), and the lots taken out at a basis on the day ([`BasisClose`]) |
//! | [`SymbolPosition`] | The class books of one account and symbol, with the trade currency |
//! | [`OrderPnL`] | One order of the current trading day: its fills, charges, realized PnL, and the lots it opened that are still open |
//! | [`Ledger`] | Account → symbol → class book, the orders of the current day, the fund and total [`Rollup`], the trading day of each market, and the ExecIDs already applied |
//!
//! Attribution to the order level: realized PnL, fee, and tax go to the order whose fill produced
//! them; an open lot belongs to the order that opened it while that order's trading day is current,
//! and to the carry row once the market has rolled. Closing (part of) a lot takes its quantity and
//! cost from whichever row holds it. The carry row and the orders of a position track therefore
//! add up to the track at every figure (invariants I1–I4 in [`super::calc`]).
//!
//! Every market has its own trading day. A fill or order event for a later day than the market's
//! current one is refused until the market is rolled ([`Ledger::roll`]). An ExecID that was
//! applied before is answered with [`Applied::Duplicate`] and changes nothing, as long as its day
//! is among the last [`LedgerSettings::exec_keep_days`] trading days of its market.
//!
//! FIFO depends on the order fills are applied in, so the order of a track is the ExecID order
//! (the sequence the order service hands out per market and day), whatever the arrival order:
//!
//! - Every book keeps the lots it opened the day with ([`ClassBook::open_lots`]) and the day's
//!   fills sorted by ExecID ([`ClassBook::day_fills`]).
//! - A fill of the current day with a lower ExecID sequence than one already applied to its
//!   track rebuilds the track's day from the opening lots with every fill in ExecID order, raises
//!   the day's FIFO revision ([`ClassBook::fifo_rev`]), attributes realized PnL and open lots to
//!   the day's orders again, and adds the difference to the rollup ([`Applied::Recomputed`]).
//! - At every rollover the books and orders of the market's ending day are kept
//!   ([`DayBooks`]) for [`LedgerSettings::history_days`] calendar days. A fill of a kept earlier
//!   day (a late fill) rebuilds the track on that day, then on every following kept day from the
//!   lots the day before ended with, and finally on the current day. A fill of a day that is not
//!   kept is refused as [`LedgerError::PastDay`].
//!
//! The rebuilt state is exactly the state of applying the same fills in ExecID order, so the
//! final state never depends on the arrival order.
//!
//! The round of a track ([`ClassBook::round`]) follows every change of its lots: the fills, lots
//! booked without a fill ([`ClassBook::seed`]), and lots taken out ([`ClassBook::take_out`],
//! [`ClassBook::close_at_basis`]). The round at the start of the day ([`ClassBook::round_open`])
//! goes with the opening lots, so a rebuilt day rebuilds the round as well.
//!
//! The drawdown of a track ([`ClassBook::dd`], [`super::drawdown`]) follows the round: a window
//! starts when the position leaves zero and ends when it is back at zero, at the same moments the
//! round starts and ends. Its start of the day ([`ClassBook::dd_open`]) goes with the opening lots
//! and round. At every rollover ([`Ledger::roll`]) the price ranges of the ending day give the
//! adverse point, and then its closes the close point, of the window of every track of the market
//! and of every account, fund, and the total ([`Ledger::node_windows`]); the kept ended days
//! ([`DayBooks`]) hold their closes, their ranges, and the node windows before their close, so a
//! late fill ([`Ledger::apply_fill`]) and a corrected close ([`Ledger::correct_close`]) take every
//! close from the day they change on again, with its adverse point. Kept days without closes
//! (kept by a state written before closes were kept) take them, with the drawdown carried in from
//! the end-of-day exports, in the drawdown backfill ([`Ledger::apply_drawdown_backfill`]); windows
//! measured at the closes only take the daily price ranges, the kept days theirs, in the drawdown
//! rebase ([`Ledger::apply_drawdown_rebase`]).
//!
//! Lots can enter and leave a track at a basis price instead of their own cost, without a fill
//! and whatever moved them (a transfer from or to a fund's bank, a move between two accounts):
//!
//! | Primitive | Effect |
//! |---|---|
//! | [`Ledger::open_at_basis`] | the lots open at the basis per share with no fee or tax, keeping their identities and opening day; from flat they start a round; the average cost (EC) follows FIFO as for any lot |
//! | [`Ledger::close_at_basis`] | the oldest lots leave as [`ClassBook::take_out`] takes them; they close the round at the basis without charges, realize `basis × qty − their cost` (remaining fee and tax included) into the totals of earlier days ([`ClassBook::cum`]), and are kept as the day's [`BasisClose`] with one FIFO match per lot |
//!
//! A close at a basis comes before every fill of its day (only a track without a fill on its day
//! gives lots), so a rebuilt day keeps it and its matches belong to every revision of the day.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{
    Amount, Ccy, CcyDp, Charges, DrawdownTrack, DrawdownWindow, FundId, OrderKey, OrderRow, PositionKey, Qty,
    SymbolKey, TradeClass, AMOUNT_SCALE,
};

use super::calc::{self, MarkSource, PnlFigures};
use super::day::days_between;
use super::drawdown::{self, Closes, DdStep, DrawdownNode, Extremes, NodeWindows, TrackClose};
use super::fifo::{self, FillEffect, Lot, Lots, Match};
use super::rollup::{CumFigures, Rollup, RollupMismatch, SymbolAgg};
use super::round::{side_of, Round};
use super::{Fill, OrderEvent, MAX_FILL_NOTIONAL_UNITS, MAX_FILL_QTY};

/// Buy and sell totals of the trading day (gross of charges).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DayLegs {
    /// Quantity bought.
    pub buy_qty: Qty,
    /// Notional bought.
    pub buy_amt: Amount,
    /// Quantity sold.
    pub sell_qty: Qty,
    /// Notional sold.
    pub sell_amt: Amount,
}

/// Lots taken out of a track at a basis price without a fill ([`ClassBook::close_at_basis`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BasisClose {
    /// Identity of the close: the closing ExecID of its matches (for a recall of a funding
    /// transfer `RECALL-{txn_uid}`).
    pub close_id: Arc<str>,
    /// Price per share the lots left at.
    pub px: Price,
    /// The lots taken, oldest first, with their own price, fee, and tax.
    pub lots: Vec<Lot>,
}

impl BasisClose {
    /// One match per lot taken, closed at [`BasisClose::px`] without closing charges
    /// ([`Lot::closed_at`]).
    pub fn matches(&self) -> Vec<Match> {
        self.lots.iter().map(|l| l.closed_at(&self.px)).collect()
    }

    /// Quantity taken.
    pub fn qty(&self) -> Qty {
        self.lots.iter().map(|l| l.qty).sum()
    }

    /// Realized PnL: `px × qty − cost of the lots taken`.
    pub fn realized(&self) -> Amount {
        Amount::per_unit(&self.px).saturating_mul_qty(self.qty()) - self.lots.iter().map(Lot::cost).sum::<Amount>()
    }
}

/// One position track: account × symbol × trade class.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClassBook {
    /// Trading day the day figures belong to.
    pub day: u32,
    /// FIFO lots; `lots.qty()` and `lots.cost()` are the position `Q` and its cost `C`.
    pub lots: Lots,
    /// Position at the start of the day.
    pub q_open: Qty,
    /// Cost at the start of the day.
    pub cost_open: Amount,
    /// Part of the opening lots still open (the carry row's position).
    pub carry_qty: Qty,
    /// Cost of the part of the opening lots still open.
    pub carry_cost: Amount,
    /// Day's buy and sell totals.
    pub legs: DayLegs,
    /// Day's realized PnL, net of fee and tax.
    pub realized: Amount,
    /// Day's fee.
    pub fee: Amount,
    /// Day's tax.
    pub tax: Amount,
    /// Totals of earlier days.
    pub cum: CumFigures,
    /// Number of times the day's FIFO was recomputed.
    pub fifo_rev: u32,
    /// Highest ExecID sequence number applied on the day.
    pub last_exec_seq: u64,
    /// Fills applied on the day.
    pub fills: u32,
    /// Lots the day started with, including lots seeded during the day.
    pub open_lots: Lots,
    /// Fills of the day in ExecID order.
    pub day_fills: Vec<Fill>,
    /// Round of the position: its start, side, closes, and the round that ended on the day.
    pub round: Round,
    /// Round at the start of the day, matching [`ClassBook::open_lots`]; a rebuilt day starts
    /// from it.
    pub round_open: Round,
    /// Lots taken out at a basis price on the day, in the order they left; part of the day's
    /// start, so a rebuilt day keeps them.
    pub basis_closes: Vec<BasisClose>,
    /// Drawdown of the position: the window of its running round (from the P&L to date when the
    /// position left zero, with the points of the closes since) and the round that ended on the
    /// day.
    pub dd: DrawdownTrack,
    /// Drawdown at the start of the day, matching [`ClassBook::open_lots`] and
    /// [`ClassBook::round_open`]; a rebuilt day starts from it.
    pub dd_open: DrawdownTrack,
    /// Steps that made [`ClassBook::dd_open`] from the drawdown the day started with at the
    /// rollover (lots booked while the opening position was flat, lots taken out down to zero), in
    /// order.
    pub dd_start: Vec<DdStep>,
    /// Steps of the day after its start, in order: [`ClassBook::dd`] is [`ClassBook::dd_open`]
    /// with them applied.
    pub dd_steps: Vec<DdStep>,
}

/// Canonical order of the fills of one track and day: ExecID sequence, then ExecID.
fn fill_order(f: &Fill) -> (u64, &str) {
    (f.exec_seq, &f.exec_id)
}

impl ClassBook {
    /// Empty book for trading day `day`.
    pub fn new(day: u32) -> Self {
        Self { day, ..Self::default() }
    }

    /// Whether every fill of the day is kept, so the day can be rebuilt.
    pub fn can_replay(&self) -> bool {
        self.day_fills.len() == self.fills as usize
    }

    fn insert_fill(&mut self, fill: &Fill) {
        let at = self.day_fills.partition_point(|f| fill_order(f) < fill_order(fill));
        self.day_fills.insert(at, fill.clone());
    }

    /// Rebuild the day from the opening lots, round, and drawdown with the kept fills in ExecID
    /// order; returns the effect of every fill in that order. The FIFO revision is left to the
    /// caller.
    fn replay_day(&mut self, dp: u8) -> Vec<FillEffect> {
        let fills = std::mem::take(&mut self.day_fills);
        self.lots = self.open_lots.clone();
        self.round = self.round_open.clone();
        self.dd = self.dd_open;
        self.dd_steps.clear();
        self.carry_qty = self.q_open;
        self.carry_cost = self.cost_open;
        self.legs = DayLegs::default();
        self.realized = Amount::ZERO;
        self.fee = Amount::ZERO;
        self.tax = Amount::ZERO;
        self.last_exec_seq = 0;
        self.fills = 0;
        fills.iter().map(|f| self.apply_fill(f, dp)).collect()
    }

    /// Start the day again from `prev`, the same track at the end of the day before, which carried
    /// `carried` out of that day (its drawdown with the day's adverse point and close point,
    /// [`ClassBook::dd_carried`]): its lots become the opening lots, its round the opening round
    /// (without the round that ended on that day), `carried` the opening drawdown, and its day's
    /// realized PnL, fee, and tax move into the totals; then the day is rebuilt
    /// ([`ClassBook::replay_day`]). Lots booked or taken out on the day without a fill are not
    /// carried over, and neither are the day's closes at a basis.
    fn restart_from(&mut self, prev: &ClassBook, carried: DrawdownTrack, dp: u8) -> Vec<FillEffect> {
        let mut cum = prev.cum;
        cum += CumFigures {
            realized: prev.realized,
            fee: prev.fee,
            tax: prev.tax,
        };
        self.cum = cum;
        self.open_lots = prev.lots.clone();
        self.q_open = prev.lots.qty();
        self.cost_open = prev.lots.cost();
        self.round_open = prev.round.clone();
        self.round_open.end_day();
        self.dd_open = carried;
        self.dd_start.clear();
        self.basis_closes.clear();
        self.replay_day(dp)
    }

    /// P&L to date of the book while its position is flat: the realized PnL of the earlier days
    /// and of the day.
    fn flat_s(&self) -> Amount {
        self.cum.realized + self.realized
    }

    /// Apply a drawdown step on the book's day and keep it with the day's steps.
    fn dd_step(&mut self, step: DdStep) {
        step.apply(&mut self.dd, self.day);
        self.dd_steps.push(step);
    }

    /// The close of the book's day at the P&L to date `s_close`, with `s_adv` the P&L to date at
    /// the adverse price of the day's range (none without a range): the running window takes the
    /// adverse point, then the close point; a held position without a window takes no adverse
    /// point and starts one at the close.
    pub fn close_dd(&mut self, s_close: Amount, s_adv: Option<Amount>) {
        if let Some(s) = s_adv {
            self.dd.extreme_point(s);
        }
        self.dd.close_point(self.day, s_close, self.qty() != 0);
    }

    /// The drawdown the next day starts with: [`ClassBook::dd`] with the day's adverse point
    /// `s_adv` and the point of its close `s_close` ([`ClassBook::close_dd`]; neither when the
    /// close is unknown, no adverse point without a range), without the round that ended on the
    /// day.
    pub fn dd_carried(&self, s_close: Option<Amount>, s_adv: Option<Amount>) -> DrawdownTrack {
        let mut t = self.dd;
        if let Some(s) = s_close {
            if let Some(a) = s_adv {
                t.extreme_point(a);
            }
            t.close_point(self.day, s, self.qty() != 0);
        }
        t.roll();
        t
    }

    /// Take the day's drawdown again from `carried`, the drawdown the day started with at the
    /// rollover: the start steps make the opening drawdown, the day's steps the drawdown now.
    pub fn redo_dd(&mut self, carried: DrawdownTrack) {
        self.dd_open = drawdown::replay_steps(carried, &self.dd_start, self.day);
        self.dd = drawdown::replay_steps(self.dd_open, &self.dd_steps, self.day);
    }

    /// Position `Q`.
    pub fn qty(&self) -> Qty {
        self.lots.qty()
    }

    /// Cost `C`, including unreleased opening fee and tax.
    pub fn cost(&self) -> Amount {
        self.lots.cost()
    }

    /// Additive quantities of this book.
    pub fn agg(&self) -> SymbolAgg {
        SymbolAgg {
            q_open: self.q_open,
            qty: self.lots.qty(),
            cost_open: self.cost_open,
            cost: self.lots.cost(),
            cash: self.legs.sell_amt - self.legs.buy_amt,
            realized: self.realized,
            fee: self.fee,
            tax: self.tax,
            cum: self.cum,
        }
    }

    /// Apply a fill of the book's day with charges in a currency of `dp` minor-unit places.
    /// Matches against lots of earlier days reduce the carry row; the round books the closing
    /// part and ends when the fill closes every lot ([`Round::on_fill`]). The drawdown follows
    /// the round: a closing part that leaves no lot ends the window ([`DdStep::End`]), an opening
    /// part from flat starts one ([`DdStep::Open`]), both at the P&L to date between the parts.
    pub fn apply_fill(&mut self, fill: &Fill, dp: u8) -> FillEffect {
        let qty_before = self.lots.qty();
        let effect = fifo::apply_fill(&mut self.lots, fill, dp);
        let empty_after_close = effect.closed_qty() == qty_before.saturating_abs();
        self.round.on_fill(fill, &effect, empty_after_close, self.day);
        match fill.side {
            Side::Buy => {
                self.legs.buy_qty = self.legs.buy_qty.saturating_add(fill.qty);
                self.legs.buy_amt += fill.amount;
            }
            Side::Sell => {
                self.legs.sell_qty = self.legs.sell_qty.saturating_add(fill.qty);
                self.legs.sell_amt += fill.amount;
            }
        }
        self.realized += effect.realized;
        self.fee += fill.ch.fee;
        self.tax += fill.ch.tax;
        if empty_after_close {
            let s = self.flat_s();
            if effect.closed_qty() > 0 {
                self.dd_step(DdStep::End(s));
            }
            if effect.opened.is_some() {
                self.dd_step(DdStep::Open(s));
            }
        }
        let s = fill.sign();
        for m in effect.matches.iter().filter(|m| m.open_day < self.day) {
            self.carry_qty += s * m.qty;
            self.carry_cost -= m.cost;
        }
        self.last_exec_seq = self.last_exec_seq.max(fill.exec_seq);
        self.fills = self.fills.saturating_add(1);
        self.insert_fill(fill);
        effect
    }

    /// Add an opening lot (from an earlier trading day) as part of the start-of-day position. A
    /// lot booked while flat starts a round on the book's day, in the current round and in the
    /// opening round alike; the lot never enters the round's closes. The drawdown follows: a
    /// window starts at the P&L to date of the moment for the current position, and at the one of
    /// the start of the day for the opening position.
    pub fn seed(&mut self, lot: Lot) {
        let cost = lot.cost();
        let side = side_of(lot.qty);
        if self.q_open == 0 {
            self.round_open.start_from_flat(self.day, side);
            let step = DdStep::Open(self.cum.realized);
            step.apply(&mut self.dd_open, self.day);
            self.dd_start.push(step);
        }
        if self.lots.qty() == 0 {
            self.round.start_from_flat(self.day, side);
            self.dd_step(DdStep::Open(self.flat_s()));
        }
        self.q_open += lot.qty;
        self.cost_open += cost;
        self.carry_qty += lot.qty;
        self.carry_cost += cost;
        self.open_lots.push_back(lot.clone());
        self.lots.push_back(lot);
    }

    /// Take `qty` shares out of a long book without a fill on its day (a transfer out of the
    /// account): the oldest lots leave with their part of fee and tax, and the opening position,
    /// the carry row, and the opening round become what is left. The lots taken close the round
    /// at their own cost (price × quantity plus their fee and tax, as the closing amount without
    /// closing charges), realizing nothing; the round and its drawdown window end when no lot is
    /// left.
    pub fn take_out(&mut self, qty: Qty, dp: u8) -> Vec<Lot> {
        let taken = self.lots.take_front(qty, dp);
        let taken_qty: Qty = taken.iter().map(|l| l.qty).sum();
        let taken_cost: Amount = taken.iter().map(Lot::cost).sum();
        let flat = self.lots.qty() == 0;
        self.round.close_at(1, taken_qty, taken_cost, Charges::ZERO, flat);
        if flat && taken_qty > 0 {
            self.dd_step(DdStep::End(self.flat_s()));
        }
        self.reopen();
        taken
    }

    /// Take `qty` shares out of a long book without a fill on its day at `basis` per share,
    /// identified by `close_id`: the oldest lots leave as in [`ClassBook::take_out`], close the
    /// round at `basis × qty` without closing charges (the round ends when no lot is left), and
    /// realize `basis × qty − their cost` (their remaining fee and tax included) into the totals of
    /// earlier days; the close is kept with the day ([`ClassBook::basis_closes`]). The drawdown
    /// window ends with the round, at the P&L to date with that realized PnL. Returns the lots
    /// taken, at their own cost, and the realized PnL.
    pub fn close_at_basis(&mut self, qty: Qty, basis: &Price, close_id: &str, dp: u8) -> (Vec<Lot>, Amount) {
        let taken = self.lots.take_front(qty, dp);
        let close = BasisClose {
            close_id: Arc::from(close_id),
            px: *basis,
            lots: taken.clone(),
        };
        let (taken_qty, realized) = (close.qty(), close.realized());
        let flat = self.lots.qty() == 0;
        self.round.close_at(
            1,
            taken_qty,
            Amount::per_unit(basis).saturating_mul_qty(taken_qty),
            Charges::ZERO,
            flat,
        );
        self.cum.realized += realized;
        if flat && taken_qty > 0 {
            self.dd_step(DdStep::End(self.flat_s()));
        }
        if !taken.is_empty() {
            self.basis_closes.push(close);
        }
        self.reopen();
        (taken, realized)
    }

    /// The day starts again from what is left after lots were taken out: the opening lots,
    /// position, and cost, the carry row, the opening round, and the opening drawdown become the
    /// current ones (the steps so far join the start steps).
    fn reopen(&mut self) {
        self.open_lots = self.lots.clone();
        self.q_open = self.lots.qty();
        self.cost_open = self.lots.cost();
        self.carry_qty = self.q_open;
        self.carry_cost = self.cost_open;
        self.round_open = self.round.clone();
        self.dd_open = self.dd;
        self.dd_start.append(&mut self.dd_steps);
    }

    /// Start trading day `to_day`: every open lot becomes an opening lot, the day's realized PnL,
    /// fee, and tax move into the totals, the day's legs restart, the running round and its
    /// drawdown window carry over without the round that ended on the day, and the day's closes at
    /// a basis stay with it. The point of the day's close is the ledger's ([`ClassBook::close_dd`]).
    pub fn roll(&mut self, to_day: u32) {
        self.cum += CumFigures {
            realized: self.realized,
            fee: self.fee,
            tax: self.tax,
        };
        self.round.end_day();
        self.round_open = self.round.clone();
        self.dd.roll();
        self.dd_open = self.dd;
        self.dd_start.clear();
        self.dd_steps.clear();
        self.open_lots = self.lots.clone();
        self.day_fills.clear();
        self.basis_closes.clear();
        self.q_open = self.lots.qty();
        self.cost_open = self.lots.cost();
        self.carry_qty = self.q_open;
        self.carry_cost = self.cost_open;
        self.legs = DayLegs::default();
        self.realized = Amount::ZERO;
        self.fee = Amount::ZERO;
        self.tax = Amount::ZERO;
        self.fifo_rev = 0;
        self.last_exec_seq = 0;
        self.fills = 0;
        self.day = to_day;
    }

    /// Average cost including unreleased opening charges ([`calc::avg_cost`]).
    pub fn avg_cost(&self, price_scale: u8) -> Option<Price> {
        calc::avg_cost(&self.lots, price_scale)
    }

    /// Average opening price without charges ([`calc::avg_px`]).
    pub fn avg_px(&self, price_scale: u8) -> Option<Price> {
        calc::avg_px(&self.lots, price_scale)
    }
}

/// The class books of one account and symbol.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolPosition {
    /// Account.
    pub account: FullAccount,
    /// Symbol.
    pub sym: SymbolKey,
    /// Trade currency.
    pub ccy: Ccy,
    /// Books by trade class; quantities of different classes never offset each other.
    pub classes: BTreeMap<TradeClass, ClassBook>,
}

/// One order of the current trading day.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrderPnL {
    /// Order key.
    pub key: OrderKey,
    /// Position track.
    pub pos: PositionKey,
    /// Side.
    pub side: Side,
    /// Latest status.
    pub status: OrdStatus,
    /// Order quantity.
    pub order_qty: u64,
    /// Cumulative filled quantity reported.
    pub cum_qty: u64,
    /// Quantity filled (positive).
    pub fill_qty: Qty,
    /// Notional filled.
    pub fill_amt: Amount,
    /// Fee of the order's fills.
    pub fee: Amount,
    /// Tax of the order's fills.
    pub tax: Amount,
    /// Realized PnL of the order's fills (net of fee and tax).
    pub realized: Amount,
    /// Signed quantity of the lots the order opened that are still open.
    pub open_qty: Qty,
    /// Cost of those lots, including their unreleased charges.
    pub open_cost: Amount,
    /// Fills applied.
    pub fills: u32,
    /// Limit price of the order, when a report carried one.
    pub px: Option<Price>,
}

impl OrderPnL {
    /// Order without fills.
    pub fn new(key: OrderKey, pos: PositionKey, side: Side) -> Self {
        Self {
            key,
            pos,
            side,
            status: OrdStatus::New,
            order_qty: 0,
            cum_qty: 0,
            fill_qty: 0,
            fill_amt: Amount::ZERO,
            fee: Amount::ZERO,
            tax: Amount::ZERO,
            realized: Amount::ZERO,
            open_qty: 0,
            open_cost: Amount::ZERO,
            fills: 0,
            px: None,
        }
    }

    /// Book the parts of a fill that do not depend on FIFO: quantity, notional, charges, order
    /// quantity, cumulative quantity, and the status they imply.
    fn on_fill(&mut self, fill: &Fill) {
        self.fill_qty = self.fill_qty.saturating_add(fill.qty);
        self.fill_amt += fill.amount;
        self.fee += fill.ch.fee;
        self.tax += fill.ch.tax;
        self.fills = self.fills.saturating_add(1);
        if fill.order_qty > 0 {
            self.order_qty = fill.order_qty;
        }
        self.cum_qty = self.cum_qty.max(fill.cum_qty);
        self.status = if self.order_qty > 0 && self.cum_qty >= self.order_qty {
            OrdStatus::Filled
        } else {
            OrdStatus::PartiallyFilled
        };
    }
}

/// Orders of one trading day by key.
pub type Orders = BTreeMap<OrderKey, OrderPnL>;

/// Book a fill on its order, creating the order when it is new.
fn order_on_fill(orders: &mut Orders, fill: &Fill) {
    let okey = fill.order_key();
    orders
        .entry(okey)
        .or_insert_with(|| OrderPnL::new(okey, fill.key.clone(), fill.side))
        .on_fill(fill);
}

/// Attribute the FIFO effect of a fill of a book on `book_day`: matched lots of that day leave
/// the order that opened them (lots of earlier days leave the carry row, which the book keeps),
/// realized PnL and the opened lot go to the filling order.
fn attribute(orders: &mut Orders, fill: &Fill, effect: &FillEffect, book_day: u32) {
    let s = fill.sign();
    for m in effect.matches.iter().filter(|m| m.open_day >= book_day) {
        if let Some(opener) = orders.get_mut(&m.open_order) {
            opener.open_qty += s * m.qty;
            opener.open_cost -= m.cost;
        }
    }
    if let Some(order) = orders.get_mut(&fill.order_key()) {
        order.realized += effect.realized;
        if let Some(lot) = &effect.opened {
            order.open_qty += lot.qty;
            order.open_cost += lot.cost();
        }
    }
}

/// Attribute a rebuilt day of track `key` again: the FIFO figures of the track's orders start
/// from zero and every fill's effect is attributed in ExecID order.
fn reattribute(orders: &mut Orders, key: &PositionKey, day: u32, fills: &[(Fill, FillEffect)]) {
    for o in orders.values_mut().filter(|o| o.pos == *key) {
        o.realized = Amount::ZERO;
        o.open_qty = 0;
        o.open_cost = Amount::ZERO;
    }
    for (f, e) in fills {
        attribute(orders, f, e, day);
    }
}

/// Ledger settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LedgerSettings {
    /// Minor-unit table of the currencies.
    pub dp: CcyDp,
    /// Trading days per market whose ExecIDs are kept for duplicate detection.
    pub exec_keep_days: usize,
    /// Calendar days back the books and orders of a market's ended days are kept, so a late fill
    /// of such a day can be applied; 0 keeps none.
    pub history_days: u32,
}

impl Default for LedgerSettings {
    fn default() -> Self {
        Self {
            dp: CcyDp::new(),
            exec_keep_days: 3,
            history_days: 2,
        }
    }
}

/// The books of one market at the end of one of its trading days (before the points of the day's
/// close), the day's orders, its closes and price ranges, and the drawdown windows of its
/// accounts, funds, and total before the close.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayBooks {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub day: u32,
    /// Positions of the market's tracks, by account and symbol.
    pub positions: BTreeMap<(FullAccount, SymbolKey), SymbolPosition>,
    /// Orders of the day.
    pub orders: Orders,
    /// Closes of the day: frozen at the rollover, or corrected since ([`Ledger::correct_close`]);
    /// `None` for a day kept by a state written before closes were kept, whose close is not taken
    /// again until the drawdown backfill gives it its closes ([`Ledger::apply_drawdown_backfill`]).
    pub closes: Option<Closes>,
    /// Price ranges of the day's symbols, frozen at the rollover: the adverse points of the day's
    /// close ([`super::drawdown`]); `None` when the day had none.
    pub extremes: Option<Extremes>,
    /// Drawdown windows of the market's accounts, funds, and total before the day's close.
    pub node_dd: NodeWindows,
}

/// What a track carries out of a day with `closes` and `extremes`: [`ClassBook::dd_carried`] with
/// the day's adverse point and close point (neither without closes).
fn carried_out(
    book: &ClassBook,
    sym: &SymbolKey,
    closes: Option<&Closes>,
    extremes: Option<&Extremes>,
) -> DrawdownTrack {
    match closes {
        Some(c) => book.dd_carried(
            Some(drawdown::close_s(book, sym, c)),
            extremes.and_then(|e| drawdown::adverse_s(book, sym, e)),
        ),
        None => book.dd_carried(None, None),
    }
}

impl DayBooks {
    /// Book of `key` at the end of the day.
    pub fn book(&self, key: &PositionKey) -> Option<&ClassBook> {
        self.positions
            .get(&(key.account, key.sym.clone()))?
            .classes
            .get(&key.class)
    }

    /// What `book` of symbol `sym` carries out of the day: its drawdown with the day's adverse
    /// point and close point (neither without closes), without the round that ended on the day.
    fn carried(&self, book: &ClassBook, sym: &SymbolKey) -> DrawdownTrack {
        carried_out(book, sym, self.closes.as_ref(), self.extremes.as_ref())
    }

    /// Every track of the day with its P&L to date at the day's close and its adverse point; empty
    /// without closes.
    fn close_points(&self) -> Vec<TrackClose> {
        let Some(closes) = &self.closes else {
            return Vec::new();
        };
        let extremes = self.extremes.as_ref();
        self.positions
            .values()
            .flat_map(|p| {
                p.classes.values().map(move |b| {
                    TrackClose::new(
                        p.account,
                        p.ccy,
                        drawdown::close_s(b, &p.sym, closes),
                        extremes.and_then(|e| drawdown::adverse_s(b, &p.sym, e)),
                    )
                })
            })
            .collect()
    }

    fn put_book(&mut self, key: &PositionKey, ccy: Ccy, book: ClassBook) {
        self.positions
            .entry((key.account, key.sym.clone()))
            .or_insert_with(|| SymbolPosition {
                account: key.account,
                sym: key.sym.clone(),
                ccy,
                classes: BTreeMap::new(),
            })
            .classes
            .insert(key.class, book);
    }
}

/// One trading day of a track rebuilt from its opening lots with its fills in ExecID order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DayRecompute {
    /// Trading day.
    pub day: u32,
    /// FIFO revision of the day after the rebuild.
    pub fifo_rev: u32,
    /// Whether the day is the market's current day (otherwise a kept earlier day).
    pub current: bool,
    /// The day's fills in ExecID order, each with its FIFO effect.
    pub fills: Vec<(Fill, FillEffect)>,
    /// The day's closes at a basis, which come before its fills ([`ClassBook::basis_closes`]).
    pub basis_closes: Vec<BasisClose>,
}

/// A fill that rebuilt its track: one of the current day arriving after a fill with a higher
/// ExecID sequence, or one of a kept earlier day (a late fill).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recomputed {
    /// The fill's FIFO effect in ExecID order.
    pub effect: FillEffect,
    /// The days rebuilt, oldest first; the last one is the current day.
    pub days: Vec<DayRecompute>,
}

impl Recomputed {
    /// Whether the fill belongs to an earlier day than the current one.
    pub fn is_late(&self) -> bool {
        self.days.first().is_some_and(|d| !d.current)
    }

    /// FIFO revision of the fill's own day.
    pub fn fifo_rev(&self) -> u32 {
        self.days.first().map_or(0, |d| d.fifo_rev)
    }
}

/// Outcome of [`Ledger::apply_fill`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Applied {
    /// Applied in ExecID order; the FIFO effect.
    Fill(Box<FillEffect>),
    /// Applied out of ExecID order or late; the track was rebuilt.
    Recomputed(Box<Recomputed>),
    /// The ExecID was applied before; nothing changed.
    Duplicate,
}

/// Why the ledger refused an input. A refused input changes nothing.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LedgerError {
    /// The fill does not describe a valid execution.
    #[error("fill {exec_id} rejected: {reason}")]
    InvalidFill {
        /// ExecID.
        exec_id: Arc<str>,
        /// What is wrong.
        reason: &'static str,
    },
    /// The fill's currency differs from the one already booked for the symbol.
    #[error("fill {exec_id} is in {got} but {sym} is booked in {expected}")]
    CcyMismatch {
        /// ExecID.
        exec_id: Arc<str>,
        /// Symbol.
        sym: SymbolKey,
        /// Currency already booked.
        expected: Ccy,
        /// Currency of the fill.
        got: Ccy,
    },
    /// The input names an order that belongs to another position track or side.
    #[error("order {order} belongs to {booked}, not {got}")]
    OrderMismatch {
        /// Order.
        order: OrderKey,
        /// Track and side already booked.
        booked: String,
        /// Track and side of the input.
        got: String,
    },
    /// The input is for a later trading day; the market must be rolled first.
    #[error("{market} is on trading day {current}; day {day} needs a rollover first")]
    FutureDay {
        /// Market.
        market: Market,
        /// Day of the input.
        day: u32,
        /// Current day of the market.
        current: u32,
    },
    /// The input is for a trading day that was already rolled and is no longer kept.
    #[error("{market} is on trading day {current}; day {day} was already rolled and is no longer kept")]
    PastDay {
        /// Market.
        market: Market,
        /// Day of the input.
        day: u32,
        /// Current day of the market.
        current: u32,
    },
    /// A rollover that does not move the market forward.
    #[error("cannot roll {market} from day {current} to day {to}")]
    RollBackwards {
        /// Market.
        market: Market,
        /// Current day.
        current: u32,
        /// Requested day.
        to: u32,
    },
    /// An opening lot that cannot be booked.
    #[error("opening lot for {key} rejected: {reason}")]
    InvalidSeed {
        /// Position track.
        key: PositionKey,
        /// What is wrong.
        reason: &'static str,
    },
}

/// Outcome of [`Ledger::roll`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RollOutcome {
    /// Market.
    pub market: Market,
    /// Day before the rollover; `None` when the market had no day yet.
    pub from_day: Option<u32>,
    /// Day after the rollover.
    pub to_day: u32,
    /// Books rolled.
    pub books: usize,
    /// Orders of the finished day, removed from the ledger.
    pub archived_orders: Vec<OrderPnL>,
}

/// Outcome of [`Ledger::apply_drawdown_backfill`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BackfillApplied {
    /// Kept days that took their closes.
    pub closes: usize,
    /// Tracks whose drawdown was taken again through the kept days.
    pub tracks: usize,
}

/// Figures of one level, one entry per (market, currency).
pub type ByMarketCcy = BTreeMap<(Market, Ccy), PnlFigures>;

/// Result of [`Ledger::verify`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifyReport {
    /// Rollup entries that differ from a recompute from the books.
    pub rollup: Vec<RollupMismatch>,
    /// Broken invariants of the books and their order rows, one line each.
    pub violations: Vec<String>,
}

impl VerifyReport {
    /// Whether nothing is wrong.
    pub fn is_clean(&self) -> bool {
        self.rollup.is_empty() && self.violations.is_empty()
    }
}

/// Everything a [`Ledger`] holds besides what it derives (rollup, indexes); the content of a
/// snapshot. [`Ledger::state`] and [`Ledger::restore`] are inverse.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LedgerState {
    /// Symbol positions with their class books and lots.
    pub positions: Vec<SymbolPosition>,
    /// Orders of the current trading days.
    pub orders: Vec<OrderPnL>,
    /// Current trading day of each market.
    pub days: BTreeMap<Market, u32>,
    /// ExecIDs applied, with their market and trading day.
    pub exec_seen: Vec<(Arc<str>, Market, u32)>,
    /// Trading days per market whose ExecIDs are kept.
    pub seen_days: BTreeMap<Market, BTreeSet<u32>>,
    /// Books and orders of the ended days kept, oldest first per market.
    pub history: Vec<DayBooks>,
    /// Drawdown windows of the accounts, funds, and total.
    pub node_dd: NodeWindows,
}

/// All positions, the orders of the current trading days, the kept ended days, the rollup, and
/// the drawdown windows of the accounts, funds, and total.
#[derive(Clone, Debug, Default)]
pub struct Ledger {
    settings: LedgerSettings,
    accounts: BTreeMap<FullAccount, BTreeMap<SymbolKey, SymbolPosition>>,
    orders: Orders,
    orders_by_pos: BTreeMap<PositionKey, BTreeSet<OrderKey>>,
    sym_ccy: HashMap<SymbolKey, Ccy>,
    days: BTreeMap<Market, u32>,
    exec_seen: HashMap<Arc<str>, (Market, u32)>,
    seen_days: BTreeMap<Market, BTreeSet<u32>>,
    history: BTreeMap<(Market, u32), DayBooks>,
    rollup: Rollup,
    node_dd: NodeWindows,
}

fn track_desc(pos: &PositionKey, side: Side) -> String {
    format!("{pos} {side:?}")
}

/// Effect of the fill with `exec_id` among a day's fills.
fn effect_of(fills: &[(Fill, FillEffect)], exec_id: &str) -> FillEffect {
    fills
        .iter()
        .find(|(f, _)| &*f.exec_id == exec_id)
        .map(|(_, e)| e.clone())
        .unwrap_or_default()
}

impl Ledger {
    /// Empty ledger.
    pub fn new(settings: LedgerSettings) -> Self {
        Self {
            settings,
            ..Self::default()
        }
    }

    /// Settings.
    pub fn settings(&self) -> &LedgerSettings {
        &self.settings
    }

    /// Complete state, ordered deterministically (ExecIDs by text).
    pub fn state(&self) -> LedgerState {
        let mut exec_seen: Vec<(Arc<str>, Market, u32)> =
            self.exec_seen.iter().map(|(id, (m, d))| (id.clone(), *m, *d)).collect();
        exec_seen.sort();
        LedgerState {
            positions: self.accounts.values().flat_map(|m| m.values().cloned()).collect(),
            orders: self.orders.values().cloned().collect(),
            days: self.days.clone(),
            exec_seen,
            seen_days: self.seen_days.clone(),
            history: self.history.values().cloned().collect(),
            node_dd: self.node_dd.clone(),
        }
    }

    /// Ledger holding `state`; the rollup, the currency of each symbol, and the order index are
    /// rebuilt from it.
    pub fn restore(settings: LedgerSettings, state: LedgerState) -> Ledger {
        let mut ledger = Ledger::new(settings);
        for p in state.positions {
            ledger.sym_ccy.entry(p.sym.clone()).or_insert(p.ccy);
            ledger.accounts.entry(p.account).or_default().insert(p.sym.clone(), p);
        }
        for o in state.orders {
            ledger.orders_by_pos.entry(o.pos.clone()).or_default().insert(o.key);
            ledger.orders.insert(o.key, o);
        }
        ledger.days = state.days;
        ledger.exec_seen = state.exec_seen.into_iter().map(|(id, m, d)| (id, (m, d))).collect();
        ledger.seen_days = state.seen_days;
        ledger.history = state.history.into_iter().map(|h| ((h.market, h.day), h)).collect();
        ledger.node_dd = state.node_dd;
        ledger.rollup = Rollup::from_books(ledger.books().map(|(k, _, b)| (k, b.agg())));
        ledger
    }

    /// Minor-unit decimal places of `ccy`.
    pub fn dp(&self, ccy: Ccy) -> u8 {
        self.settings.dp.dp(ccy)
    }

    /// Current trading day of `market`; `None` until the first input or [`Ledger::set_day`].
    pub fn day(&self, market: Market) -> Option<u32> {
        self.days.get(&market).copied()
    }

    /// Set the trading day of a market that has none yet; setting the current day again is a
    /// no-op. Moving an existing day uses [`Ledger::roll`].
    pub fn set_day(&mut self, market: Market, day: u32) -> Result<(), LedgerError> {
        let day = self.check_day(market, day)?;
        self.days.insert(market, day);
        self.seen_days.entry(market).or_default().insert(day);
        Ok(())
    }

    /// Whether an ExecID was applied (within the kept trading days).
    pub fn has_exec(&self, exec_id: &str) -> bool {
        self.exec_seen.contains_key(exec_id)
    }

    /// Currency booked for a symbol.
    pub fn ccy_of(&self, sym: &SymbolKey) -> Option<Ccy> {
        self.sym_ccy.get(sym).copied()
    }

    /// The day an input of `day` is booked on: `day` itself when the market is on it or has no
    /// day yet; an error for any other day.
    fn check_day(&self, market: Market, day: u32) -> Result<u32, LedgerError> {
        match self.days.get(&market).copied() {
            None => Ok(day),
            Some(current) if current == day => Ok(day),
            Some(current) if day > current => Err(LedgerError::FutureDay { market, day, current }),
            Some(current) => Err(LedgerError::PastDay { market, day, current }),
        }
    }

    fn validate_fill(&self, fill: &Fill) -> Result<(), LedgerError> {
        let bad = |reason| {
            Err(LedgerError::InvalidFill {
                exec_id: fill.exec_id.clone(),
                reason,
            })
        };
        if fill.exec_id.is_empty() {
            return bad("empty ExecID");
        }
        if fill.key.sym.symbol.is_empty() {
            return bad("empty symbol");
        }
        if fill.qty <= 0 || fill.qty > MAX_FILL_QTY {
            return bad("quantity outside 1..=MAX_FILL_QTY");
        }
        if !fill.px.is_positive() || fill.px.scale > AMOUNT_SCALE {
            return bad("price must be positive with at most AMOUNT_SCALE decimal places");
        }
        if Amount::of(&fill.px, fill.qty) != Some(fill.amount) {
            return bad("amount differs from price × quantity");
        }
        if fill.amount > Amount::from_units(MAX_FILL_NOTIONAL_UNITS) {
            return bad("notional above MAX_FILL_NOTIONAL_UNITS");
        }
        if !fill.ch.is_valid_for(self.dp(fill.ccy)) {
            return bad("fee and tax must be non-negative whole minor units of the currency");
        }
        Ok(())
    }

    fn check_ccy(&self, exec_id: &Arc<str>, sym: &SymbolKey, ccy: Ccy) -> Result<(), LedgerError> {
        match self.sym_ccy.get(sym) {
            Some(&expected) if expected != ccy => Err(LedgerError::CcyMismatch {
                exec_id: exec_id.clone(),
                sym: sym.clone(),
                expected,
                got: ccy,
            }),
            _ => Ok(()),
        }
    }

    fn check_order(&self, key: &OrderKey, pos: &PositionKey, side: Side) -> Result<(), LedgerError> {
        match self.orders.get(key) {
            Some(o) if o.pos != *pos || o.side != side => Err(LedgerError::OrderMismatch {
                order: *key,
                booked: track_desc(&o.pos, o.side),
                got: track_desc(pos, side),
            }),
            _ => Ok(()),
        }
    }

    fn book_entry(&mut self, key: &PositionKey, ccy: Ccy, day: u32) -> &mut ClassBook {
        self.sym_ccy.entry(key.sym.clone()).or_insert(ccy);
        self.accounts
            .entry(key.account)
            .or_default()
            .entry(key.sym.clone())
            .or_insert_with(|| SymbolPosition {
                account: key.account,
                sym: key.sym.clone(),
                ccy,
                classes: BTreeMap::new(),
            })
            .classes
            .entry(key.class)
            .or_insert_with(|| ClassBook::new(day))
    }

    /// Whether the books of `market` at the end of `day` are kept and the ExecIDs of that day are
    /// still known, so a late fill of the day can be applied.
    pub fn keeps_day(&self, market: Market, day: u32) -> bool {
        self.history.contains_key(&(market, day)) && self.seen_days.get(&market).is_some_and(|d| d.contains(&day))
    }

    fn mark_seen(&mut self, fill: &Fill) {
        let market = fill.key.market();
        self.exec_seen.insert(fill.exec_id.clone(), (market, fill.trading_day));
        self.seen_days.entry(market).or_default().insert(fill.trading_day);
    }

    /// Apply one fill: FIFO with charges, order attribution, and the rollup delta. A fill that
    /// arrives after a fill of its track with a higher ExecID sequence, or a fill of a kept
    /// earlier day, rebuilds its track ([`Applied::Recomputed`]).
    pub fn apply_fill(&mut self, fill: &Fill) -> Result<Applied, LedgerError> {
        self.validate_fill(fill)?;
        if self.exec_seen.contains_key(&fill.exec_id) {
            return Ok(Applied::Duplicate);
        }
        let market = fill.key.market();
        let today = match self.check_day(market, fill.trading_day) {
            Ok(d) => d,
            Err(LedgerError::PastDay { .. }) if self.keeps_day(market, fill.trading_day) => {
                return self.apply_late(fill);
            }
            Err(e) => {
                return Err(e);
            }
        };
        self.check_ccy(&fill.exec_id, &fill.key.sym, fill.ccy)?;
        let okey = fill.order_key();
        self.check_order(&okey, &fill.key, fill.side)?;

        self.days.insert(market, today);
        let dp = self.dp(fill.ccy);
        let book = self.book_entry(&fill.key, fill.ccy, today);
        if fill.exec_seq < book.last_exec_seq && book.can_replay() {
            return Ok(self.apply_out_of_order(fill, dp));
        }
        let book_day = book.day;
        let before = book.agg();
        let effect = book.apply_fill(fill, dp);
        let delta = book.agg() - before;

        order_on_fill(&mut self.orders, fill);
        attribute(&mut self.orders, fill, &effect, book_day);
        self.orders_by_pos.entry(fill.key.clone()).or_default().insert(okey);
        self.rollup.apply_delta(&fill.key, &delta);
        self.mark_seen(fill);
        Ok(Applied::Fill(Box::new(effect)))
    }

    /// A fill of the current day with a lower ExecID sequence than one already applied to its
    /// track: the track's day is rebuilt in ExecID order.
    fn apply_out_of_order(&mut self, fill: &Fill, dp: u8) -> Applied {
        let key = fill.key.clone();
        let (day, fifo_rev, fills, basis_closes, delta) = {
            let Some(book) = self.book_mut(&key) else {
                return Applied::Duplicate;
            };
            let before = book.agg();
            book.insert_fill(fill);
            let effects = book.replay_day(dp);
            book.fifo_rev = book.fifo_rev.saturating_add(1);
            let fills: Vec<(Fill, FillEffect)> = book.day_fills.iter().cloned().zip(effects).collect();
            (
                book.day,
                book.fifo_rev,
                fills,
                book.basis_closes.clone(),
                book.agg() - before,
            )
        };
        order_on_fill(&mut self.orders, fill);
        self.orders_by_pos
            .entry(key.clone())
            .or_default()
            .insert(fill.order_key());
        reattribute(&mut self.orders, &key, day, &fills);
        self.rollup.apply_delta(&key, &delta);
        self.mark_seen(fill);
        let effect = effect_of(&fills, &fill.exec_id);
        Applied::Recomputed(Box::new(Recomputed {
            effect,
            days: vec![DayRecompute {
                day,
                fifo_rev,
                current: true,
                fills,
                basis_closes,
            }],
        }))
    }

    /// A fill of a kept earlier day: its track is rebuilt on that day, on every kept day after
    /// it, and on the current day, each from the lots and the drawdown (with the adverse point
    /// and the point of its close) the day before ended with; the drawdown windows of the
    /// accounts, funds, and total take every close from the fill's day on again.
    fn apply_late(&mut self, fill: &Fill) -> Result<Applied, LedgerError> {
        let market = fill.key.market();
        let first = fill.trading_day;
        let current = self.day(market).unwrap_or(first);
        let past = || LedgerError::PastDay {
            market,
            day: first,
            current,
        };
        self.check_ccy(&fill.exec_id, &fill.key.sym, fill.ccy)?;
        let key = fill.key.clone();
        let okey = fill.order_key();
        if let Some(o) = self.history.get(&(market, first)).and_then(|h| h.orders.get(&okey)) {
            if o.pos != key || o.side != fill.side {
                return Err(LedgerError::OrderMismatch {
                    order: okey,
                    booked: track_desc(&o.pos, o.side),
                    got: track_desc(&key, fill.side),
                });
            }
        }
        let days: Vec<u32> = self
            .history
            .range((market, first)..(market, current))
            .map(|(k, _)| k.1)
            .collect();
        let replayable = days
            .iter()
            .all(|d| self.history[&(market, *d)].book(&key).is_none_or(ClassBook::can_replay));
        if days.first() != Some(&first) || !replayable || self.book(&key).is_some_and(|b| !b.can_replay()) {
            return Err(past());
        }
        let dp = self.dp(fill.ccy);
        let mut out: Vec<DayRecompute> = Vec::with_capacity(days.len() + 1);
        // The track at the end of the previous day, with the drawdown it carried out of that day.
        let mut prev: Option<(ClassBook, DrawdownTrack)> = None;
        for d in days {
            let Some(rec) = self.history.get_mut(&(market, d)) else {
                return Err(past());
            };
            let mut book = rec.book(&key).cloned().unwrap_or_else(|| ClassBook::new(d));
            let effects = match &prev {
                None => {
                    book.insert_fill(fill);
                    book.replay_day(dp)
                }
                Some((p, carried)) => book.restart_from(p, *carried, dp),
            };
            book.fifo_rev = book.fifo_rev.saturating_add(1);
            let fills: Vec<(Fill, FillEffect)> = book.day_fills.iter().cloned().zip(effects).collect();
            if prev.is_none() {
                order_on_fill(&mut rec.orders, fill);
            }
            reattribute(&mut rec.orders, &key, d, &fills);
            rec.put_book(&key, fill.ccy, book.clone());
            out.push(DayRecompute {
                day: d,
                fifo_rev: book.fifo_rev,
                current: false,
                fills,
                basis_closes: book.basis_closes.clone(),
            });
            let carried = rec.carried(&book, &key.sym);
            prev = Some((book, carried));
        }
        let Some((prev, carried)) = prev else {
            return Err(past());
        };
        let (fifo_rev, fills, basis_closes, delta) = {
            let book = self.book_entry(&key, fill.ccy, current);
            let before = book.agg();
            let effects = book.restart_from(&prev, carried, dp);
            book.fifo_rev = book.fifo_rev.saturating_add(1);
            let fills: Vec<(Fill, FillEffect)> = book.day_fills.iter().cloned().zip(effects).collect();
            (book.fifo_rev, fills, book.basis_closes.clone(), book.agg() - before)
        };
        reattribute(&mut self.orders, &key, current, &fills);
        self.rollup.apply_delta(&key, &delta);
        self.mark_seen(fill);
        self.redo_node_dd(market, first);
        out.push(DayRecompute {
            day: current,
            fifo_rev,
            current: true,
            fills,
            basis_closes,
        });
        let effect = effect_of(&out[0].fills, &fill.exec_id);
        Ok(Applied::Recomputed(Box::new(Recomputed { effect, days: out })))
    }

    /// The drawdown windows of the accounts, funds, and total of `market` taken again from the
    /// close of the kept day `from` on: each kept day from `from` starts from the windows the day
    /// before ended with and takes its adverse point and its close (a day without closes takes
    /// neither), and the current windows are those after the last kept day's close.
    fn redo_node_dd(&mut self, market: Market, from: u32) {
        let days: Vec<u32> = self.kept_days(market).into_iter().filter(|d| *d >= from).collect();
        let Some(first) = days.first() else {
            return;
        };
        let mut windows = self.history[&(market, *first)].node_dd.clone();
        for (i, d) in days.iter().enumerate() {
            let Some(rec) = self.history.get_mut(&(market, *d)) else {
                continue;
            };
            if i > 0 {
                rec.node_dd = windows.clone();
            }
            if rec.closes.is_some() {
                drawdown::close_nodes(&mut windows, market, *d, rec.close_points());
            }
        }
        self.node_dd.retain(|(_, m, _), _| *m != market);
        self.node_dd.extend(windows);
    }

    /// The drawdown of every track of `sym` taken again after its close of the kept day `from`
    /// changed: every following kept day and the current day start from the drawdown the day
    /// before ended with, with its adverse point and the point of its close, and apply their own
    /// steps again.
    fn redo_track_dd(&mut self, sym: &SymbolKey, from: u32) {
        let market = sym.market;
        let days: Vec<u32> = self.kept_days(market).into_iter().filter(|d| *d >= from).collect();
        let keys: Vec<PositionKey> = self
            .history
            .get(&(market, from))
            .map(|h| {
                h.positions
                    .values()
                    .filter(|p| p.sym == *sym)
                    .flat_map(|p| p.classes.keys().map(|c| PositionKey::new(p.account, p.sym.clone(), *c)))
                    .collect()
            })
            .unwrap_or_default();
        for key in keys {
            let mut carried: Option<DrawdownTrack> = None;
            for d in &days {
                let Some(DayBooks {
                    positions,
                    closes,
                    extremes,
                    ..
                }) = self.history.get_mut(&(market, *d))
                else {
                    carried = None;
                    continue;
                };
                let book = positions
                    .get_mut(&(key.account, key.sym.clone()))
                    .and_then(|p| p.classes.get_mut(&key.class));
                carried = book.map(|book| {
                    if let Some(c) = carried {
                        book.redo_dd(c);
                    }
                    carried_out(book, sym, closes.as_ref(), extremes.as_ref())
                });
            }
            if let (Some(c), Some(book)) = (carried, self.book_mut(&key)) {
                book.redo_dd(c);
            }
        }
    }

    /// The close of `sym` on the kept day `day` is `px` (a corrected close): the day keeps it, and
    /// the drawdown of the symbol's tracks and of the market's accounts, funds, and total takes
    /// every close from that day on again, each after the day's adverse point (which the close
    /// does not change). Returns whether the day is kept with its closes.
    pub fn correct_close(&mut self, sym: &SymbolKey, day: u32, px: Price) -> bool {
        let Some(closes) = self.history.get_mut(&(sym.market, day)).and_then(|h| h.closes.as_mut()) else {
            return false;
        };
        closes.insert(sym.clone(), px);
        self.redo_track_dd(sym, day);
        self.redo_node_dd(sym.market, day);
        true
    }

    /// The kept days of `market` without closes (kept by a state written before closes were
    /// kept), ascending.
    pub fn days_without_closes(&self, market: Market) -> Vec<u32> {
        self.history
            .values()
            .filter(|h| h.market == market && h.closes.is_none())
            .map(|h| h.day)
            .collect()
    }

    /// The drawdown backfill of `market` from its kept day `from_day` on ([`super::backfill`]):
    /// `tracks` and `nodes` are what the tracks start `from_day` with and the node windows before
    /// its close, and `closes` the closes of the kept days without closes.
    ///
    /// 1. Every kept day listed in `closes` that has no closes takes them.
    /// 2. Every track with a book on a kept day from `from_day` on starts from its entry of
    ///    `tracks` (none without one). On each kept day in turn, a day that just took its closes
    ///    gets its steps at a daily granularity from its book ([`drawdown::day_steps`]: the
    ///    opening and the closing position, the realized PnL of the earlier days and to date); the
    ///    day's drawdown is taken again from what the track carries in ([`ClassBook::redo_dd`]),
    ///    and the drawdown with the day's adverse point and close point is what it carries into
    ///    the next day. A day without the track's book carries nothing. The current day's book
    ///    then takes its own steps again from what the last kept day carries.
    /// 3. `nodes` become the windows before the close of `from_day`, and every close from that day
    ///    on is taken again (the market's current windows are the result).
    ///
    /// Applied live and in a replay with the same inputs, it gives the same state.
    pub fn apply_drawdown_backfill(
        &mut self,
        market: Market,
        from_day: u32,
        closes: &BTreeMap<u32, Closes>,
        tracks: &BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
        nodes: &NodeWindows,
    ) -> BackfillApplied {
        let mut filled = BTreeSet::new();
        for (day, c) in closes {
            if let Some(h) = self.history.get_mut(&(market, *day)).filter(|h| h.closes.is_none()) {
                h.closes = Some(c.clone());
                filled.insert(*day);
            }
        }
        let days: Vec<u32> = self.kept_days(market).into_iter().filter(|d| *d >= from_day).collect();
        let keys: BTreeSet<(PositionKey, Ccy)> = days
            .iter()
            .filter_map(|d| self.history.get(&(market, *d)))
            .flat_map(|h| {
                h.positions.values().flat_map(|p| {
                    p.classes
                        .keys()
                        .map(move |c| (PositionKey::new(p.account, p.sym.clone(), *c), p.ccy))
                })
            })
            .collect();
        for key in &keys {
            let (k, _) = key;
            let mut carried = tracks.get(key).copied().unwrap_or_default();
            for d in &days {
                let Some(DayBooks {
                    positions,
                    closes: day_closes,
                    extremes,
                    ..
                }) = self.history.get_mut(&(market, *d))
                else {
                    carried = DrawdownTrack::default();
                    continue;
                };
                let Some(book) = positions
                    .get_mut(&(k.account, k.sym.clone()))
                    .and_then(|p| p.classes.get_mut(&k.class))
                else {
                    carried = DrawdownTrack::default();
                    continue;
                };
                if filled.contains(d) {
                    book.dd_start.clear();
                    book.dd_steps = drawdown::day_steps(
                        book.q_open,
                        book.qty(),
                        book.cum.realized,
                        book.flat_s(),
                        carried.window.is_some(),
                    );
                }
                book.redo_dd(carried);
                carried = carried_out(book, &k.sym, day_closes.as_ref(), extremes.as_ref());
            }
            if let Some(book) = self.book_mut(k) {
                book.redo_dd(carried);
            }
        }
        if let Some(h) = self.history.get_mut(&(market, from_day)) {
            h.node_dd = nodes
                .iter()
                .filter(|((_, m, _), _)| *m == market)
                .map(|(k, w)| (*k, *w))
                .collect();
        }
        self.redo_node_dd(market, from_day);
        BackfillApplied {
            closes: filled.len(),
            tracks: keys.len(),
        }
    }

    /// The drawdown of `market` measured again with the daily price ranges from `from_day` on
    /// ([`super::rebase`]): `extremes` become the price ranges of the kept days they list (an empty
    /// entry: none), then `tracks` and `nodes`, what the tracks start `from_day` with and the node
    /// windows before its close, are taken through the kept days to the current day as by
    /// [`Ledger::apply_drawdown_backfill`] without closes to fill (every kept day keeps its own
    /// steps and takes its adverse point and close again). When the market keeps no day from
    /// `from_day` on, every current book of the market starts its day from its entry of `tracks`
    /// (none without one) and `nodes` become the market's windows. Applied live and in a replay
    /// with the same inputs, it gives the same state.
    pub fn apply_drawdown_rebase(
        &mut self,
        market: Market,
        from_day: u32,
        extremes: &BTreeMap<u32, Extremes>,
        tracks: &BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
        nodes: &NodeWindows,
    ) -> BackfillApplied {
        for (day, e) in extremes {
            if let Some(h) = self.history.get_mut(&(market, *day)) {
                h.extremes = (!e.is_empty()).then(|| e.clone());
            }
        }
        if self.kept_days(market).iter().any(|d| *d >= from_day) {
            return self.apply_drawdown_backfill(market, from_day, &BTreeMap::new(), tracks, nodes);
        }
        let keys: Vec<(PositionKey, Ccy)> = self
            .books()
            .filter(|(k, _, _)| k.market() == market)
            .map(|(k, ccy, _)| (k, ccy))
            .collect();
        for (k, ccy) in &keys {
            let carried = tracks.get(&(k.clone(), *ccy)).copied().unwrap_or_default();
            if let Some(book) = self.book_mut(k) {
                book.redo_dd(carried);
            }
        }
        self.node_dd.retain(|(_, m, _), _| *m != market);
        self.node_dd.extend(
            nodes
                .iter()
                .filter(|((_, m, _), _)| *m == market)
                .map(|(k, w)| (*k, *w)),
        );
        BackfillApplied {
            closes: 0,
            tracks: keys.len(),
        }
    }

    fn book_mut(&mut self, key: &PositionKey) -> Option<&mut ClassBook> {
        self.accounts
            .get_mut(&key.account)?
            .get_mut(&key.sym)?
            .classes
            .get_mut(&key.class)
    }

    /// Record an order status change without a fill.
    pub fn apply_order_event(&mut self, ev: &OrderEvent) -> Result<(), LedgerError> {
        let market = ev.pos.market();
        let today = self.check_day(market, ev.key.trading_day)?;
        self.check_order(&ev.key, &ev.pos, ev.side)?;
        self.days.insert(market, today);
        let order = self
            .orders
            .entry(ev.key)
            .or_insert_with(|| OrderPnL::new(ev.key, ev.pos.clone(), ev.side));
        order.status = ev.status;
        order.order_qty = ev.order_qty;
        order.cum_qty = order.cum_qty.max(ev.cum_qty);
        if ev.px.is_some() {
            order.px = ev.px;
        }
        self.orders_by_pos.entry(ev.pos.clone()).or_default().insert(ev.key);
        Ok(())
    }

    /// Whether `lot` can be booked on `key` in `ccy` as an opening lot; the market's current day.
    fn check_seed(&self, key: &PositionKey, ccy: Ccy, lot: &Lot) -> Result<u32, LedgerError> {
        let bad = |reason| {
            Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason,
            })
        };
        let Some(today) = self.day(key.market()) else {
            return bad("the market has no trading day yet");
        };
        if lot.open_day >= today {
            return bad("the lot must be from an earlier trading day");
        }
        if lot.qty == 0 || lot.qty.saturating_abs() > MAX_FILL_QTY {
            return bad("quantity outside 1..=MAX_FILL_QTY");
        }
        if !lot.px.is_positive() || lot.px.scale > AMOUNT_SCALE {
            return bad("price must be positive with at most AMOUNT_SCALE decimal places");
        }
        if !lot.ch.is_valid_for(self.dp(ccy)) {
            return bad("fee and tax must be non-negative whole minor units of the currency");
        }
        if let Some(existing) = self.sym_ccy.get(&key.sym) {
            if *existing != ccy {
                return bad("currency differs from the one booked for the symbol");
            }
        }
        if self
            .book(key)
            .is_some_and(|b| b.qty() != 0 && b.qty().signum() != lot.qty.signum())
        {
            return bad("the lot is on the other side of the existing lots");
        }
        Ok(today)
    }

    /// Book an opening lot opened on an earlier trading day. The market's day must be set and
    /// after the lot's day, and the lot must be on the same side as the track's existing lots.
    pub fn seed_lot(&mut self, key: &PositionKey, ccy: Ccy, lot: Lot) -> Result<(), LedgerError> {
        let today = self.check_seed(key, ccy, &lot)?;
        let book = self.book_entry(key, ccy, today);
        let before = book.agg();
        book.seed(lot);
        let delta = book.agg() - before;
        self.rollup.apply_delta(key, &delta);
        Ok(())
    }

    /// Book `lots` (opened on an earlier trading day) at `basis` per share without fee or tax:
    /// each keeps its identity, opening order, opening day, and quantity, and enters as an opening
    /// lot ([`Ledger::seed_lot`]); lots booked while flat start a round. Every lot is checked
    /// before any is booked.
    pub fn open_at_basis(
        &mut self,
        key: &PositionKey,
        ccy: Ccy,
        lots: Vec<Lot>,
        basis: &Price,
    ) -> Result<(), LedgerError> {
        let lots: Vec<Lot> = lots
            .into_iter()
            .map(|l| Lot {
                px: *basis,
                ch: Charges::ZERO,
                ..l
            })
            .collect();
        if lots.is_empty() {
            return Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason: "no lot to book",
            });
        }
        for lot in &lots {
            self.check_seed(key, ccy, lot)?;
        }
        if lots.iter().any(|l| l.qty.signum() != lots[0].qty.signum()) {
            return Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason: "the lots are not all on one side",
            });
        }
        for lot in lots {
            self.seed_lot(key, ccy, lot)?;
        }
        Ok(())
    }

    /// Whether `qty` long shares can be taken out of `key` without a fill: the track holds them
    /// and has no fill on its current day (its day must stay rebuildable from its opening lots).
    /// The minor-unit places of the track's currency.
    fn check_take(&self, key: &PositionKey, qty: Qty) -> Result<u8, LedgerError> {
        let bad = |reason| {
            Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason,
            })
        };
        let (Some(ccy), Some(book)) = (self.sym_ccy.get(&key.sym).copied(), self.book(key)) else {
            return bad("the account holds no position in the symbol");
        };
        if book.fills > 0 || !book.day_fills.is_empty() {
            return bad("the track has fills on its current trading day");
        }
        if qty <= 0 || book.qty() < qty {
            return bad("the track holds fewer long shares");
        }
        Ok(self.dp(ccy))
    }

    /// Take `qty` shares out of the long track `key` (a transfer out of the account), oldest lots
    /// first, at their own cost ([`ClassBook::take_out`]). Only a track without a fill on its
    /// current day. Returns the lots taken.
    pub fn unseed(&mut self, key: &PositionKey, qty: Qty) -> Result<Vec<Lot>, LedgerError> {
        let dp = self.check_take(key, qty)?;
        let Some(book) = self.book_mut(key) else {
            return Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason: "the account holds no position in the symbol",
            });
        };
        let before = book.agg();
        let taken = book.take_out(qty, dp);
        let delta = book.agg() - before;
        self.rollup.apply_delta(key, &delta);
        Ok(taken)
    }

    /// Take `qty` shares out of the long track `key` at `basis` per share, oldest lots first, as
    /// the close `close_id` ([`ClassBook::close_at_basis`]): the round closes at the basis and
    /// the difference to the lots' cost is realized into the totals of earlier days; the rollup
    /// follows. Only a track without a fill on its current day. Returns the lots taken, at their
    /// own cost, and the realized PnL.
    pub fn close_at_basis(
        &mut self,
        key: &PositionKey,
        qty: Qty,
        basis: &Price,
        close_id: &str,
    ) -> Result<(Vec<Lot>, Amount), LedgerError> {
        let bad = |reason| {
            Err(LedgerError::InvalidSeed {
                key: key.clone(),
                reason,
            })
        };
        if !basis.is_positive() || basis.scale > AMOUNT_SCALE {
            return bad("the basis must be positive with at most AMOUNT_SCALE decimal places");
        }
        if close_id.is_empty() {
            return bad("the close needs an identity");
        }
        let dp = self.check_take(key, qty)?;
        let Some(book) = self.book_mut(key) else {
            return bad("the account holds no position in the symbol");
        };
        let before = book.agg();
        let out = book.close_at_basis(qty, basis, close_id, dp);
        let delta = book.agg() - before;
        self.rollup.apply_delta(key, &delta);
        Ok(out)
    }

    /// Roll `market` to trading day `to_day` with `closes` and `extremes`, the closes and the
    /// price ranges of the ending day: the books and orders of the ending day are kept with the
    /// closes, the ranges, and the node windows ([`LedgerSettings::history_days`]); the drawdown
    /// window of every track of the market and of every account, fund, and the total takes the
    /// day's adverse point and then its close ([`super::drawdown`]); every book of the market
    /// starts the new day, the rollup follows, and the market's orders are removed and returned.
    /// ExecIDs of the market's trading days beyond the last [`LedgerSettings::exec_keep_days`] are
    /// forgotten. A market without a day yet takes `to_day` and no close.
    pub fn roll(
        &mut self,
        market: Market,
        to_day: u32,
        closes: &Closes,
        extremes: &Extremes,
    ) -> Result<RollOutcome, LedgerError> {
        let Some(current) = self.day(market) else {
            self.days.insert(market, to_day);
            self.seen_days.entry(market).or_default().insert(to_day);
            return Ok(RollOutcome {
                market,
                from_day: None,
                to_day,
                books: 0,
                archived_orders: Vec::new(),
            });
        };
        if to_day <= current {
            return Err(LedgerError::RollBackwards {
                market,
                current,
                to: to_day,
            });
        }
        if self.settings.history_days > 0 {
            let positions = self
                .accounts
                .values()
                .flat_map(|syms| syms.values())
                .filter(|p| p.sym.market == market)
                .map(|p| ((p.account, p.sym.clone()), p.clone()))
                .collect();
            let orders = self
                .orders
                .iter()
                .filter(|(_, o)| o.pos.market() == market)
                .map(|(k, o)| (*k, o.clone()))
                .collect();
            let node_dd = self
                .node_dd
                .iter()
                .filter(|((_, m, _), _)| *m == market)
                .map(|(k, w)| (*k, *w))
                .collect();
            let kept = (!extremes.is_empty()).then(|| extremes.clone());
            self.history.insert(
                (market, current),
                DayBooks {
                    market,
                    day: current,
                    positions,
                    orders,
                    closes: Some(closes.clone()),
                    extremes: kept,
                    node_dd,
                },
            );
        }
        let keep = i64::from(self.settings.history_days);
        self.history
            .retain(|(m, d), _| *m != market || days_between(*d, to_day).is_some_and(|n| n <= keep));
        let mut books = 0;
        let mut points = Vec::new();
        for p in self
            .accounts
            .values_mut()
            .flat_map(|syms| syms.values_mut())
            .filter(|p| p.sym.market == market)
        {
            for book in p.classes.values_mut() {
                let s = drawdown::close_s(book, &p.sym, closes);
                let s_adv = drawdown::adverse_s(book, &p.sym, extremes);
                book.close_dd(s, s_adv);
                points.push(TrackClose::new(p.account, p.ccy, s, s_adv));
                book.roll(to_day);
                books += 1;
            }
        }
        drawdown::close_nodes(&mut self.node_dd, market, current, points);
        self.rollup.roll_market(market);
        let keys: Vec<OrderKey> = self
            .orders
            .iter()
            .filter(|(_, o)| o.pos.market() == market)
            .map(|(k, _)| *k)
            .collect();
        let archived_orders = keys.iter().filter_map(|k| self.orders.remove(k)).collect();
        self.orders_by_pos.retain(|k, _| k.market() != market);
        self.days.insert(market, to_day);
        let kept = self.seen_days.entry(market).or_default();
        kept.insert(current);
        kept.insert(to_day);
        while kept.len() > self.settings.exec_keep_days.max(1) {
            kept.pop_first();
        }
        if let Some(&oldest) = kept.first() {
            self.exec_seen.retain(|_, (m, day)| *m != market || *day >= oldest);
        }
        Ok(RollOutcome {
            market,
            from_day: Some(current),
            to_day,
            books,
            archived_orders,
        })
    }

    // ========== Reads ==========

    /// Accounts with at least one position track.
    pub fn accounts(&self) -> impl Iterator<Item = &FullAccount> {
        self.accounts.keys()
    }

    /// Funds with at least one position track.
    pub fn funds(&self) -> BTreeSet<FundId> {
        self.accounts.keys().map(|a| a.fund).collect()
    }

    /// Number of accounts of a fund with at least one position track.
    pub fn fund_accounts(&self, fund: &FundId) -> usize {
        self.accounts.keys().filter(|a| a.fund == *fund).count()
    }

    /// Symbol positions of an account.
    pub fn positions_of(&self, account: &FullAccount) -> impl Iterator<Item = &SymbolPosition> {
        self.accounts.get(account).into_iter().flat_map(|m| m.values())
    }

    /// Every position track with its currency.
    pub fn books(&self) -> impl Iterator<Item = (PositionKey, Ccy, &ClassBook)> {
        self.accounts.values().flat_map(|m| m.values()).flat_map(|p| {
            p.classes
                .iter()
                .map(move |(class, book)| (PositionKey::new(p.account, p.sym.clone(), *class), p.ccy, book))
        })
    }

    /// One position track.
    pub fn book(&self, key: &PositionKey) -> Option<&ClassBook> {
        self.accounts.get(&key.account)?.get(&key.sym)?.classes.get(&key.class)
    }

    /// One order of a current trading day.
    pub fn order(&self, key: &OrderKey) -> Option<&OrderPnL> {
        self.orders.get(key)
    }

    /// Orders of the current trading days.
    pub fn orders(&self) -> impl Iterator<Item = &OrderPnL> {
        self.orders.values()
    }

    /// Orders of one position track, by key.
    pub fn orders_of(&self, pos: &PositionKey) -> impl Iterator<Item = &OrderPnL> {
        self.orders_by_pos
            .get(pos)
            .into_iter()
            .flat_map(|keys| keys.iter().filter_map(|k| self.orders.get(k)))
    }

    /// Fund and total rollup.
    pub fn rollup(&self) -> &Rollup {
        &self.rollup
    }

    /// Drawdown of one position track: the window of its running round as of the last close (and
    /// the round's start), and the round that ended on its trading day.
    pub fn track_drawdown(&self, key: &PositionKey) -> Option<&DrawdownTrack> {
        self.book(key).map(|b| &b.dd)
    }

    /// Drawdown windows of every account, fund, and the total, per market and currency, as of the
    /// last close of each market.
    pub fn node_windows(&self) -> &NodeWindows {
        &self.node_dd
    }

    /// Drawdown window of `node` in `market` and `ccy`; `None` before its first close.
    pub fn node_window(&self, node: DrawdownNode, market: Market, ccy: Ccy) -> Option<&DrawdownWindow> {
        self.node_dd.get(&(node, market, ccy))
    }

    /// Drawdown window of one account in `market` and `ccy`.
    pub fn account_window(&self, account: &FullAccount, market: Market, ccy: Ccy) -> Option<&DrawdownWindow> {
        self.node_window(DrawdownNode::Account(*account), market, ccy)
    }

    /// Drawdown window of one fund in `market` and `ccy`.
    pub fn fund_window(&self, fund: &FundId, market: Market, ccy: Ccy) -> Option<&DrawdownWindow> {
        self.node_window(DrawdownNode::Fund(*fund), market, ccy)
    }

    /// Drawdown window of the total in `market` and `ccy`.
    pub fn total_window(&self, market: Market, ccy: Ccy) -> Option<&DrawdownWindow> {
        self.node_window(DrawdownNode::Total, market, ccy)
    }

    /// Books and orders of `market` at the end of its kept day `day`.
    pub fn kept_day(&self, market: Market, day: u32) -> Option<&DayBooks> {
        self.history.get(&(market, day))
    }

    /// Kept ended days of `market`, ascending.
    pub fn kept_days(&self, market: Market) -> Vec<u32> {
        self.history
            .keys()
            .filter(|(m, _)| *m == market)
            .map(|(_, d)| *d)
            .collect()
    }

    /// The price ranges of `market` frozen for its kept day `day` ([`DayBooks::extremes`]); empty
    /// when the day is not kept or had none.
    pub fn kept_extremes(&self, market: Market, day: u32) -> Extremes {
        self.history
            .get(&(market, day))
            .and_then(|h| h.extremes.clone())
            .unwrap_or_default()
    }

    /// A ledger holding only the books and orders of `market` at the end of its kept day `day`,
    /// and the drawdown windows of its accounts, funds, and total before the day's close, for the
    /// figures of that day; the day's price ranges, which its close points need with it, are
    /// [`Ledger::kept_extremes`].
    pub fn day_ledger(&self, market: Market, day: u32) -> Option<Ledger> {
        let rec = self.history.get(&(market, day))?;
        let settings = LedgerSettings {
            history_days: 0,
            ..self.settings.clone()
        };
        let state = LedgerState {
            positions: rec.positions.values().cloned().collect(),
            orders: rec.orders.values().cloned().collect(),
            days: BTreeMap::from([(market, day)]),
            node_dd: rec.node_dd.clone(),
            ..LedgerState::default()
        };
        Some(Ledger::restore(settings, state))
    }

    /// The kept order of `market` with `order_id` on its newest kept day.
    pub fn kept_order_mut(&mut self, market: Market, order_id: u64) -> Option<&mut OrderPnL> {
        self.history
            .range_mut((market, 0)..=(market, u32::MAX))
            .rev()
            .find_map(|(_, rec)| rec.orders.values_mut().find(|o| o.key.order_id == order_id))
    }

    /// Figures of one position track.
    pub fn symbol_figures<M: MarkSource + ?Sized>(&self, key: &PositionKey, marks: &M) -> Option<PnlFigures> {
        self.book(key).map(|b| calc::day_figures(b, &marks.marks(&key.sym)))
    }

    /// Order level of one position track: the carry row, then each order of the day by key.
    pub fn order_rows<M: MarkSource + ?Sized>(&self, key: &PositionKey, marks: &M) -> Vec<(OrderRow, PnlFigures)> {
        let mk = marks.marks(&key.sym);
        let mut rows = Vec::new();
        if let Some(book) = self.book(key) {
            rows.push((OrderRow::Carry, calc::carry_figures(book, &mk)));
        }
        rows.extend(
            self.orders_of(key)
                .map(|o| (OrderRow::Order(o.key), calc::order_figures(o, &mk.m))),
        );
        rows
    }

    /// Figures of one order.
    pub fn order_figures<M: MarkSource + ?Sized>(&self, key: &OrderKey, marks: &M) -> Option<PnlFigures> {
        let o = self.orders.get(key)?;
        Some(calc::order_figures(o, &marks.marks(&o.pos.sym).m))
    }

    /// Figures of one account, per (market, currency).
    pub fn account_figures<M: MarkSource + ?Sized>(&self, account: &FullAccount, marks: &M) -> ByMarketCcy {
        let mut out = ByMarketCcy::new();
        for p in self.positions_of(account) {
            let mk = marks.marks(&p.sym);
            for book in p.classes.values() {
                *out.entry((p.sym.market, p.ccy)).or_default() += calc::day_figures(book, &mk);
            }
        }
        out
    }

    /// Figures of one fund, per (market, currency), from the rollup.
    pub fn fund_figures<M: MarkSource + ?Sized>(&self, fund: &FundId, marks: &M) -> ByMarketCcy {
        self.rollup_figures(self.rollup.fund_entries(fund), marks)
    }

    /// Figures of the whole book, per (market, currency), from the rollup.
    pub fn total_figures<M: MarkSource + ?Sized>(&self, marks: &M) -> ByMarketCcy {
        self.rollup_figures(self.rollup.total_entries(), marks)
    }

    fn rollup_figures<'a, I, M>(&self, entries: I, marks: &M) -> ByMarketCcy
    where
        I: Iterator<Item = (&'a SymbolKey, TradeClass, &'a SymbolAgg)>,
        M: MarkSource + ?Sized,
    {
        let mut out = ByMarketCcy::new();
        for (sym, _, agg) in entries {
            let Some(ccy) = self.sym_ccy.get(sym) else {
                continue;
            };
            *out.entry((sym.market, *ccy)).or_default() += calc::agg_figures(agg, &marks.marks(sym));
        }
        out
    }

    /// Compare the rollup with a recompute from the books, and check invariants I1–I5 of every
    /// position track, the sign and charges of its lots, that its round runs exactly while the
    /// position is not flat, on the position's side, that its drawdown window runs only while the
    /// position is not flat (a held position may wait for its first close), that its drawdown is
    /// the opening drawdown with the day's steps, and that every window has its peak at or above
    /// its base and a drawdown not below zero.
    pub fn verify<M: MarkSource + ?Sized>(&self, marks: &M) -> VerifyReport {
        let recomputed = Rollup::from_books(self.books().map(|(k, _, b)| (k, b.agg())));
        let mut violations = Vec::new();
        for (key, ccy, book) in self.books() {
            let mk = marks.marks(&key.sym);
            let sym = calc::day_figures(book, &mk);
            let rows: PnlFigures = self.order_rows(&key, marks).into_iter().map(|(_, f)| f).sum();
            if rows != sym {
                violations.push(format!(
                    "{key}: order rows {rows:?} differ from the track {sym:?} (I1-I4)"
                ));
            }
            let u_start = calc::u_start(&book.agg(), &mk.m_prev);
            if sym.day_net != sym.realized + sym.unrealized - u_start {
                violations.push(format!(
                    "{key}: day_net {} != realized {} + unrealized {} - U_start {} (I5)",
                    sym.day_net, sym.realized, sym.unrealized, u_start
                ));
            }
            let sign = book.qty().signum();
            if book.lots.iter().any(|l| l.qty == 0 || l.qty.signum() != sign) {
                violations.push(format!("{key}: lots are not all on one side"));
            }
            let r = &book.round;
            if r.side != side_of(book.qty()) || (!r.is_running() && (r.since_day != 0 || !r.lc.is_empty())) {
                violations.push(format!(
                    "{key}: round {r:?} does not follow the position {}",
                    book.qty()
                ));
            }
            let dp = self.dp(ccy);
            if book.lots.iter().any(|l| !l.ch.is_valid_for(dp)) {
                violations.push(format!(
                    "{key}: a lot holds charges that are negative or not whole minor units"
                ));
            }
            if book.lots.iter().map(|l| l.qty).sum::<Qty>() != book.qty()
                || book.lots.iter().map(Lot::cost).sum::<Amount>() != book.cost()
            {
                violations.push(format!("{key}: running totals differ from the lots"));
            }
            violations.extend(dd_violations(book).into_iter().map(|v| format!("{key}: {v}")));
        }
        for ((node, market, ccy), w) in &self.node_dd {
            if let Some(v) = drawdown::window_violations(w) {
                violations.push(format!("{node:?} {market} {ccy}: {v}"));
            }
        }
        VerifyReport {
            rollup: self.rollup.mismatches(&recomputed),
            violations,
        }
    }
}

/// Broken drawdown invariants of one track.
fn dd_violations(book: &ClassBook) -> Vec<String> {
    let mut out = Vec::new();
    if book.dd.window.is_some() && book.qty() == 0 {
        out.push(format!("drawdown window {:?} of a flat position", book.dd.window));
    }
    if drawdown::replay_steps(book.dd_open, &book.dd_steps, book.day) != book.dd {
        out.push(format!(
            "drawdown {:?} is not the opening drawdown {:?} with the steps {:?}",
            book.dd, book.dd_open, book.dd_steps
        ));
    }
    for w in [book.dd.window, book.dd_open.window].into_iter().flatten() {
        out.extend(drawdown::window_violations(&w));
    }
    for e in [book.dd.ended, book.dd_open.ended].into_iter().flatten() {
        if e.mdd.is_negative() {
            out.push(format!("ended round {e:?} with a negative drawdown"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use kunlun_common::position::{ChargeSource, Charges, DrawdownEnded};

    use super::*;
    use crate::engine::calc::SymMarks;
    use crate::engine::round::Leg;
    use crate::engine::FillSource;

    const DAY: u32 = 20261030;

    fn key(account: &str) -> PositionKey {
        PositionKey::new(
            account.parse().unwrap(),
            SymbolKey::new(Market::CnA, "600000"),
            TradeClass::Cash,
        )
    }

    fn fill(seq: u64, order: u64, account: &str, side: Side, qty: Qty, px: &str, fee: i64) -> Fill {
        let px: Price = px.parse().unwrap();
        Fill {
            exec_id: Arc::from(format!("A{DAY}{seq:010}")),
            exec_seq: seq,
            trading_day: DAY,
            order_id: order,
            key: key(account),
            ccy: Ccy::CNY,
            side,
            qty,
            amount: Amount::of(&px, qty).unwrap(),
            px,
            ch: Charges::new(Amount::from_units(fee), Amount::ZERO),
            ch_source: ChargeSource::Config,
            transact_time_us: 0,
            cum_qty: qty as u64,
            order_qty: qty as u64,
            source: FillSource::Live,
        }
    }

    fn marks(m: &str) -> impl Fn(&SymbolKey) -> SymMarks {
        let m: Price = m.parse().unwrap();
        move |_: &SymbolKey| SymMarks::new(m, m)
    }

    #[test]
    fn rejects_bad_fills_without_changing_anything() {
        let mut l = Ledger::new(LedgerSettings::default());
        let good = fill(1, 1, "A0010000001", Side::Buy, 10, "10", 1);
        let cases: Vec<(Fill, &str)> = vec![
            (Fill { qty: 0, ..good.clone() }, "quantity"),
            (
                Fill {
                    amount: Amount::from_units(1),
                    ..good.clone()
                },
                "amount",
            ),
            (
                Fill {
                    px: Price::ZERO,
                    amount: Amount::ZERO,
                    ..good.clone()
                },
                "price",
            ),
            (
                Fill {
                    ch: Charges::new("0.001".parse().unwrap(), Amount::ZERO),
                    ..good.clone()
                },
                "minor units",
            ),
            (
                Fill {
                    ch: Charges::new(Amount::from_units(-1), Amount::ZERO),
                    ..good.clone()
                },
                "minor units",
            ),
            (
                Fill {
                    exec_id: Arc::from(""),
                    ..good.clone()
                },
                "ExecID",
            ),
        ];
        for (f, needle) in cases {
            let err = l.apply_fill(&f).unwrap_err();
            assert!(err.to_string().contains(needle), "{err}");
        }
        assert!(l.books().next().is_none());
        assert_eq!(l.day(Market::CnA), None);
        l.apply_fill(&good).unwrap();
        assert_eq!(l.day(Market::CnA), Some(DAY));
        // Another currency for the same symbol, another side for the same order.
        let ccy = Fill {
            exec_id: Arc::from("x2"),
            ccy: Ccy::USD,
            ..good.clone()
        };
        assert!(matches!(l.apply_fill(&ccy), Err(LedgerError::CcyMismatch { .. })));
        let side = Fill {
            exec_id: Arc::from("x3"),
            side: Side::Sell,
            ..good.clone()
        };
        assert!(matches!(l.apply_fill(&side), Err(LedgerError::OrderMismatch { .. })));
        let later = Fill {
            exec_id: Arc::from("x4"),
            trading_day: DAY + 1,
            ..good.clone()
        };
        assert!(matches!(l.apply_fill(&later), Err(LedgerError::FutureDay { .. })));
        assert_eq!(l.book(&key("A0010000001")).unwrap().qty(), 10);
    }

    #[test]
    fn duplicates_change_nothing() {
        let mut l = Ledger::new(LedgerSettings::default());
        let f = fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200);
        assert!(matches!(l.apply_fill(&f), Ok(Applied::Fill(_))));
        let before = l.account_figures(&"A0010000001".parse().unwrap(), &marks("108"));
        assert_eq!(l.apply_fill(&f), Ok(Applied::Duplicate));
        assert_eq!(
            l.account_figures(&"A0010000001".parse().unwrap(), &marks("108")),
            before
        );
        assert!(l.has_exec(&f.exec_id));
        assert_eq!(l.order(&f.order_key()).unwrap().fills, 1);
    }

    #[test]
    fn order_events_and_status() {
        let mut l = Ledger::new(LedgerSettings::default());
        let ev = OrderEvent {
            key: OrderKey::new(DAY, 9),
            pos: key("A0010000001"),
            side: Side::Buy,
            status: OrdStatus::New,
            order_qty: 100,
            cum_qty: 0,
            px: None,
        };
        l.apply_order_event(&ev).unwrap();
        let mut f = fill(1, 9, "A0010000001", Side::Buy, 40, "10", 1);
        f.order_qty = 100;
        f.cum_qty = 40;
        l.apply_fill(&f).unwrap();
        assert_eq!(l.order(&ev.key).unwrap().status, OrdStatus::PartiallyFilled);
        l.apply_order_event(&OrderEvent {
            status: OrdStatus::Canceled,
            cum_qty: 40,
            ..ev.clone()
        })
        .unwrap();
        let o = l.order(&ev.key).unwrap();
        assert_eq!((o.status, o.cum_qty, o.fill_qty), (OrdStatus::Canceled, 40, 40));
        assert!(matches!(
            l.apply_order_event(&OrderEvent {
                side: Side::Sell,
                ..ev.clone()
            }),
            Err(LedgerError::OrderMismatch { .. })
        ));
        assert_eq!(l.orders_of(&key("A0010000001")).count(), 1);
        assert!(l.verify(&marks("11")).is_clean());
    }

    #[test]
    fn roll_archives_orders_and_moves_lots_to_the_carry_row() {
        let mut l = Ledger::new(LedgerSettings::default());
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200))
            .unwrap();
        let out = l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        assert_eq!((out.from_day, out.books, out.archived_orders.len()), (Some(DAY), 1, 1));
        assert!(matches!(
            l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()),
            Err(LedgerError::RollBackwards { .. })
        ));
        let b = l.book(&key("A0010000001")).unwrap();
        assert_eq!(
            (b.q_open, b.carry_qty, b.cost_open, b.carry_cost),
            (2000, 2000, Amount::from_units(200_200), Amount::from_units(200_200))
        );
        assert_eq!(b.cum.fee, Amount::from_units(200));
        assert_eq!(l.orders().count(), 0);
        let rows = l.order_rows(&key("A0010000001"), &marks("101"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0, OrderRow::Carry);
        assert_eq!(rows[0].1.unrealized, Amount::from_units(1800));
        assert!(l.verify(&marks("101")).is_clean());
        // Without kept days an earlier day's fill is refused; the next market is independent.
        let mut bare = Ledger::new(LedgerSettings {
            history_days: 0,
            ..LedgerSettings::default()
        });
        bare.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200))
            .unwrap();
        bare.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new())
            .unwrap();
        assert!(bare.kept_days(Market::CnA).is_empty());
        assert!(matches!(
            bare.apply_fill(&fill(2, 2, "A0010000001", Side::Sell, 1, "1", 0)),
            Err(LedgerError::PastDay { .. })
        ));
        assert_eq!(
            l.roll(Market::Fx, DAY, &Closes::new(), &Extremes::new())
                .unwrap()
                .from_day,
            None
        );
    }

    /// Ledger after `fills` applied in the given order, with the rollup and verification checked.
    fn ledger_of(fills: &[Fill]) -> Ledger {
        let mut l = Ledger::new(LedgerSettings::default());
        for f in fills {
            l.apply_fill(f).unwrap();
        }
        l
    }

    fn day_fills() -> Vec<Fill> {
        vec![
            fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200),
            fill(2, 2, "A0010000001", Side::Buy, 1000, "106", 106),
            fill(3, 3, "A0010000001", Side::Sell, 1000, "110", 110),
            fill(4, 4, "A0010000001", Side::Sell, 2500, "104", 260),
            fill(5, 5, "A0010000001", Side::Buy, 300, "103", 31),
        ]
    }

    #[test]
    fn an_out_of_order_fill_rebuilds_the_day_in_exec_id_order() {
        let fills = day_fills();
        let ordered = ledger_of(&fills);
        let k = key("A0010000001");
        // The first sale arrives last: the day is rebuilt, its revision goes up.
        let mut l = Ledger::new(LedgerSettings::default());
        for i in [0usize, 1, 3, 4] {
            assert!(matches!(l.apply_fill(&fills[i]), Ok(Applied::Fill(_))), "fill {i}");
        }
        let Ok(Applied::Recomputed(r)) = l.apply_fill(&fills[2]) else {
            panic!("the late-arriving sale rebuilds the track");
        };
        assert!(!r.is_late());
        assert_eq!(
            (r.days.len(), r.fifo_rev(), r.days[0].current, r.days[0].fills.len()),
            (1, 1, true, 5)
        );
        // Its effect is the one it has in ExecID order: 1,000 of the first lot at 110.
        assert_eq!(r.effect.realized, Amount::from_units(9790));
        let order: Vec<u64> = r.days[0].fills.iter().map(|(f, _)| f.exec_seq).collect();
        assert_eq!(order, vec![1, 2, 3, 4, 5]);
        // Everything but the revision is the state of applying in ExecID order.
        let mut a = l.state();
        let mut b = ordered.state();
        for s in [&mut a, &mut b] {
            for p in &mut s.positions {
                for book in p.classes.values_mut() {
                    book.fifo_rev = 0;
                }
            }
        }
        assert_eq!(a, b);
        assert_eq!(l.rollup(), ordered.rollup());
        assert_eq!(l.book(&k).unwrap().fifo_rev, 1);
        assert!(l.verify(&marks("105")).is_clean(), "{:?}", l.verify(&marks("105")));
        // A fill arriving in order afterwards keeps the revision.
        let mut next = fill(6, 6, "A0010000001", Side::Sell, 100, "105", 11);
        next.exec_id = Arc::from(format!("A{DAY}{:010}", 6));
        assert!(matches!(l.apply_fill(&next), Ok(Applied::Fill(_))));
        assert_eq!(l.book(&k).unwrap().fifo_rev, 1);
    }

    #[test]
    fn a_late_fill_rebuilds_its_day_and_the_days_after_it() {
        // Day 1: buy 2,000 @ 100, sell 500 @ 101. Day 2: sell 1,000 @ 102. Day 3 (current): sell
        // 300 @ 103. The buy of 1,000 @ 99 on day 1 arrives on day 3, before the day-1 sale in
        // ExecID order but after it in FIFO (its lot is newer).
        const D: u32 = 20261020;
        let on = |mut f: Fill, d: u32| {
            f.trading_day = D + d;
            f.exec_id = Arc::from(format!("A{}{:010}", D + d, f.exec_seq));
            f
        };
        let d1 = vec![
            on(fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200), 0),
            on(fill(3, 3, "A0010000001", Side::Sell, 500, "101", 51), 0),
        ];
        let late = on(fill(2, 2, "A0010000001", Side::Buy, 1000, "99", 99), 0);
        let d2 = [on(fill(1, 11, "A0010000001", Side::Sell, 1000, "102", 102), 1)];
        let d3 = [on(fill(1, 21, "A0010000001", Side::Sell, 300, "103", 31), 2)];

        let mut ordered = Ledger::new(LedgerSettings::default());
        for f in [&d1[0], &late, &d1[1]] {
            ordered.apply_fill(f).unwrap();
        }
        ordered
            .roll(Market::CnA, D + 1, &Closes::new(), &Extremes::new())
            .unwrap();
        ordered.apply_fill(&d2[0]).unwrap();
        ordered
            .roll(Market::CnA, D + 2, &Closes::new(), &Extremes::new())
            .unwrap();
        ordered.apply_fill(&d3[0]).unwrap();

        let mut l = Ledger::new(LedgerSettings::default());
        for f in &d1 {
            l.apply_fill(f).unwrap();
        }
        l.roll(Market::CnA, D + 1, &Closes::new(), &Extremes::new()).unwrap();
        l.apply_fill(&d2[0]).unwrap();
        l.roll(Market::CnA, D + 2, &Closes::new(), &Extremes::new()).unwrap();
        l.apply_fill(&d3[0]).unwrap();
        assert_eq!(l.kept_days(Market::CnA), vec![D, D + 1]);
        let Ok(Applied::Recomputed(r)) = l.apply_fill(&late) else {
            panic!("a fill of a kept day is applied late");
        };
        assert!(r.is_late());
        assert_eq!(
            r.days.iter().map(|d| (d.day, d.current)).collect::<Vec<_>>(),
            vec![(D, false), (D + 1, false), (D + 2, true)]
        );
        assert!(r.effect.matches.is_empty(), "the late buy opens a lot");
        assert!(l.has_exec(&late.exec_id));
        assert_eq!(l.apply_fill(&late), Ok(Applied::Duplicate));

        let k = key("A0010000001");
        let (a, b) = (l.book(&k).unwrap(), ordered.book(&k).unwrap());
        assert_eq!(
            (
                &a.lots,
                a.q_open,
                a.cost_open,
                a.carry_qty,
                a.carry_cost,
                a.cum,
                a.realized
            ),
            (
                &b.lots,
                b.q_open,
                b.cost_open,
                b.carry_qty,
                b.carry_cost,
                b.cum,
                b.realized
            )
        );
        assert_eq!(l.rollup(), ordered.rollup());
        for d in [D, D + 1] {
            let (x, y) = (
                l.kept_day(Market::CnA, d).unwrap(),
                ordered.kept_day(Market::CnA, d).unwrap(),
            );
            let (bx, by) = (x.book(&k).unwrap(), y.book(&k).unwrap());
            assert_eq!(
                (&bx.lots, bx.realized, bx.cum, &bx.day_fills),
                (&by.lots, by.realized, by.cum, &by.day_fills),
                "day {d}"
            );
            assert_eq!(
                x.orders
                    .values()
                    .map(|o| (o.realized, o.open_qty, o.open_cost))
                    .collect::<Vec<_>>(),
                y.orders
                    .values()
                    .map(|o| (o.realized, o.open_qty, o.open_cost))
                    .collect::<Vec<_>>(),
                "orders of day {d}"
            );
            assert!(bx.fifo_rev > by.fifo_rev, "day {d} has a new revision");
        }
        assert_eq!(
            l.orders().map(|o| (o.realized, o.open_qty)).collect::<Vec<_>>(),
            ordered.orders().map(|o| (o.realized, o.open_qty)).collect::<Vec<_>>()
        );
        assert!(l.verify(&marks("103")).is_clean(), "{:?}", l.verify(&marks("103")));
        // A day that is no longer kept refuses its fills.
        l.roll(Market::CnA, D + 3, &Closes::new(), &Extremes::new()).unwrap();
        assert_eq!(l.kept_days(Market::CnA), vec![D + 1, D + 2]);
        let old = on(fill(9, 9, "A0010000001", Side::Buy, 1, "99", 0), 0);
        assert!(matches!(l.apply_fill(&old), Err(LedgerError::PastDay { .. })));
        let restored = Ledger::restore(l.settings().clone(), l.state());
        assert_eq!(restored.state(), l.state(), "kept days survive a snapshot");
        assert!(restored.day_ledger(Market::CnA, D + 1).unwrap().book(&k).is_some());
    }

    #[test]
    fn exec_ids_are_forgotten_after_the_kept_days() {
        let mut l = Ledger::new(LedgerSettings {
            exec_keep_days: 2,
            ..LedgerSettings::default()
        });
        let f = fill(1, 1, "A0010000001", Side::Buy, 1, "10", 0);
        l.apply_fill(&f).unwrap();
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        assert!(l.has_exec(&f.exec_id));
        assert_eq!(l.apply_fill(&f), Ok(Applied::Duplicate));
        l.roll(Market::CnA, DAY + 2, &Closes::new(), &Extremes::new()).unwrap();
        assert!(!l.has_exec(&f.exec_id));
        assert!(matches!(l.apply_fill(&f), Err(LedgerError::PastDay { .. })));
        // Each market keeps its own days: rolling one market never forgets another's ExecIDs.
        let fx = Fill {
            exec_id: Arc::from(format!("F{DAY}0000000001")),
            key: PositionKey::new(
                "A0010000001".parse().unwrap(),
                SymbolKey::new(Market::Fx, "EURUSD"),
                TradeClass::Cash,
            ),
            ccy: Ccy::USD,
            order_id: 50,
            ..fill(1, 50, "A0010000001", Side::Buy, 1, "1.08345", 0)
        };
        l.apply_fill(&fx).unwrap();
        for d in 3..6 {
            l.roll(Market::CnA, DAY + d, &Closes::new(), &Extremes::new()).unwrap();
        }
        assert!(l.has_exec(&fx.exec_id));
        assert_eq!(l.apply_fill(&fx), Ok(Applied::Duplicate));
    }

    #[test]
    fn state_round_trips_through_restore() {
        let mut l = Ledger::new(LedgerSettings::default());
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 2000, "100", 200))
            .unwrap();
        l.apply_fill(&fill(2, 2, "B0020000002", Side::Sell, 500, "109", 55))
            .unwrap();
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        let mut f = fill(3, 3, "A0010000001", Side::Sell, 700, "104", 73);
        f.trading_day = DAY + 1;
        f.exec_id = Arc::from(format!("A{}{:010}", DAY + 1, 3));
        l.apply_fill(&f).unwrap();
        l.apply_order_event(&OrderEvent {
            key: OrderKey::new(DAY + 1, 4),
            pos: key("B0020000002"),
            side: Side::Buy,
            status: OrdStatus::New,
            order_qty: 10,
            cum_qty: 0,
            px: Some("12.5".parse().unwrap()),
        })
        .unwrap();
        let restored = Ledger::restore(l.settings().clone(), l.state());
        assert_eq!(restored.state(), l.state());
        assert_eq!(restored.rollup(), l.rollup());
        let mk = |_: &SymbolKey| SymMarks::new("105".parse().unwrap(), "103".parse().unwrap());
        assert_eq!(restored.total_figures(&mk), l.total_figures(&mk));
        assert_eq!(
            restored.order_rows(&key("A0010000001"), &mk),
            l.order_rows(&key("A0010000001"), &mk)
        );
        assert_eq!(restored.orders_of(&key("B0020000002")).count(), 1);
        assert!(restored.has_exec(&f.exec_id) && restored.has_exec(&format!("A{DAY}{:010}", 1)));
        assert_eq!(restored.ccy_of(&key("A0010000001").sym), Some(Ccy::CNY));
        assert!(restored.verify(&mk).is_clean());
        // The restored ledger keeps working like the original.
        let mut a = l;
        let mut b = restored;
        let mut next = fill(5, 5, "A0010000001", Side::Sell, 300, "106", 32);
        next.trading_day = DAY + 1;
        next.exec_id = Arc::from(format!("A{}{:010}", DAY + 1, 5));
        assert_eq!(a.apply_fill(&next), b.apply_fill(&next));
        assert_eq!(a.state(), b.state());
    }

    #[test]
    fn seeded_lots_form_the_carry_row() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        let lot = Lot {
            open_exec_id: Arc::from("seed-1"),
            open_order: OrderKey::new(DAY - 1, 0),
            open_day: DAY - 1,
            qty: 1000,
            px: "100".parse().unwrap(),
            ch: Charges::new(Amount::from_units(100), Amount::ZERO),
        };
        assert!(matches!(
            l.seed_lot(&k, Ccy::CNY, lot.clone()),
            Err(LedgerError::InvalidSeed { .. })
        ));
        l.set_day(Market::CnA, DAY).unwrap();
        assert!(l.set_day(Market::CnA, DAY + 1).is_err());
        l.seed_lot(&k, Ccy::CNY, lot.clone()).unwrap();
        assert!(l.seed_lot(&k, Ccy::CNY, Lot { qty: -1, ..lot.clone() }).is_err());
        assert!(l
            .seed_lot(
                &k,
                Ccy::CNY,
                Lot {
                    open_day: DAY,
                    ..lot.clone()
                }
            )
            .is_err());
        let b = l.book(&k).unwrap();
        assert_eq!((b.q_open, b.carry_qty, b.qty()), (1000, 1000, 1000));
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Sell, 400, "110", 44))
            .unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!((b.carry_qty, b.carry_cost), (600, Amount::from_units(60_060)));
        let mk = |_: &SymbolKey| SymMarks::new("110".parse().unwrap(), "100".parse().unwrap());
        assert!(l.verify(&mk).is_clean(), "{:?}", l.verify(&mk));
        assert_eq!(
            l.total_figures(&mk).values().next().unwrap().carry,
            Amount::from_units(10_000)
        );
    }

    fn leg(qty: Qty, amt: &str) -> Leg {
        Leg {
            qty,
            amt: amt.parse().unwrap(),
            fee: Amount::ZERO,
            tax: Amount::ZERO,
        }
    }

    /// Fill `seq` of trading day `day`.
    fn fill_on(day: u32, seq: u64, side: Side, qty: Qty, px: &str) -> Fill {
        Fill {
            trading_day: day,
            exec_id: Arc::from(format!("A{day}{seq:010}")),
            ..fill(seq, seq, "A0010000001", side, qty, px, 0)
        }
    }

    #[test]
    fn seeded_lots_start_a_round_without_closes() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.set_day(Market::CnA, DAY).unwrap();
        let lot = |qty: Qty, px: &str| Lot {
            open_exec_id: Arc::from(format!("seed-{qty}")),
            open_order: OrderKey::new(DAY - 1, 0),
            open_day: DAY - 1,
            qty,
            px: px.parse().unwrap(),
            ch: Charges::ZERO,
        };
        l.seed_lot(&k, Ccy::CNY, lot(1000, "100")).unwrap();
        let started = Round {
            since_day: DAY,
            side: 1,
            ..Round::default()
        };
        let b = l.book(&k).unwrap();
        assert_eq!((&b.round, &b.round_open), (&started, &started));
        l.seed_lot(&k, Ccy::CNY, lot(500, "102")).unwrap();
        assert_eq!(l.book(&k).unwrap().round, started, "a running round is kept");
        // A short lot of another track starts a short round.
        let short = key("A0010000002");
        l.seed_lot(&short, Ccy::CNY, lot(-300, "99")).unwrap();
        assert_eq!(
            l.book(&short).unwrap().round,
            Round {
                since_day: DAY,
                side: -1,
                ..Round::default()
            }
        );

        // Sales arriving out of ExecID order rebuild the round from the opening round.
        l.apply_fill(&fill_on(DAY, 2, Side::Sell, 1500, "104")).unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(b.round.ended_today, Some((1, leg(1500, "156000"))));
        assert!(matches!(
            l.apply_fill(&fill_on(DAY, 1, Side::Sell, 200, "103")),
            Ok(Applied::Recomputed(_))
        ));
        let b = l.book(&k).unwrap();
        // 200 @ 103, then 1,300 of the 1,500 @ 104 close the round; 200 short @ 104 open the next.
        assert_eq!(b.round.ended_today, Some((1, leg(1500, "155800"))));
        assert_eq!(b.round.ended_lc(2), Some("103.866666".parse().unwrap()));
        assert_eq!((b.round.since_day, b.round.side, b.qty()), (DAY, -1, -200));
        assert_eq!(b.round_open, started);
        assert!(l.verify(&marks("104")).is_clean(), "{:?}", l.verify(&marks("104")));
    }

    #[test]
    fn recalls_close_the_round_at_the_cost_of_the_lots_taken() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 1000, "10", 10))
            .unwrap();
        l.apply_fill(&fill(2, 2, "A0010000001", Side::Buy, 1000, "12", 12))
            .unwrap();
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        let realized = l.book(&k).unwrap().cum.realized;

        // 600 of the 1,000 @ 10 leave with 6.00 of its 10.00 fee: they close the round at 10.01.
        let taken = l.unseed(&k, 600).unwrap();
        assert_eq!(taken.iter().map(Lot::cost).sum::<Amount>(), Amount::from_units(6006));
        let b = l.book(&k).unwrap();
        assert_eq!(
            b.round,
            Round {
                since_day: DAY,
                side: 1,
                lc: leg(600, "6006"),
                ended_today: None
            }
        );
        assert_eq!(b.round.lc(2), Some("10.010000".parse().unwrap()));
        assert_eq!(b.round_open, b.round, "the day starts from what is left");
        assert_eq!(
            (b.q_open, b.realized, b.cum.realized),
            (1400, Amount::ZERO, realized),
            "a recall realizes nothing"
        );

        // The rest (400 @ 10 with 4.00, 1,000 @ 12 with 12.00) ends the round.
        l.unseed(&k, 1400).unwrap();
        let b = l.book(&k).unwrap();
        let ended = Round {
            ended_today: Some((1, leg(2000, "22022"))),
            ..Round::default()
        };
        assert_eq!((&b.round, &b.round_open), (&ended, &ended));
        assert_eq!(b.round.ended_lc(2), Some("11.011000".parse().unwrap()));
        assert!(l.verify(&marks("11")).is_clean(), "{:?}", l.verify(&marks("11")));

        // A buy on the day starts the next round; a rebuild of the day keeps the ended one.
        l.apply_fill(&fill_on(DAY + 1, 2, Side::Buy, 300, "11")).unwrap();
        assert!(matches!(
            l.apply_fill(&fill_on(DAY + 1, 1, Side::Buy, 100, "11.5")),
            Ok(Applied::Recomputed(_))
        ));
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.round.since_day, b.round.side, b.round.lc, b.round.ended_today),
            (DAY + 1, 1, Leg::default(), ended.ended_today)
        );
        // The rollover forgets it.
        l.roll(Market::CnA, DAY + 2, &Closes::new(), &Extremes::new()).unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.round.since_day, b.round.ended_today, &b.round_open),
            (DAY + 1, None, &b.round)
        );
        assert!(l.verify(&marks("11")).is_clean());
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    /// A lot of a bank batch: `qty` at `price` with `fee`, opened the day before `DAY`.
    fn batch_lot(id: &str, qty: Qty, price: &str, fee: i64) -> Lot {
        Lot {
            open_exec_id: Arc::from(id),
            open_order: OrderKey::new(DAY - 1, 0),
            open_day: DAY - 1,
            qty,
            px: px(price),
            ch: Charges::new(Amount::from_units(fee), Amount::ZERO),
        }
    }

    #[test]
    fn lots_open_and_close_at_a_basis() {
        // A batch of 1,000 @ 9.00 enters at 12.00; a buy of 1,000 @ 13; the next day 500 leave
        // at 14.00.
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.set_day(Market::CnA, DAY).unwrap();
        l.open_at_basis(&k, Ccy::CNY, vec![batch_lot("XFER-T1-1", 1000, "9", 9)], &px("12"))
            .unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(
            b.lots
                .iter()
                .map(|x| (&*x.open_exec_id, x.qty, x.px, x.ch, x.open_day))
                .collect::<Vec<_>>(),
            vec![("XFER-T1-1", 1000, px("12"), Charges::ZERO, DAY - 1)]
        );
        assert_eq!(
            (b.avg_cost(2), b.q_open, b.carry_qty),
            (Some(px("12.000000")), 1000, 1000)
        );
        let started = Round {
            since_day: DAY,
            side: 1,
            ..Round::default()
        };
        assert_eq!((&b.round, &b.round_open), (&started, &started));
        l.apply_fill(&fill_on(DAY, 1, Side::Buy, 1000, "13")).unwrap();
        assert_eq!(l.book(&k).unwrap().avg_cost(2), Some(px("12.500000")));
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();

        let (taken, realized) = l.close_at_basis(&k, 500, &px("14"), "RECALL-T2").unwrap();
        assert_eq!(
            taken
                .iter()
                .map(|x| (&*x.open_exec_id, x.qty, x.px))
                .collect::<Vec<_>>(),
            vec![("XFER-T1-1", 500, px("12"))],
            "the lots leave at their own cost"
        );
        assert_eq!(realized, Amount::from_units(1000));
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.realized, b.cum.realized),
            (Amount::ZERO, Amount::from_units(1000)),
            "realized with the earlier days"
        );
        assert_eq!(
            b.round,
            Round {
                since_day: DAY,
                side: 1,
                lc: leg(500, "7000"),
                ended_today: None
            }
        );
        assert_eq!(
            (b.round.lc(2), b.avg_cost(2)),
            (Some(px("14.000000")), Some(px("12.666666")))
        );
        assert_eq!(
            (b.q_open, b.carry_qty, &b.round_open, &b.open_lots),
            (1500, 1500, &b.round, &b.lots)
        );
        let close = &b.basis_closes[0];
        assert_eq!(
            (&*close.close_id, close.px, close.qty(), close.realized()),
            ("RECALL-T2", px("14"), 500, Amount::from_units(1000))
        );
        let m = &close.matches()[0];
        assert_eq!(
            (
                &*m.open_exec_id,
                m.qty,
                m.open_px,
                m.close_px,
                m.close_ch,
                m.cost,
                m.realized
            ),
            (
                "XFER-T1-1",
                500,
                px("12"),
                px("14"),
                Charges::ZERO,
                Amount::from_units(6000),
                Amount::from_units(1000)
            )
        );
        let f = l.symbol_figures(&k, &marks("13")).unwrap();
        assert_eq!(
            (f.realized, f.cum_realized, f.unrealized),
            (Amount::ZERO, Amount::from_units(1000), Amount::from_units(500))
        );
        assert!(l.verify(&marks("13")).is_clean(), "{:?}", l.verify(&marks("13")));
        assert_eq!(
            l.total_figures(&marks("13")).values().next().unwrap().cum_realized,
            Amount::from_units(1000),
            "the rollup follows"
        );

        // What cannot be taken changes nothing.
        let before = l.state();
        assert!(l.close_at_basis(&k, 500, &Price::ZERO, "RECALL-T3").is_err());
        assert!(l.close_at_basis(&k, 1501, &px("14"), "RECALL-T3").is_err());
        assert!(l.close_at_basis(&k, 1, &px("14"), "").is_err());
        assert!(l
            .close_at_basis(&key("A0010000009"), 1, &px("14"), "RECALL-T3")
            .is_err());
        assert_eq!(l.state(), before);

        // The rest at 15.00 ends the round: (7,000 + 22,500) ÷ 2,000.
        let (_, realized) = l.close_at_basis(&k, 1500, &px("15"), "RECALL-T3").unwrap();
        assert_eq!(realized, Amount::from_units(22_500 - 6000 - 13_000));
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.qty(), b.cum.realized, b.basis_closes.len()),
            (0, Amount::from_units(4500), 2)
        );
        assert_eq!(
            (b.round.is_running(), b.round.ended_today, b.round.ended_lc(2)),
            (false, Some((1, leg(2000, "29500"))), Some(px("14.750000")))
        );
        assert!(l.verify(&marks("13")).is_clean(), "{:?}", l.verify(&marks("13")));
        // The rollover leaves the closes with the ended day.
        l.roll(Market::CnA, 20261101, &Closes::new(), &Extremes::new()).unwrap();
        assert!(l.book(&k).unwrap().basis_closes.is_empty());
        assert_eq!(
            l.kept_day(Market::CnA, DAY + 1)
                .unwrap()
                .book(&k)
                .unwrap()
                .basis_closes
                .len(),
            2
        );
    }

    #[test]
    fn a_recall_of_everything_at_a_basis_ends_the_round_at_the_basis() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.set_day(Market::CnA, DAY).unwrap();
        l.open_at_basis(
            &k,
            Ccy::CNY,
            vec![
                batch_lot("XFER-T1-1", 600, "9", 0),
                batch_lot("XFER-T1-2", 400, "10", 4),
            ],
            &px("12"),
        )
        .unwrap();
        assert_eq!(
            l.book(&k)
                .unwrap()
                .lots
                .iter()
                .map(|x| (x.qty, x.px, x.ch))
                .collect::<Vec<_>>(),
            vec![(600, px("12"), Charges::ZERO), (400, px("12"), Charges::ZERO)],
            "one lot per batch"
        );
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        l.close_at_basis(&k, 1000, &px("14"), "RECALL-T2").unwrap();
        let b = l.book(&k).unwrap();
        let ended = Round {
            ended_today: Some((1, leg(1000, "14000"))),
            ..Round::default()
        };
        assert_eq!(
            (&b.round, &b.round_open, b.round.ended_lc(2)),
            (&ended, &ended, Some(px("14.000000")))
        );
        assert_eq!(
            b.basis_closes[0]
                .matches()
                .iter()
                .map(|m| (m.qty, m.realized))
                .collect::<Vec<_>>(),
            vec![(600, Amount::from_units(1200)), (400, Amount::from_units(800))]
        );
        assert!(l.verify(&marks("14")).is_clean());

        // Lots that cannot be booked: none of them is.
        let other = key("A0010000002");
        assert!(l.open_at_basis(&other, Ccy::CNY, vec![], &px("12")).is_err());
        assert!(l
            .open_at_basis(
                &other,
                Ccy::CNY,
                vec![
                    batch_lot("X-1", 10, "9", 0),
                    Lot {
                        open_day: DAY + 1,
                        ..batch_lot("X-2", 10, "9", 0)
                    }
                ],
                &px("12")
            )
            .is_err());
        assert!(l
            .open_at_basis(
                &other,
                Ccy::CNY,
                vec![batch_lot("X-1", 10, "9", 0), batch_lot("X-2", -10, "9", 0)],
                &px("12")
            )
            .is_err());
        assert!(l
            .open_at_basis(&other, Ccy::CNY, vec![batch_lot("X-1", 10, "9", 0)], &Price::ZERO)
            .is_err());
        assert!(l.book(&other).is_none());
    }

    #[test]
    fn a_rebuilt_day_keeps_its_closes_at_a_basis() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.set_day(Market::CnA, DAY).unwrap();
        l.open_at_basis(&k, Ccy::CNY, vec![batch_lot("XFER-T1-1", 1000, "9", 0)], &px("12"))
            .unwrap();
        l.roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new()).unwrap();
        l.close_at_basis(&k, 400, &px("14"), "RECALL-T2").unwrap();
        // Fills on the day after the recall, the second one arriving first.
        l.apply_fill(&fill_on(DAY + 1, 2, Side::Sell, 100, "15")).unwrap();
        let Ok(Applied::Recomputed(r)) = l.apply_fill(&fill_on(DAY + 1, 1, Side::Sell, 100, "13")) else {
            panic!("the day is rebuilt");
        };
        assert_eq!(r.days.len(), 1);
        assert_eq!(
            r.days[0].basis_closes,
            l.book(&k).unwrap().basis_closes,
            "the rebuilt day carries its recall"
        );
        let b = l.book(&k).unwrap();
        // 400 @ 14 then 100 @ 13 and 100 @ 15; the recall's gain stays with the earlier days.
        assert_eq!(
            (b.qty(), b.cum.realized, b.realized, b.round.lc),
            (400, Amount::from_units(800), Amount::from_units(400), leg(600, "8400"))
        );
        assert!(l.verify(&marks("15")).is_clean(), "{:?}", l.verify(&marks("15")));
        // The same in ExecID order from the start.
        let mut ordered = Ledger::new(LedgerSettings::default());
        ordered.set_day(Market::CnA, DAY).unwrap();
        ordered
            .open_at_basis(&k, Ccy::CNY, vec![batch_lot("XFER-T1-1", 1000, "9", 0)], &px("12"))
            .unwrap();
        ordered
            .roll(Market::CnA, DAY + 1, &Closes::new(), &Extremes::new())
            .unwrap();
        ordered.close_at_basis(&k, 400, &px("14"), "RECALL-T2").unwrap();
        ordered.apply_fill(&fill_on(DAY + 1, 1, Side::Sell, 100, "13")).unwrap();
        ordered.apply_fill(&fill_on(DAY + 1, 2, Side::Sell, 100, "15")).unwrap();
        let (x, y) = (l.book(&k).unwrap(), ordered.book(&k).unwrap());
        assert_eq!(
            (&x.lots, x.cum, x.realized, &x.round, &x.basis_closes),
            (&y.lots, y.cum, y.realized, &y.round, &y.basis_closes)
        );
        assert_eq!(l.rollup(), ordered.rollup());
        let restored = Ledger::restore(l.settings().clone(), l.state());
        assert_eq!(restored.state(), l.state(), "the closes survive a snapshot");
    }

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn window(since_day: u32, base: &str, peak: &str, mdd: &str) -> DrawdownWindow {
        DrawdownWindow {
            since_day,
            base: amt(base),
            peak: amt(peak),
            mdd: amt(mdd),
        }
    }

    /// Closes with 600000 at `p`.
    fn close(p: &str) -> Closes {
        Closes::from([(SymbolKey::new(Market::CnA, "600000"), px(p))])
    }

    const NOV1: u32 = 20261101;

    #[test]
    fn the_drawdown_window_follows_the_round_and_the_closes() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        let acc: FullAccount = "A0010000001".parse().unwrap();
        // Buy 1,000 @ 10 with a fee of 1: the window starts at the P&L to date before it, 0.
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 1000, "10", 1))
            .unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.dd.window, b.dd_steps.clone()),
            (Some(window(DAY, "0", "0", "0")), vec![DdStep::Open(Amount::ZERO)])
        );
        assert_eq!(l.track_drawdown(&k), Some(&b.dd));
        // Sell 3,000 @ 9.80 with a fee of 3 crosses zero: the closing part (fee 1) realizes
        // 9,800 − 1 − 10,001 = −202, which ends the round and starts the short one there.
        l.apply_fill(&fill(2, 2, "A0010000001", Side::Sell, 3000, "9.8", 3))
            .unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(b.dd_steps[1..], [DdStep::End(amt("-202")), DdStep::Open(amt("-202"))]);
        assert_eq!(
            b.dd.ended,
            Some(DrawdownEnded {
                mdd: amt("202"),
                pnl: amt("-202")
            })
        );
        assert_eq!(b.dd.window, Some(window(DAY, "-202", "-202", "0")));
        assert_eq!(b.dd_open, DrawdownTrack::default());
        assert!(l.node_windows().is_empty(), "nodes take points at closes only");
        assert!(l.verify(&marks("9.8")).is_clean());

        // The close of 9.60: the short 2,000 (cost −19,598) are worth 398, so S = 196. The round
        // that ended is forgotten; the account, its fund, and the total start their windows.
        l.roll(Market::CnA, DAY + 1, &close("9.6"), &Extremes::new()).unwrap();
        let b = l.book(&k).unwrap();
        let carried = DrawdownTrack {
            window: Some(window(DAY, "-202", "196", "0")),
            ended: None,
        };
        assert_eq!((b.dd, b.dd_open), (carried, carried));
        assert!(b.dd_start.is_empty() && b.dd_steps.is_empty());
        let started = window(DAY, "196", "196", "0");
        assert_eq!(l.account_window(&acc, Market::CnA, Ccy::CNY), Some(&started));
        assert_eq!(l.fund_window(b"A001", Market::CnA, Ccy::CNY), Some(&started));
        assert_eq!(l.total_window(Market::CnA, Ccy::CNY), Some(&started));
        assert_eq!(l.node_window(DrawdownNode::Total, Market::Fx, Ccy::USD), None);
        // The kept day holds the state before its close, its closes, and the node windows before
        // the close (none yet).
        let kept = l.kept_day(Market::CnA, DAY).unwrap();
        assert_eq!(kept.book(&k).unwrap().dd.window, Some(window(DAY, "-202", "-202", "0")));
        assert_eq!(
            (kept.closes.clone(), kept.node_dd.is_empty()),
            (Some(close("9.6")), true)
        );
        assert!(l.day_ledger(Market::CnA, DAY).unwrap().node_windows().is_empty());

        // Buying back the 2,000 @ 9.50 ends the round at −202 + 598 = 396.
        l.apply_fill(&fill_on(DAY + 1, 1, Side::Buy, 2000, "9.5")).unwrap();
        let b = l.book(&k).unwrap();
        assert_eq!(
            (b.dd.window, b.dd.ended),
            (
                None,
                Some(DrawdownEnded {
                    mdd: Amount::ZERO,
                    pnl: amt("598")
                })
            )
        );
        l.roll(Market::CnA, NOV1, &close("9.5"), &Extremes::new()).unwrap();
        assert_eq!(
            l.book(&k).unwrap().dd,
            DrawdownTrack::default(),
            "a flat track keeps nothing after the rollover"
        );
        // The account goes on with the realized PnL of the closed position.
        assert_eq!(
            l.account_window(&acc, Market::CnA, Ccy::CNY),
            Some(&window(DAY, "196", "396", "0"))
        );
        assert_eq!(
            l.kept_day(Market::CnA, DAY + 1)
                .unwrap()
                .node_dd
                .values()
                .collect::<Vec<_>>(),
            vec![&started; 3],
            "the windows before the close of the 31st"
        );
        assert_eq!(
            l.day_ledger(Market::CnA, DAY + 1).unwrap().node_windows(),
            &l.kept_day(Market::CnA, DAY + 1).unwrap().node_dd
        );
        assert!(l.verify(&marks("9.5")).is_clean(), "{:?}", l.verify(&marks("9.5")));
        let restored = Ledger::restore(l.settings().clone(), l.state());
        assert_eq!(restored.state(), l.state(), "the drawdown survives a snapshot");
        assert_eq!(restored.node_windows(), l.node_windows());
    }

    #[test]
    fn lots_booked_and_taken_out_move_the_window() {
        let mut l = Ledger::new(LedgerSettings::default());
        let k = key("A0010000001");
        l.set_day(Market::CnA, DAY).unwrap();
        // Lots booked from flat start the window now and at the start of the day.
        l.open_at_basis(&k, Ccy::CNY, vec![batch_lot("XFER-T1-1", 1000, "9", 0)], &px("12"))
            .unwrap();
        let b = l.book(&k).unwrap();
        let open = DrawdownTrack {
            window: Some(window(DAY, "0", "0", "0")),
            ended: None,
        };
        assert_eq!((b.dd, b.dd_open), (open, open));
        assert_eq!(
            (b.dd_start.clone(), b.dd_steps.clone()),
            (vec![DdStep::Open(Amount::ZERO)], vec![DdStep::Open(Amount::ZERO)])
        );
        assert!(l.verify(&marks("12")).is_clean());
        // The close of 13: S = 1,000.
        l.roll(Market::CnA, DAY + 1, &close("13"), &Extremes::new()).unwrap();
        assert_eq!(l.book(&k).unwrap().dd.window, Some(window(DAY, "0", "1000", "0")));
        // 400 leave at a basis of 14 (realizing 800): the position is still held.
        l.close_at_basis(&k, 400, &px("14"), "RECALL-T2").unwrap();
        assert_eq!(l.book(&k).unwrap().dd.window, Some(window(DAY, "0", "1000", "0")));
        // The other 600 at 11 realize −600: the round ends at S = 200, 800 below its peak.
        l.close_at_basis(&k, 600, &px("11"), "RECALL-T3").unwrap();
        let b = l.book(&k).unwrap();
        let ended = DrawdownTrack {
            window: None,
            ended: Some(DrawdownEnded {
                mdd: amt("800"),
                pnl: amt("200"),
            }),
        };
        assert_eq!(
            (b.dd, b.dd_open),
            (ended, ended),
            "the day starts again from the recall"
        );
        assert_eq!(
            (b.dd_start.clone(), b.dd_steps.is_empty()),
            (vec![DdStep::End(amt("200"))], true)
        );
        // Buys afterwards, the first one arriving second: the rebuilt day keeps the ended round.
        l.apply_fill(&fill_on(DAY + 1, 2, Side::Buy, 300, "12")).unwrap();
        assert!(matches!(
            l.apply_fill(&fill_on(DAY + 1, 1, Side::Buy, 100, "11.5")),
            Ok(Applied::Recomputed(_))
        ));
        let b = l.book(&k).unwrap();
        assert_eq!(
            b.dd,
            DrawdownTrack {
                window: Some(window(DAY + 1, "200", "200", "0")),
                ended: ended.ended
            }
        );
        assert_eq!(b.dd_steps, vec![DdStep::Open(amt("200"))]);
        // Shares taken out at their own cost end the round of another track at its realized PnL.
        let k2 = key("A0010000002");
        l.seed_lot(&k2, Ccy::CNY, batch_lot("S-1", 500, "10", 5)).unwrap();
        assert_eq!(l.book(&k2).unwrap().dd.window, Some(window(DAY + 1, "0", "0", "0")));
        l.unseed(&k2, 500).unwrap();
        let b2 = l.book(&k2).unwrap();
        assert_eq!(
            (b2.dd.window, b2.dd.ended),
            (
                None,
                Some(DrawdownEnded {
                    mdd: Amount::ZERO,
                    pnl: Amount::ZERO
                })
            )
        );
        assert_eq!(
            b2.dd_start,
            vec![
                DdStep::Open(Amount::ZERO),
                DdStep::Open(Amount::ZERO),
                DdStep::End(Amount::ZERO)
            ]
        );
        assert!(l.verify(&marks("12")).is_clean(), "{:?}", l.verify(&marks("12")));
    }

    /// The range of 600000 from `low` to `high`.
    fn range(low: &str, high: &str) -> Extremes {
        Extremes::from([(
            SymbolKey::new(Market::CnA, "600000"),
            drawdown::DayRange::new(px(low), px(high)).unwrap(),
        )])
    }

    #[test]
    fn every_close_takes_the_adverse_point_of_its_day_first() {
        let mut l = Ledger::new(LedgerSettings::default());
        let (long, short) = (key("A0010000001"), key("A0010000002"));
        // 1,000 bought at 10.00 with a fee of 1 (cost 10,001), 500 sold short at 10.00.
        l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 1000, "10", 1))
            .unwrap();
        l.apply_fill(&fill(2, 2, "A0010000002", Side::Sell, 500, "10", 0))
            .unwrap();
        // The close of 10.20 after a day from 9.50 to 10.60: the long position at -501 at the low,
        // the short one at -300 at the high, before their closes of 199 and -100.
        let day1 = range("9.50", "10.60");
        assert_eq!(
            (
                drawdown::adverse_s(l.book(&long).unwrap(), &long.sym, &day1),
                drawdown::adverse_s(l.book(&short).unwrap(), &short.sym, &day1)
            ),
            (Some(amt("-501")), Some(amt("-300")))
        );
        l.roll(Market::CnA, DAY + 1, &close("10.2"), &day1).unwrap();
        assert_eq!(l.book(&long).unwrap().dd.window, Some(window(DAY, "0", "199", "501")));
        assert_eq!(l.book(&short).unwrap().dd.window, Some(window(DAY, "0", "0", "300")));
        // The accounts, the fund, and the total start at the close and take no adverse point.
        let node = |l: &Ledger, n: DrawdownNode| l.node_window(n, Market::CnA, Ccy::CNY).copied();
        assert_eq!(
            node(&l, DrawdownNode::Total),
            Some(DrawdownWindow::start(DAY, amt("99")))
        );
        assert_eq!(l.kept_day(Market::CnA, DAY).unwrap().extremes, Some(day1.clone()));
        assert_eq!(l.kept_extremes(Market::CnA, DAY), day1);
        assert_eq!(l.kept_extremes(Market::CnA, DAY + 1), Extremes::new());

        // The next day from 9.00 to 10.30, the same close: -1,001 at the low (1,200 below the
        // peak of 199), -150 at the high; the nodes take the sums of their tracks.
        l.roll(Market::CnA, NOV1, &close("10.2"), &range("9", "10.3")).unwrap();
        assert_eq!(l.book(&long).unwrap().dd.window, Some(window(DAY, "0", "199", "1200")));
        assert_eq!(l.book(&short).unwrap().dd.window, Some(window(DAY, "0", "0", "300")));
        let acc = |s: &str| DrawdownNode::Account(s.parse().unwrap());
        assert_eq!(node(&l, acc("A0010000001")), Some(window(DAY, "199", "199", "1200")));
        assert_eq!(node(&l, acc("A0010000002")), Some(window(DAY, "-100", "-100", "50")));
        assert_eq!(
            node(&l, DrawdownNode::Fund(*b"A001")),
            Some(window(DAY, "99", "99", "1250"))
        );
        assert_eq!(node(&l, DrawdownNode::Total), Some(window(DAY, "99", "99", "1250")));
        assert!(l.verify(&marks("10.2")).is_clean(), "{:?}", l.verify(&marks("10.2")));

        // A day without a range moves nothing at the same close.
        let before = l.state();
        l.roll(Market::CnA, NOV1 + 1, &close("10.2"), &Extremes::new()).unwrap();
        let windows = |s: &LedgerState| {
            (
                s.node_dd.clone(),
                s.positions
                    .iter()
                    .flat_map(|p| p.classes.values().map(|b| b.dd))
                    .collect::<Vec<_>>(),
            )
        };
        assert_eq!(windows(&l.state()), windows(&before));
        assert_eq!(l.kept_day(Market::CnA, NOV1).unwrap().extremes, None);

        // A held position without a window (a state without drawdown) takes no adverse point: its
        // window starts at the close.
        let mut state = l.state();
        for p in &mut state.positions {
            for b in p.classes.values_mut() {
                b.dd = DrawdownTrack::default();
                b.dd_open = DrawdownTrack::default();
            }
        }
        let mut bare = Ledger::restore(LedgerSettings::default(), state);
        bare.roll(Market::CnA, NOV1 + 2, &close("10.2"), &range("8", "12"))
            .unwrap();
        assert_eq!(
            bare.book(&long).unwrap().dd.window,
            Some(DrawdownWindow::start(NOV1 + 1, amt("199")))
        );
        assert_eq!(
            bare.book(&short).unwrap().dd.window,
            Some(DrawdownWindow::start(NOV1 + 1, amt("-100")))
        );
        let restored = Ledger::restore(LedgerSettings::default(), l.state());
        assert_eq!(restored.state(), l.state(), "the kept days' ranges survive a snapshot");
    }

    #[test]
    fn a_corrected_close_takes_the_drawdown_again_from_its_day() {
        // Two accounts buy 600000 on DAY; the first one's shares go back at their cost the next
        // day, it buys 200 again, and sells them on the 1st.
        let run = |close_of_day: &str| {
            let mut l = Ledger::new(LedgerSettings::default());
            l.apply_fill(&fill(1, 1, "A0010000001", Side::Buy, 1000, "10", 0))
                .unwrap();
            l.apply_fill(&fill(2, 2, "A0010000002", Side::Buy, 500, "10", 0))
                .unwrap();
            l.roll(Market::CnA, DAY + 1, &close(close_of_day), &Extremes::new())
                .unwrap();
            l.unseed(&key("A0010000001"), 1000).unwrap();
            l.apply_fill(&fill_on(DAY + 1, 1, Side::Buy, 200, "11")).unwrap();
            l.roll(Market::CnA, NOV1, &close("11.5"), &Extremes::new()).unwrap();
            l.apply_fill(&fill_on(NOV1, 1, Side::Sell, 200, "12")).unwrap();
            l
        };
        let right = run("9");
        let mut wrong = run("12");
        let k = key("A0010000001");
        // With a close of 12 the round's peak is 2,000 and it ends 2,000 below; with 9 it fell
        // 1,000 at the close and ended at its start.
        let ended_on = |l: &Ledger| {
            l.kept_day(Market::CnA, DAY + 1)
                .unwrap()
                .book(&k)
                .unwrap()
                .dd
                .ended
                .map(|e| e.mdd)
        };
        assert_eq!(
            (ended_on(&wrong), ended_on(&right)),
            (Some(amt("2000")), Some(amt("1000")))
        );
        assert_ne!(wrong.node_windows(), right.node_windows());

        assert!(wrong.correct_close(&SymbolKey::new(Market::CnA, "600000"), DAY, px("9")));
        assert_eq!(
            wrong.state(),
            right.state(),
            "every kept day and today as with the right close"
        );
        assert!(wrong.verify(&marks("12")).is_clean());
        // The last ended day can be corrected too; a day that is not kept cannot.
        assert!(wrong.correct_close(&SymbolKey::new(Market::CnA, "600000"), DAY + 1, px("11.2")));
        let mut again = right.clone();
        assert!(again.correct_close(&SymbolKey::new(Market::CnA, "600000"), DAY + 1, px("11.2")));
        assert_eq!(wrong.state(), again.state());
        assert!(!wrong.correct_close(&SymbolKey::new(Market::CnA, "600000"), 20261020, px("9")));
    }
}
