//! Property tests: random fill sequences over several accounts and funds, two markets, and
//! currencies with zero, two, and three minor-unit places, with flips, partial closes, day
//! rollovers, order cancellations, mark moves, and replayed ExecIDs. After every step the
//! invariants of the engine are checked against independent computations, the round of every
//! track against a model that follows the position from flat to flat, and the drawdown of every
//! track, account, fund, and the total against a model fed with the P&L to date computed from the
//! cash flows of the fills (`S = Σ cash + Q × close`). The fills of a day applied in any arrival
//! order give the rounds and the drawdown of ExecID order.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::{OrdStatus, Side};
use kunlun_common::position::{
    alloc_floor, Amount, Ccy, CcyDp, ChargeSource, Charges, DrawdownTrack, DrawdownWindow, OrderKey, PositionKey, Qty,
    Ratio, SymbolKey, TradeClass,
};
use kunlun_position::engine::book::{Applied, Ledger, LedgerError, LedgerSettings};
use kunlun_position::engine::calc::{self, PnlFigures, SymMarks};
use kunlun_position::engine::charges::{ChargeModel, ChargeRule, ConfigCharges, MarketCharges, SideFilter};
use kunlun_position::engine::drawdown::{Closes, DrawdownNode, Extremes, NodeWindows};
use kunlun_position::engine::fifo::Lot;
use kunlun_position::engine::round::{Leg, Round};
use kunlun_position::engine::{side_sign, Fill, FillSource, OrderEvent};
use proptest::prelude::*;

const ACCOUNTS: [&str; 5] = [
    "A0010000001",
    "A0010000002",
    "B0020000003",
    "C0030000004",
    "C0030000005",
];

/// (market, symbol, base price mantissa, tick in mantissa units, price scale)
const SYMBOLS: [(Market, &str, i64, i64, u8); 5] = [
    (Market::CnA, "600519", 1000, 1, 2),
    (Market::CnA, "000001", 500, 3, 2),
    (Market::Fx, "EURUSD", 108_000, 7, 5),
    (Market::Fx, "USDJPY", 151_000, 3, 3),
    (Market::Fx, "USDKWD", 30_700, 1, 5),
];

const START_DAY: u32 = 20261030;

#[derive(Clone, Copy, Debug)]
struct FillOp {
    acct: usize,
    sym: usize,
    buy: bool,
    qty: Qty,
    tick: i64,
    new_order: bool,
    /// Charges given with the fill in minor units, instead of the configured rules.
    reported: Option<(u32, u32)>,
}

#[derive(Clone, Debug)]
enum Op {
    Fill(FillOp),
    Roll { market: usize, close_tick: i64 },
    Replay { back: usize },
    Cancel { acct: usize, sym: usize, buy: bool },
    Mark { sym: usize, tick: i64 },
}

/// Steps over the first `accounts` accounts and every symbol.
fn op_in(accounts: usize) -> impl Strategy<Value = Op> {
    prop_oneof![
        10 => (0..accounts, 0..SYMBOLS.len(), any::<bool>(), 1..=600i64, 0..400i64, prop::bool::weighted(0.35), prop::option::weighted(0.2, (0..60u32, 0..40u32)))
            .prop_map(|(acct, sym, buy, qty, tick, new_order, reported)| Op::Fill(FillOp { acct, sym, buy, qty, tick, new_order, reported })),
        1 => (0..2usize, 0..400i64).prop_map(|(market, close_tick)| Op::Roll { market, close_tick }),
        2 => (0..40usize).prop_map(|back| Op::Replay { back }),
        1 => (0..accounts, 0..SYMBOLS.len(), any::<bool>()).prop_map(|(acct, sym, buy)| Op::Cancel { acct, sym, buy }),
        1 => (0..SYMBOLS.len(), 0..400i64).prop_map(|(sym, tick)| Op::Mark { sym, tick }),
    ]
}

fn op() -> impl Strategy<Value = Op> {
    op_in(ACCOUNTS.len())
}

fn run_ops(ops: Vec<Op>) -> Result<(), TestCaseError> {
    let mut w = World::new();
    for op in ops {
        match op {
            Op::Fill(f) => w.fill(f)?,
            Op::Roll { market, close_tick } => {
                w.roll(if market == 0 { Market::CnA } else { Market::Fx }, close_tick)?
            }
            Op::Replay { back } => w.replay(back)?,
            Op::Cancel { acct, sym, buy } => w.cancel(acct, sym, buy)?,
            Op::Mark { sym, tick } => w.marks[sym] = price(sym, tick),
        }
        w.check()?;
    }
    Ok(())
}

fn ratio(s: &str) -> Ratio {
    s.parse().unwrap()
}

/// A-shares: fee 0.1% both sides, tax 0.05% on sells. FX: fee 0.07% both sides, tax 0.015% on buys.
fn rules() -> BTreeMap<Market, (Ratio, SideFilter, Ratio, SideFilter)> {
    let mut m = BTreeMap::new();
    m.insert(
        Market::CnA,
        (ratio("0.001"), SideFilter::Both, ratio("0.0005"), SideFilter::Sell),
    );
    m.insert(
        Market::Fx,
        (ratio("0.0007"), SideFilter::Both, ratio("0.00015"), SideFilter::Buy),
    );
    m
}

fn model() -> ConfigCharges {
    let markets = rules()
        .into_iter()
        .map(|(m, (fr, fs, tr, ts))| {
            (
                m,
                MarketCharges {
                    fee: ChargeRule::new(fr, fs).unwrap(),
                    tax: ChargeRule::new(tr, ts).unwrap(),
                },
            )
        })
        .collect();
    ConfigCharges::new(markets, CcyDp::new())
}

fn market_index(m: Market) -> usize {
    match m {
        Market::CnA => 0,
        Market::Fx => 1,
    }
}

fn sym_key(i: usize) -> SymbolKey {
    SymbolKey::new(SYMBOLS[i].0, SYMBOLS[i].1)
}

fn price(i: usize, tick: i64) -> Price {
    let (_, _, base, step, scale) = SYMBOLS[i];
    Price {
        mantissa: base + tick * step,
        scale,
    }
}

/// Exact ceiling of `amount × rate` in minor units of `dp` places, computed independently.
fn ceil_charge(amount: Amount, rate: Ratio, dp: u8) -> Amount {
    let unit = 10i128.pow(u32::from(10 - dp));
    let den = 10i128.pow(u32::from(rate.scale())) * unit;
    let raw = amount.0 * i128::from(rate.mantissa());
    Amount((raw + den - 1).div_euclid(den) * unit)
}

/// Total figures, the lots of every track, and every order, for before/after comparisons.
type Snapshot = (
    BTreeMap<(Market, Ccy), PnlFigures>,
    Vec<(PositionKey, Vec<Lot>)>,
    Vec<String>,
);

/// Per-track running totals kept by the test.
#[derive(Default, Clone)]
struct Track {
    /// Σ realized over all days.
    realized: Amount,
    /// Σ (−s·q·p − fee − tax) over all fills.
    cash: Amount,
    /// Σ opening charges put into lots − Σ opening charges released by matches.
    lot_charges: Charges,
    /// The track's round, followed independently.
    round: RoundModel,
    /// The track's drawdown, fed with the model's round ends and starts and the closes.
    dd: DrawdownTrack,
}

/// The round of a track computed from the position alone: a fill against the position closes up
/// to the position (with its share of the fill's charges, floored to the minor unit), a round
/// ends when the position reaches zero, and the rest of the fill opens a round when none runs.
#[derive(Default, Clone, Debug)]
struct RoundModel {
    pos: Qty,
    since: u32,
    side: i8,
    closes: Leg,
    ended: Option<(i8, Leg)>,
}

impl RoundModel {
    /// Book a fill; returns whether a round ended and whether one started.
    fn fill(&mut self, s: Qty, q: Qty, px: &Price, ch: Charges, day: u32, dp: u8) -> (bool, bool) {
        let closing = if self.pos != 0 && self.pos.signum() != s {
            q.min(self.pos.abs())
        } else {
            0
        };
        let (mut ended, mut started) = (false, false);
        if closing > 0 {
            let cc = ch.share_floor(closing, q, dp);
            self.closes.qty += closing;
            self.closes.amt += Amount::per_unit(px).saturating_mul_qty(closing);
            self.closes.fee += cc.fee;
            self.closes.tax += cc.tax;
            self.pos += s * closing;
            if self.pos == 0 {
                self.ended = Some((self.side, std::mem::take(&mut self.closes)));
                self.since = 0;
                self.side = 0;
                ended = true;
            }
        }
        if q > closing {
            if self.side == 0 {
                self.since = day;
                self.side = if s > 0 { 1 } else { -1 };
                started = true;
            }
            self.pos += s * (q - closing);
        }
        (ended, started)
    }

    fn round(&self) -> Round {
        Round {
            since_day: self.since,
            side: self.side,
            lc: self.closes,
            ended_today: self.ended,
        }
    }
}

/// The liquidation cost of `leg` is its net amount per share truncated toward zero to
/// `price_scale + 4` places: off by less than one unit of the last place per share.
fn check_lc(leg: &Leg, side: i8, price_scale: u8, lc: Option<Price>) -> Result<(), TestCaseError> {
    if leg.qty == 0 {
        prop_assert_eq!(lc, None);
        return Ok(());
    }
    let lc = lc.ok_or_else(|| TestCaseError::fail("a round with closes has a liquidation cost"))?;
    prop_assert_eq!(lc.scale, price_scale + 4);
    let net = if side < 0 {
        leg.amt + leg.fee + leg.tax
    } else {
        leg.amt - leg.fee - leg.tax
    };
    let back = Amount::per_unit(&lc).saturating_mul_qty(leg.qty);
    let ulp = Amount::per_unit(&Price {
        mantissa: 1,
        scale: price_scale + 4,
    })
    .saturating_mul_qty(leg.qty);
    prop_assert!(
        back.abs() <= net.abs() && (net - back).abs() < ulp,
        "LC {lc} of {leg:?}"
    );
    Ok(())
}

struct World {
    ledger: Ledger,
    model: ConfigCharges,
    dp: CcyDp,
    days: [u32; 2],
    seq: u64,
    next_order: u64,
    open_orders: HashMap<(usize, usize, bool), u64>,
    order_filled: HashMap<OrderKey, u64>,
    marks: Vec<Price>,
    prev_close: Vec<Price>,
    applied: Vec<Fill>,
    tracks: HashMap<PositionKey, Track>,
    /// Drawdown windows of the accounts, funds, and total, fed with the sums of the tracks' `S`.
    nodes: NodeWindows,
}

impl World {
    fn new() -> Self {
        Self {
            ledger: Ledger::new(LedgerSettings {
                dp: CcyDp::new(),
                exec_keep_days: 3,
                history_days: 2,
            }),
            model: model(),
            dp: CcyDp::new(),
            days: [START_DAY; 2],
            seq: 0,
            next_order: 0,
            open_orders: HashMap::new(),
            order_filled: HashMap::new(),
            marks: (0..SYMBOLS.len()).map(|i| price(i, 0)).collect(),
            prev_close: (0..SYMBOLS.len()).map(|i| price(i, 0)).collect(),
            applied: Vec::new(),
            tracks: HashMap::new(),
            nodes: NodeWindows::new(),
        }
    }

    fn mark_source(&self) -> impl Fn(&SymbolKey) -> SymMarks + '_ {
        move |s: &SymbolKey| {
            let i = SYMBOLS
                .iter()
                .position(|(m, sym, ..)| *m == s.market && *sym == &*s.symbol)
                .unwrap();
            SymMarks::new(self.marks[i], self.prev_close[i])
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mk = self.mark_source();
        let books = self
            .ledger
            .books()
            .map(|(k, _, b)| (k, b.lots.iter().cloned().collect()))
            .collect();
        let orders = self.ledger.orders().map(|o| format!("{o:?}")).collect();
        (self.ledger.total_figures(&mk), books, orders)
    }

    fn fill(&mut self, op: FillOp) -> Result<(), TestCaseError> {
        let FillOp {
            acct,
            sym,
            buy,
            qty,
            tick,
            new_order,
            reported,
        } = op;
        let (market, symbol, ..) = SYMBOLS[sym];
        let day = self.days[market_index(market)];
        let side = if buy { Side::Buy } else { Side::Sell };
        let order_id = match self.open_orders.get(&(acct, sym, buy)) {
            Some(&id) if !new_order => id,
            _ => {
                self.next_order += 1;
                self.open_orders.insert((acct, sym, buy), self.next_order);
                self.next_order
            }
        };
        let okey = OrderKey::new(day, order_id);
        let cum = self.order_filled.entry(okey).or_default();
        *cum += qty as u64;
        self.seq += 1;
        let px = price(sym, tick);
        let ccy = Ccy::for_symbol(market, symbol).unwrap();
        let dp = self.dp.dp(ccy);
        let key = PositionKey::new(ACCOUNTS[acct].parse().unwrap(), sym_key(sym), TradeClass::Cash);
        let mut fill = Fill {
            exec_id: Arc::from(format!("{}{day}{:010}", market.exec_id_prefix(), self.seq)),
            exec_seq: self.seq,
            trading_day: day,
            order_id,
            key: key.clone(),
            ccy,
            side,
            qty,
            amount: Amount::of(&px, qty).unwrap(),
            px,
            ch: Charges::ZERO,
            ch_source: ChargeSource::Config,
            transact_time_us: 0,
            cum_qty: *cum,
            order_qty: 1_000_000,
            source: FillSource::Live,
        };
        match reported {
            None => {
                let (ch, src) = self.model.charges(&fill.charge_ctx());
                // Each market applies its own rules, rounded up to the minor unit and never below
                // the exact product.
                let (fr, fs, tr, ts) = rules()[&market];
                let unit = Amount::unit(dp);
                for (got, rate, filter) in [(ch.fee, fr, fs), (ch.tax, tr, ts)] {
                    let want = if filter.applies(side) {
                        ceil_charge(fill.amount, rate, dp)
                    } else {
                        Amount::ZERO
                    };
                    prop_assert_eq!(got, want);
                    prop_assert!(got.is_multiple_of_unit(dp));
                    if filter.applies(side) {
                        let scale = 10i128.pow(u32::from(rate.scale()));
                        let raw = fill.amount.0 * i128::from(rate.mantissa());
                        prop_assert!(got.0 * scale >= raw);
                        prop_assert!((got - unit).0 * scale < raw);
                    }
                }
                fill.ch = ch;
                fill.ch_source = src;
            }
            Some((fee, tax)) => {
                let unit = Amount::unit(dp);
                fill.ch = Charges::new(
                    unit.saturating_mul_qty(i64::from(fee)),
                    unit.saturating_mul_qty(i64::from(tax)),
                );
                fill.ch_source = ChargeSource::Report;
            }
        }

        let before: Vec<Lot> = self
            .ledger
            .book(&key)
            .map(|b| b.lots.iter().cloned().collect())
            .unwrap_or_default();
        let effect = match self.ledger.apply_fill(&fill) {
            Ok(Applied::Fill(e)) => *e,
            other => {
                return Err(TestCaseError::fail(format!(
                    "fill {} not applied: {other:?}",
                    fill.exec_id
                )));
            }
        };
        self.marks[sym] = px;
        let book = self.ledger.book(&key).unwrap();
        let s = side_sign(side);

        // I7: the fill's charges split exactly, and every part is whole minor units.
        prop_assert_eq!(effect.close_ch + effect.open_ch, fill.ch);
        prop_assert_eq!(
            effect.matches.iter().map(|m| m.close_ch).sum::<Charges>(),
            effect.close_ch
        );
        prop_assert!(effect.close_ch.is_valid_for(dp) && effect.open_ch.is_valid_for(dp));
        let closed: Qty = effect.matches.iter().map(|m| m.qty).sum();
        prop_assert_eq!(closed + effect.opened.as_ref().map_or(0, |l| l.qty.abs()), qty);
        for m in &effect.matches {
            prop_assert!(m.open_ch.is_valid_for(dp) && m.close_ch.is_valid_for(dp));
            let lot = before.iter().find(|l| l.open_exec_id == m.open_exec_id).unwrap();
            prop_assert_eq!(lot.qty.signum(), -s, "a fill only closes lots of the other side");
            let after = book.lots.iter().find(|l| l.open_exec_id == m.open_exec_id);
            if m.qty == lot.qty.abs() {
                // A full close releases every remaining charge of the lot.
                prop_assert_eq!(m.open_ch, lot.ch);
                prop_assert!(after.is_none());
            } else {
                prop_assert_eq!(m.open_ch, lot.ch.share_floor(m.qty, lot.qty.abs(), dp));
                let after = after.unwrap();
                prop_assert_eq!(after.ch, lot.ch - m.open_ch);
                prop_assert_eq!(after.qty, lot.qty + s * m.qty);
            }
        }
        if let Some(lot) = &effect.opened {
            prop_assert_eq!(lot.qty.signum(), s);
            prop_assert_eq!(lot.ch, effect.open_ch);
        }

        // Cash and charge conservation of the track over all days.
        let track = self.tracks.entry(key.clone()).or_default();
        track.realized += effect.realized;
        track.cash += Amount::per_unit(&px).saturating_mul_qty(-s * qty) - fill.ch.total();
        prop_assert!(
            effect.opened.is_some() || effect.open_ch.is_zero(),
            "opening charges without a lot"
        );
        if let Some(lot) = &effect.opened {
            track.lot_charges += lot.ch;
        }
        for m in &effect.matches {
            track.lot_charges -= m.open_ch;
        }
        prop_assert_eq!(
            track.realized,
            track.cash + book.cost(),
            "realized = cash flow + change of cost"
        );
        prop_assert_eq!(book.lots.charges(), track.lot_charges);

        // The round follows the position from flat to flat, and the drawdown window with it, at
        // the P&L to date of the flat position: the realized PnL of every day.
        let (ended, started) = track.round.fill(s, qty, &px, fill.ch, day, dp);
        if ended {
            track.dd.end_round(track.realized);
        }
        if started {
            track.dd.open(day, track.realized);
        }
        prop_assert_eq!(track.round.pos, book.qty());
        prop_assert_eq!(&book.round, &track.round.round(), "{}", key);
        prop_assert_eq!(&book.dd, &track.dd, "{}", key);
        let scale = SYMBOLS[sym].4;
        check_lc(&book.round.lc, book.round.side, scale, book.round.lc(scale))?;
        if let Some((side, leg)) = &book.round.ended_today {
            check_lc(leg, *side, scale, book.round.ended_lc(scale))?;
        }
        self.applied.push(fill);
        Ok(())
    }

    fn roll(&mut self, market: Market, close_tick: i64) -> Result<(), TestCaseError> {
        let mi = market_index(market);
        for (i, s) in SYMBOLS.iter().enumerate() {
            if s.0 == market {
                self.marks[i] = price(i, close_tick);
            }
        }
        let before = self.ledger.total_figures(&self.mark_source());
        let (from_day, to_day) = (self.days[mi], self.days[mi] + 1);
        let closes: Closes = SYMBOLS
            .iter()
            .enumerate()
            .filter(|(_, s)| s.0 == market)
            .map(|(i, _)| (sym_key(i), self.marks[i]))
            .collect();
        // The close of the ending day: every track's S = Σ cash + Q × close is a point of its
        // window, and their sums of the windows of its account, fund, and the total.
        let mut sums: BTreeMap<(DrawdownNode, Market, Ccy), Amount> = BTreeMap::new();
        for (k, t) in self.tracks.iter_mut().filter(|(k, _)| k.market() == market) {
            let s = t.cash + Amount::per_unit(&closes[&k.sym]).saturating_mul_qty(t.round.pos);
            t.dd.close_point(from_day, s, t.round.pos != 0);
            t.dd.roll();
            let ccy = Ccy::for_symbol(market, &k.sym.symbol).unwrap();
            for node in [
                DrawdownNode::Account(k.account),
                DrawdownNode::Fund(k.fund()),
                DrawdownNode::Total,
            ] {
                *sums.entry((node, market, ccy)).or_default() += s;
            }
        }
        for (node, s) in sums {
            let mut w: Option<DrawdownWindow> = self.nodes.get(&node).copied();
            DrawdownWindow::apply_close(&mut w, from_day, s);
            self.nodes.insert(node, w.unwrap());
        }
        let out = self
            .ledger
            .roll(market, to_day, &closes, &Extremes::new())
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        self.days[mi] = to_day;
        prop_assert_eq!(self.ledger.node_windows(), &self.nodes);
        for (i, s) in SYMBOLS.iter().enumerate() {
            if s.0 == market {
                self.prev_close[i] = self.marks[i];
            }
        }
        self.open_orders.retain(|(_, sym, _), _| SYMBOLS[*sym].0 != market);
        prop_assert!(out.archived_orders.iter().all(|o| o.pos.market() == market));
        let after = self.ledger.total_figures(&self.mark_source());
        for ((m, c), f) in &before {
            let g = after[&(*m, *c)];
            // Nothing is lost at the rollover: totals carry over, the position keeps its value.
            prop_assert_eq!(
                (f.cum_realized, f.cum_fee, f.cum_tax, f.unrealized, f.market_value),
                (g.cum_realized, g.cum_fee, g.cum_tax, g.unrealized, g.market_value,)
            );
            if *m == market {
                prop_assert_eq!(
                    (g.day_pnl, g.fee, g.tax, g.realized),
                    (Amount::ZERO, Amount::ZERO, Amount::ZERO, Amount::ZERO)
                );
            }
        }
        for (k, _, b) in self.ledger.books() {
            if k.market() == market {
                prop_assert_eq!(
                    (b.q_open, b.carry_qty, b.cost_open, b.carry_cost),
                    (b.qty(), b.qty(), b.cost(), b.cost())
                );
                // The round that ended on the day is forgotten; the running one carries over.
                let track = self.tracks.entry(k.clone()).or_default();
                track.round.ended = None;
                prop_assert_eq!(&b.round, &track.round.round());
                prop_assert_eq!(&b.round_open, &b.round);
                // So is the drawdown, with the point of the close.
                prop_assert_eq!(&b.dd, &track.dd, "{}", k);
                prop_assert_eq!(&b.dd_open, &b.dd);
                prop_assert!(b.dd_start.is_empty() && b.dd_steps.is_empty());
            }
        }
        Ok(())
    }

    fn replay(&mut self, back: usize) -> Result<(), TestCaseError> {
        if self.applied.is_empty() {
            return Ok(());
        }
        let fill = self.applied[self.applied.len() - 1 - back % self.applied.len()].clone();
        let before = self.snapshot();
        let current = self.days[market_index(fill.key.market())];
        match self.ledger.apply_fill(&fill) {
            Ok(Applied::Duplicate) => {}
            Err(LedgerError::PastDay { .. }) => prop_assert!(fill.trading_day < current),
            other => {
                return Err(TestCaseError::fail(format!("replayed {} gave {other:?}", fill.exec_id)));
            }
        }
        if fill.trading_day == current {
            prop_assert!(self.ledger.has_exec(&fill.exec_id));
        }
        // Applying the same ExecID again changes nothing.
        prop_assert_eq!(self.snapshot(), before);
        Ok(())
    }

    fn cancel(&mut self, acct: usize, sym: usize, buy: bool) -> Result<(), TestCaseError> {
        let Some(&order_id) = self.open_orders.get(&(acct, sym, buy)) else {
            return Ok(());
        };
        let day = self.days[market_index(SYMBOLS[sym].0)];
        let key = OrderKey::new(day, order_id);
        let cum = self.order_filled.get(&key).copied().unwrap_or(0);
        let before = self.snapshot().0;
        let pos = PositionKey::new(ACCOUNTS[acct].parse().unwrap(), sym_key(sym), TradeClass::Cash);
        let ev = OrderEvent {
            key,
            pos,
            side: if buy { Side::Buy } else { Side::Sell },
            status: OrdStatus::Canceled,
            order_qty: 1_000_000,
            cum_qty: cum,
            px: None,
        };
        self.ledger
            .apply_order_event(&ev)
            .map_err(|e| TestCaseError::fail(e.to_string()))?;
        self.open_orders.remove(&(acct, sym, buy));
        prop_assert_eq!(self.ledger.order(&key).unwrap().status, OrdStatus::Canceled);
        prop_assert_eq!(self.snapshot().0, before);
        Ok(())
    }

    /// I1–I6 and the lot invariants of every track, against independent sums.
    fn check(&self) -> Result<(), TestCaseError> {
        let mk = self.mark_source();
        let mut accounts: BTreeMap<FullAccount, BTreeMap<(Market, Ccy), PnlFigures>> = BTreeMap::new();
        for (k, ccy, b) in self.ledger.books() {
            let dp = self.dp.dp(ccy);
            // Lots: one side, non-zero, whole minor units of charges, running totals exact.
            let sign = b.qty().signum();
            for l in b.lots.iter() {
                prop_assert!(
                    l.qty != 0 && l.qty.signum() == sign,
                    "{k}: lot {l:?} against position {}",
                    b.qty()
                );
                prop_assert!(l.ch.is_valid_for(dp));
            }
            prop_assert_eq!(b.lots.iter().map(|l| l.qty).sum::<Qty>(), b.qty());
            prop_assert_eq!(b.lots.iter().map(Lot::cost).sum::<Amount>(), b.cost());
            // I1–I4: the carry row and the orders add up to the track in every figure.
            let sym = self.ledger.symbol_figures(&k, &mk).unwrap();
            let rows = self.ledger.order_rows(&k, &mk);
            let mut sum = PnlFigures::default();
            for (_, f) in &rows {
                sum += *f;
            }
            prop_assert_eq!(sum, sym, "{}", k);
            // I5.
            let marks = mk(&k.sym);
            let u_start = Amount::per_unit(&marks.m_prev).saturating_mul_qty(b.q_open) - b.cost_open;
            prop_assert_eq!(sym.day_net, sym.realized + sym.unrealized - u_start, "{}", k);
            prop_assert_eq!(sym.day_net, sym.day_pnl - sym.fee - sym.tax);
            prop_assert_eq!(sym.trading, calc::trading_from_legs(&b.legs, &marks.m));
            // The carry row holds only lots of earlier days, orders only lots of the current day.
            let day = self.days[market_index(k.market())];
            let carry: Qty = b.lots.iter().filter(|l| l.open_day < day).map(|l| l.qty).sum();
            prop_assert_eq!(carry, b.carry_qty);
            let by_order: Qty = self.ledger.orders_of(&k).map(|o| o.open_qty).sum();
            prop_assert_eq!(carry + by_order, b.qty());
            *accounts
                .entry(k.account)
                .or_default()
                .entry((k.market(), ccy))
                .or_default() += sym;
        }
        // I6: account = Σ symbol, fund = Σ account, total = Σ fund.
        let mut funds: BTreeMap<[u8; 4], BTreeMap<(Market, Ccy), PnlFigures>> = BTreeMap::new();
        for (a, expected) in &accounts {
            prop_assert_eq!(&self.ledger.account_figures(a, &mk), expected);
            for (mc, f) in expected {
                *funds.entry(a.fund).or_default().entry(*mc).or_default() += *f;
            }
        }
        let mut total: BTreeMap<(Market, Ccy), PnlFigures> = BTreeMap::new();
        for (b, expected) in &funds {
            let got = self.ledger.fund_figures(b, &mk);
            prop_assert_eq!(&got, expected);
            for (mc, f) in expected {
                *total.entry(*mc).or_default() += *f;
            }
        }
        prop_assert_eq!(self.ledger.total_figures(&mk), total);
        let report = self.ledger.verify(&mk);
        prop_assert!(report.is_clean(), "{:?}", report);
        Ok(())
    }
}

/// Fill `seq` of `day` by account `acct` in 600519, its own order, with the configured charges.
fn day_fill(model: &ConfigCharges, day: u32, seq: u64, (acct, buy, qty, tick): (usize, bool, Qty, i64)) -> Fill {
    let px = price(0, tick);
    let mut f = Fill {
        exec_id: Arc::from(format!("A{day}{seq:010}")),
        exec_seq: seq,
        trading_day: day,
        order_id: u64::from(day % 100) * 1_000_000 + seq,
        key: PositionKey::new(ACCOUNTS[acct].parse().unwrap(), sym_key(0), TradeClass::Cash),
        ccy: Ccy::CNY,
        side: if buy { Side::Buy } else { Side::Sell },
        qty,
        amount: Amount::of(&px, qty).unwrap(),
        px,
        ch: Charges::ZERO,
        ch_source: ChargeSource::Config,
        transact_time_us: 0,
        cum_qty: qty as u64,
        order_qty: qty as u64,
        source: FillSource::Live,
    };
    let (ch, src) = model.charges(&f.charge_ctx());
    f.ch = ch;
    f.ch_source = src;
    f
}

/// One fill of [`day_fill`]: account (of the first two), buy, quantity, price tick.
type DayStep = (usize, bool, Qty, i64);

/// A first day of fills, a second day of fills, and an arrival order of the second day.
fn arrival_days() -> impl Strategy<Value = (Vec<DayStep>, Vec<DayStep>, Vec<usize>)> {
    let step = || (0..2usize, any::<bool>(), 1..300i64, 0..200i64);
    (
        prop::collection::vec(step(), 0..12),
        prop::collection::vec(step(), 1..30),
    )
        .prop_flat_map(|(first, second)| {
            let n = second.len();
            (
                Just(first),
                Just(second),
                Just((0..n).collect::<Vec<_>>()).prop_shuffle(),
            )
        })
}

fn applied(l: &mut Ledger, f: &Fill) -> Result<Applied, TestCaseError> {
    l.apply_fill(f)
        .map_err(|e| TestCaseError::fail(format!("{}: {e}", f.exec_id)))
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    /// The second day's fills applied in ExecID order and in a shuffled order give the same
    /// round and opening round on every track, and both are the rounds of the model applied in
    /// ExecID order; the drawdown (its start of the day, its steps, the windows of the accounts,
    /// funds, and total) is the same as well.
    #[test]
    fn rounds_do_not_depend_on_the_arrival_order((first, second, order) in arrival_days()) {
        let model = model();
        let (d1, d2) = (START_DAY, START_DAY + 1);
        let first: Vec<Fill> = first.into_iter().enumerate().map(|(i, s)| day_fill(&model, d1, i as u64 + 1, s)).collect();
        let second: Vec<Fill> = second.into_iter().enumerate().map(|(i, s)| day_fill(&model, d2, i as u64 + 1, s)).collect();
        let settings = LedgerSettings { dp: CcyDp::new(), exec_keep_days: 3, history_days: 2 };
        let mut ordered = Ledger::new(settings.clone());
        let mut shuffled = Ledger::new(settings);
        for l in [&mut ordered, &mut shuffled] {
            l.set_day(Market::CnA, d1).map_err(|e| TestCaseError::fail(e.to_string()))?;
            for f in &first {
                applied(l, f)?;
            }
            let closes = Closes::from([(sym_key(0), price(0, 50))]);
            l.roll(Market::CnA, d2, &closes, &Extremes::new()).map_err(|e| TestCaseError::fail(e.to_string()))?;
        }
        for f in &second {
            prop_assert!(matches!(applied(&mut ordered, f)?, Applied::Fill(_)));
        }
        let mk = |_: &SymbolKey| SymMarks::new(price(0, 100), price(0, 90));
        for i in &order {
            applied(&mut shuffled, &second[*i])?;
            let report = shuffled.verify(&mk);
            prop_assert!(report.is_clean(), "{:?}", report);
        }

        let mut rounds: BTreeMap<PositionKey, RoundModel> = BTreeMap::new();
        for f in &first {
            rounds.entry(f.key.clone()).or_default().fill(f.sign(), f.qty, &f.px, f.ch, d1, 2);
        }
        for r in rounds.values_mut() {
            r.ended = None;
        }
        let open = rounds.clone();
        for f in &second {
            rounds.entry(f.key.clone()).or_default().fill(f.sign(), f.qty, &f.px, f.ch, d2, 2);
        }
        prop_assert_eq!(shuffled.node_windows(), ordered.node_windows());
        for (k, _, b) in ordered.books() {
            let s = shuffled.book(&k).unwrap();
            prop_assert_eq!(&s.round, &b.round, "{}", k);
            prop_assert_eq!(&s.round_open, &b.round_open, "{}", k);
            prop_assert_eq!((&s.dd, &s.dd_open, &s.dd_steps), (&b.dd, &b.dd_open, &b.dd_steps), "{}", k);
            // A window runs exactly while the round runs (every track was opened by a fill).
            prop_assert_eq!(b.dd.window.is_some(), b.round.is_running(), "{}", k);
            prop_assert_eq!(&b.round, &rounds[&k].round(), "{}", k);
            prop_assert_eq!(&b.round_open, &open.get(&k).map(RoundModel::round).unwrap_or_default(), "{}", k);
        }
    }

    #[test]
    fn invariants_hold_for_random_sequences(ops in prop::collection::vec(op(), 1..90)) {
        run_ops(ops)?;
    }

    /// Two accounts and long sequences: many flips and partial closes per track.
    #[test]
    fn invariants_hold_for_long_sequences_on_few_tracks(ops in prop::collection::vec(op_in(2), 100..240)) {
        run_ops(ops)?;
    }

    #[test]
    fn processing_a_sequence_twice_equals_once(ops in prop::collection::vec(op(), 1..60)) {
        let mut once = World::new();
        let mut fills = Vec::new();
        // Fills only, on one trading day, so that every second application is a duplicate.
        for op in ops {
            if let Op::Fill(f) = op {
                once.fill(f)?;
                fills.push(once.applied.last().unwrap().clone());
            }
        }
        let mut twice = Ledger::new(LedgerSettings { dp: CcyDp::new(), exec_keep_days: 3, history_days: 2 });
        for f in fills.iter().chain(fills.iter()) {
            twice.apply_fill(f).map_err(|e| TestCaseError::fail(e.to_string()))?;
        }
        let mk = once.mark_source();
        prop_assert_eq!(twice.total_figures(&mk), once.ledger.total_figures(&mk));
        for (k, _, b) in once.ledger.books() {
            prop_assert_eq!(twice.book(&k), Some(b));
        }
        prop_assert_eq!(twice.rollup(), once.ledger.rollup());
    }

    #[test]
    fn charge_allocation_is_exact(fee in 0i64..1_000_000, tax in 0i64..1_000_000, weights in prop::collection::vec(1i64..100_000, 1..8), dp in 0u8..=3) {
        let unit = Amount::unit(dp);
        let ch = Charges::new(unit.saturating_mul_qty(fee), unit.saturating_mul_qty(tax));
        let parts = ch.alloc_floor(&weights, dp);
        prop_assert_eq!(parts.iter().copied().sum::<Charges>(), ch);
        prop_assert!(parts.iter().all(|p| p.is_valid_for(dp)));
        prop_assert_eq!(alloc_floor(ch.fee, &weights, dp).into_iter().sum::<Amount>(), ch.fee);
        let total: Qty = weights.iter().sum();
        for (i, w) in weights.iter().enumerate() {
            let share = ch.share_floor(*w, total, dp);
            prop_assert!(share.is_valid_for(dp));
            prop_assert!(share.fee <= ch.fee && share.tax <= ch.tax);
            if i + 1 < weights.len() {
                prop_assert_eq!(parts[i], share);
            }
        }
    }
}
