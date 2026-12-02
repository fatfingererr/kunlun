//! Drawdown state of the ledger: the window of every position track and of every account, fund,
//! and the total, per market and currency.
//!
//! The series, the window fields, and the point and read formulas are those of
//! [`kunlun_common::position::drawdown`]: the series of a node is its P&L to date
//! `S = cum_realized + unrealized` ([`calc::to_date`]), and a window keeps `(since_day, B, P, M)`.
//!
//! | State | Where | Changes |
//! |---|---|---|
//! | the window of a track's running round and the round that ended on its day ([`DrawdownTrack`]) | [`ClassBook::dd`] | a [`DdStep`] when the position leaves zero or comes back to it; the close of the day at the rollover |
//! | the track's drawdown at the start of the day, with the steps that made it and the steps of the day after it | [`ClassBook::dd_open`], [`ClassBook::dd_start`], [`ClassBook::dd_steps`] | as the opening lots and the opening round: the rollover, lots booked or taken out at the start of the day, a rebuilt day |
//! | the window of every account, fund, and the total per (market, currency) ([`NodeWindows`]) | [`Ledger`](super::book::Ledger) | the close of every trading day of the market; never reset |
//!
//! A step happens while the position is flat, so the `S` it carries needs no price: it is the
//! track's realized PnL to date, `cum.realized + realized`. A fill that crosses zero makes two
//! steps with the same `S`: [`DdStep::End`] for its closing part, then [`DdStep::Open`] for its
//! opening part.
//!
//! The close of a trading day (the rollover of its market, with the closes and the price ranges
//! frozen for it) is a point of every window of the market. Before it, every window that exists
//! takes the day's adverse point ([`DrawdownWindow::extreme`]: the drawdown can deepen, the peak
//! stays):
//!
//! | Node | `S_adv`, the adverse point | `S` at the close | Without a window |
//! |---|---|---|---|
//! | track | `cum_realized + unrealized` at the adverse price of the symbol's range ([`adverse_s`]: the low for a long position, the high for a short one, with the position at the close); none for a flat position or a symbol without a range | `cum_realized + unrealized` at the symbol's close ([`close_marks`]) | no adverse point; a held position starts one at the close |
//! | account, fund, total | the sum of its tracks' `S_adv`, a track without one counting at its `S` ([`close_nodes`]) | the sum of `S` of its tracks of the market and currency, flat tracks included | no adverse point; it starts one at the close |
//!
//! The price range of a symbol over a trading day ([`DayRange`]) is the lowest low and the highest
//! high of its bars of that day; the ranges of a market's day ([`Extremes`]) are frozen into the
//! rollover record like the closes. A day without ranges (a weekend, a holiday, a halted symbol)
//! takes no adverse point, so the windows move exactly as with the closes alone.
//!
//! A symbol without a close counts at zero, as the end-of-day export values it. Every state change
//! is therefore a function of the fills, the lots booked and taken out, and the closes and ranges
//! of the rollover records, so a WAL replay rebuilds it exactly, and the rollover applies the same
//! function live and in a replay.
//!
//! A read of the current day folds the ranges of the day so far in the same way, without changing
//! the state: a track's window takes the adverse point of its current position, a node's the sum
//! of its tracks' ([`node_adverse_s`]), each before the point of the read.
//!
//! Rebuilds keep the state independent of the arrival order and of corrections of the closes:
//!
//! | Rebuild | Tracks | Accounts, funds, total |
//! |---|---|---|
//! | a fill of the current day out of ExecID order | the day again from [`ClassBook::dd_open`] | unchanged (they change only at closes) |
//! | a late fill (of a kept earlier day) | its day again from its start, every later kept day and the current day from the drawdown the day before ended with at its adverse point and its close | every close from the fill's day on ([`Ledger`](super::book::Ledger) keeps the windows before the close of every kept day, its closes, and its ranges) |
//! | a corrected close of a kept day | the tracks of the symbol, from the next day on: the day's start and steps again from the drawdown carried in ([`replay_steps`]) | every close from the corrected day on |
//!
//! Every rebuild takes each kept day's adverse point and close point in that order, as the
//! rollover did.
//!
//! A kept day without its closes (kept by a state written before closes were kept) takes no close
//! point in a rebuild: the drawdown is carried over it as it is, until the backfill from the
//! end-of-day exports ([`super::backfill`]) gives it its closes and its steps
//! ([`Ledger::apply_drawdown_backfill`](super::book::Ledger::apply_drawdown_backfill)).
//!
//! Where only the position at the start and at the end of a day is known (an end-of-day export, a
//! kept day without steps), the steps of the day are taken at a daily granularity
//! ([`day_steps`]):
//!
//! | Start of the day | End of the day | Steps |
//! |---|---|---|
//! | flat | held | [`DdStep::Open`] at the P&L to date of the start of the day |
//! | held | flat | [`DdStep::End`] at the P&L to date of the end of the day |
//! | held on one side | held on the other side | `End`, then `Open`, both at the P&L to date of the end of the day |
//! | flat, with a running window | flat | `End` at the P&L to date of the end of the day |
//! | otherwise | | none |
//!
//! A round that both starts and ends within the day is not seen, and a round started after a close
//! on the same day starts at the P&L to date of the start of the day.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{Amount, Ccy, DrawdownTrack, DrawdownWindow, FundId, PnlLevel, Qty, SymbolKey};

use super::book::{ClassBook, Ledger};
use super::calc::{self, MarkSource, SymMarks};

/// The closes of one trading day of a market, by symbol.
pub type Closes = BTreeMap<SymbolKey, Price>;

/// The price range of one symbol over one trading day (or over one bar): its lowest low and its
/// highest high.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DayRange {
    /// Lowest price.
    pub low: Price,
    /// Highest price.
    pub high: Price,
}

impl DayRange {
    /// The range from `low` to `high`; `None` unless `0 < low ≤ high`.
    pub fn new(low: Price, high: Price) -> Option<DayRange> {
        (low.is_positive() && low.cmp_value(&high) != Ordering::Greater).then_some(DayRange { low, high })
    }

    /// The range covering `self` and `other`.
    pub fn union(self, other: DayRange) -> DayRange {
        let low = if other.low.cmp_value(&self.low) == Ordering::Less {
            other.low
        } else {
            self.low
        };
        let high = if other.high.cmp_value(&self.high) == Ordering::Greater {
            other.high
        } else {
            self.high
        };
        DayRange { low, high }
    }

    /// The adverse price of a position of `qty`: the low for a long position, the high for a short
    /// one; `None` for a flat position.
    pub fn adverse(&self, qty: Qty) -> Option<Price> {
        match qty.cmp(&0) {
            Ordering::Greater => Some(self.low),
            Ordering::Less => Some(self.high),
            Ordering::Equal => None,
        }
    }
}

/// The price ranges of one trading day of a market, by symbol.
pub type Extremes = BTreeMap<SymbolKey, DayRange>;

/// The P&L to date of `book` at the adverse price of `range` for its position: `None` for a flat
/// position.
pub fn adverse_at(book: &ClassBook, range: &DayRange) -> Option<Amount> {
    let px = range.adverse(book.qty())?;
    Some(calc::to_date(&calc::day_figures(book, &SymMarks::new(px, px))))
}

/// The P&L to date of `book` of symbol `sym` at the adverse price of the symbol's range in
/// `extremes` ([`adverse_at`]); `None` for a flat position or a symbol without a range.
pub fn adverse_s(book: &ClassBook, sym: &SymbolKey, extremes: &Extremes) -> Option<Amount> {
    extremes.get(sym).and_then(|r| adverse_at(book, r))
}

/// One change of a track's drawdown during its trading day, with the track's P&L to date at that
/// moment (the position is flat then).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DdStep {
    /// The position leaves zero: a window starts at this P&L to date.
    Open(Amount),
    /// The position is back at zero: the running window takes this P&L to date and ends.
    End(Amount),
}

impl DdStep {
    /// Apply the step to `track` on trading day `day`.
    pub fn apply(self, track: &mut DrawdownTrack, day: u32) {
        match self {
            DdStep::Open(s) => track.open(day, s),
            DdStep::End(s) => track.end_round(s),
        }
    }
}

/// `track` with `steps` applied in order on trading day `day`.
pub fn replay_steps(mut track: DrawdownTrack, steps: &[DdStep], day: u32) -> DrawdownTrack {
    for step in steps {
        step.apply(&mut track, day);
    }
    track
}

/// The steps of a day at a daily granularity (see the module documentation): the position
/// `q_open` at the start of the day and `qty` at its end, the P&L to date `s_start` at the start
/// of the day and `s_end` at its end, and whether the track starts the day with a running window.
pub fn day_steps(q_open: Qty, qty: Qty, s_start: Amount, s_end: Amount, has_window: bool) -> Vec<DdStep> {
    match (q_open, qty) {
        (0, 0) if has_window => vec![DdStep::End(s_end)],
        (0, 0) => Vec::new(),
        (0, _) => vec![DdStep::Open(s_start)],
        (_, 0) => vec![DdStep::End(s_end)],
        (a, b) if a.signum() != b.signum() => vec![DdStep::End(s_end), DdStep::Open(s_end)],
        _ => Vec::new(),
    }
}

/// A node above the position tracks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DrawdownNode {
    /// The whole book.
    Total,
    /// One fund.
    Fund(FundId),
    /// One account.
    Account(FullAccount),
}

impl DrawdownNode {
    /// PnL level of the node.
    pub const fn level(&self) -> PnlLevel {
        match self {
            DrawdownNode::Total => PnlLevel::Total,
            DrawdownNode::Fund(_) => PnlLevel::Fund,
            DrawdownNode::Account(_) => PnlLevel::Account,
        }
    }

    /// Whether the tracks of `account` belong to the node.
    pub fn holds(&self, account: &FullAccount) -> bool {
        match self {
            DrawdownNode::Total => true,
            DrawdownNode::Fund(f) => account.fund == *f,
            DrawdownNode::Account(a) => a == account,
        }
    }
}

/// Drawdown windows of the accounts, funds, and the total, per (node, market, currency).
pub type NodeWindows = BTreeMap<(DrawdownNode, Market, Ccy), DrawdownWindow>;

/// Marks of a close point: the close of a symbol as `M` and `M_prev`, zero for a symbol without
/// a close.
pub struct AtCloses<'a>(pub &'a Closes);

impl MarkSource for AtCloses<'_> {
    fn marks(&self, sym: &SymbolKey) -> SymMarks {
        let m = self.0.get(sym).copied().unwrap_or(Price::ZERO);
        SymMarks::new(m, m)
    }
}

/// The marks a close point of `closes` values a symbol at ([`AtCloses`]).
pub fn close_marks(closes: &Closes, sym: &SymbolKey) -> SymMarks {
    AtCloses(closes).marks(sym)
}

/// The P&L to date of `book` of symbol `sym` at `closes`.
pub fn close_s(book: &ClassBook, sym: &SymbolKey, closes: &Closes) -> Amount {
    calc::to_date(&calc::day_figures(book, &close_marks(closes, sym)))
}

/// One track at the close of its day: its account and currency, its P&L to date at the close,
/// and its adverse point (the close's `s` for a track without one).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackClose {
    /// Account of the track.
    pub account: FullAccount,
    /// Trade currency.
    pub ccy: Ccy,
    /// P&L to date at the close.
    pub s: Amount,
    /// P&L to date at the adverse price of the day's range; `s` without one.
    pub s_adv: Amount,
}

impl TrackClose {
    /// The track of `account` in `ccy` at the close `s`, with its adverse point `s_adv` when it
    /// has one.
    pub fn new(account: FullAccount, ccy: Ccy, s: Amount, s_adv: Option<Amount>) -> Self {
        TrackClose {
            account,
            ccy,
            s,
            s_adv: s_adv.unwrap_or(s),
        }
    }
}

/// The close of trading day `day` of `market` applied to `windows`: every account, fund, and the
/// total with a track in `points` (one per track of the market) takes, per currency, the sum of
/// its tracks' adverse points as its adverse point ([`DrawdownWindow::extreme`]) and then the sum
/// of their `S` as its close point; a node without a window takes no adverse point and starts one
/// at the close.
pub fn close_nodes(windows: &mut NodeWindows, market: Market, day: u32, points: impl IntoIterator<Item = TrackClose>) {
    let mut sums: BTreeMap<(DrawdownNode, Market, Ccy), (Amount, Amount)> = BTreeMap::new();
    for p in points {
        for node in [
            DrawdownNode::Account(p.account),
            DrawdownNode::Fund(p.account.fund),
            DrawdownNode::Total,
        ] {
            let e = sums.entry((node, market, p.ccy)).or_default();
            e.0 += p.s;
            e.1 += p.s_adv;
        }
    }
    for (key, (s, s_adv)) in sums {
        let mut slot = windows.get(&key).copied();
        if let Some(w) = slot.as_mut() {
            w.extreme(s_adv);
        }
        DrawdownWindow::apply_close(&mut slot, day, s);
        if let Some(w) = slot {
            windows.insert(key, w);
        }
    }
}

/// The adverse point of `node` in `market` and `ccy` for a read: `s`, the node's P&L to date at
/// `marks`, with every held track of the node whose symbol has a range in `extremes` valued at its
/// adverse price instead ([`adverse_s`]); `None` when no held track of the node has a range (the
/// node takes no adverse point, so a read without ranges never carries the point of the moment).
pub fn node_adverse_s(
    ledger: &Ledger,
    marks: &dyn MarkSource,
    extremes: &Extremes,
    node: DrawdownNode,
    market: Market,
    ccy: Ccy,
    s: Amount,
) -> Option<Amount> {
    if extremes.is_empty() {
        return None;
    }
    ledger
        .books()
        .filter(|(k, c, _)| k.market() == market && *c == ccy && node.holds(&k.account))
        .filter_map(|(k, _, book)| {
            adverse_s(book, &k.sym, extremes)
                .map(|adv| adv - calc::to_date(&calc::day_figures(book, &marks.marks(&k.sym))))
        })
        .fold(None, |acc: Option<Amount>, d| Some(acc.unwrap_or(s) + d))
}

/// Broken invariants of one window, as text: a peak below the base or a negative drawdown.
pub fn window_violations(w: &DrawdownWindow) -> Option<String> {
    (w.peak < w.base || w.mdd.is_negative())
        .then(|| format!("window {w:?} has a peak below its base or a negative drawdown"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn acct(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    #[test]
    fn steps_replay_into_the_track() {
        let day = 20261119;
        let mut held = DrawdownTrack {
            window: Some(DrawdownWindow {
                since_day: 20261113,
                base: Amount::ZERO,
                peak: a("5459.1"),
                mdd: a("6000"),
            }),
            ended: None,
        };
        let steps = [DdStep::End(a("1429.1")), DdStep::Open(a("1429.1"))];
        let mut live = held;
        for s in steps {
            s.apply(&mut live, day);
        }
        assert_eq!(replay_steps(held, &steps, day), live);
        assert_eq!(live.window, Some(DrawdownWindow::start(day, a("1429.1"))));
        assert_eq!(live.ended.map(|e| (e.mdd, e.pnl)), Some((a("6000"), a("1429.1"))));
        // Without steps nothing changes.
        held.roll();
        assert_eq!(replay_steps(held, &[], day), held);
    }

    #[test]
    fn nodes_measure_the_sums_of_their_tracks() {
        let (m, day) = (Market::CnA, 20261113);
        let mut w = NodeWindows::new();
        let p = |acc: &str, s: &str| TrackClose::new(acct(acc), Ccy::CNY, a(s), None);
        close_nodes(
            &mut w,
            m,
            day,
            [
                p("A0010000001", "100"),
                p("A0010000001", "-40"),
                p("A0010000002", "10"),
                p("B0020000003", "5"),
            ],
        );
        let get = |w: &NodeWindows, n: DrawdownNode| w[&(n, m, Ccy::CNY)];
        assert_eq!(
            get(&w, DrawdownNode::Account(acct("A0010000001"))),
            DrawdownWindow::start(day, a("60"))
        );
        assert_eq!(
            get(&w, DrawdownNode::Fund(*b"A001")),
            DrawdownWindow::start(day, a("70"))
        );
        assert_eq!(get(&w, DrawdownNode::Total), DrawdownWindow::start(day, a("75")));
        assert_eq!(w.len(), 6);
        // The next close takes the point on the existing windows.
        close_nodes(
            &mut w,
            m,
            day + 1,
            [p("A0010000001", "20"), p("A0010000002", "10"), p("B0020000003", "5")],
        );
        let acc = get(&w, DrawdownNode::Account(acct("A0010000001")));
        assert_eq!(
            (acc.since_day, acc.base, acc.peak, acc.mdd),
            (day, a("60"), a("60"), a("40"))
        );
        assert_eq!(get(&w, DrawdownNode::Total).mdd, a("40"));
        assert_eq!(DrawdownNode::Fund(*b"A001").level(), PnlLevel::Fund);
        assert!(window_violations(&acc).is_none());
        assert!(window_violations(&DrawdownWindow { peak: a("-1"), ..acc }).is_some());
    }

    #[test]
    fn steps_of_a_day_follow_the_position_at_its_start_and_end() {
        let (start, end) = (a("100"), a("-40"));
        assert_eq!(day_steps(0, 500, start, end, false), vec![DdStep::Open(start)]);
        assert_eq!(day_steps(500, 0, start, end, true), vec![DdStep::End(end)]);
        assert_eq!(
            day_steps(500, -200, start, end, true),
            vec![DdStep::End(end), DdStep::Open(end)]
        );
        assert_eq!(
            day_steps(-200, 300, start, end, true),
            vec![DdStep::End(end), DdStep::Open(end)]
        );
        assert!(day_steps(500, 800, start, end, true).is_empty());
        assert!(
            day_steps(500, 800, start, end, false).is_empty(),
            "the close starts the window of a held position"
        );
        assert!(day_steps(0, 0, start, end, false).is_empty());
        // Flat at both ends with a running window: the lots left at the start of the day.
        assert_eq!(day_steps(0, 0, start, end, true), vec![DdStep::End(end)]);
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn range(low: &str, high: &str) -> DayRange {
        DayRange::new(px(low), px(high)).unwrap()
    }

    #[test]
    fn ranges_give_the_adverse_price_of_a_position() {
        let r = range("22.56", "23.91");
        assert_eq!(
            (r.adverse(133_800), r.adverse(-500), r.adverse(0)),
            (Some(px("22.56")), Some(px("23.91")), None)
        );
        assert_eq!(
            DayRange::new(px("10"), px("10.00")),
            Some(DayRange {
                low: px("10"),
                high: px("10.00")
            }),
            "a bar without a move"
        );
        assert_eq!(DayRange::new(px("10.01"), px("10")), None, "a low above the high");
        assert_eq!(DayRange::new(Price::ZERO, px("10")), None);
        // Prices of different scales compare by value.
        let u = range("10.5", "11").union(range("10.40", "10.90"));
        assert_eq!(
            u,
            DayRange {
                low: px("10.40"),
                high: px("11")
            }
        );
        assert_eq!(range("10.5", "11").union(range("10.5", "11")), range("10.5", "11"));
    }

    /// A book of 600000 of `account` holding `qty` (a negative one short) opened at 10.00 without
    /// charges.
    fn held(qty: Qty) -> ClassBook {
        use crate::engine::fifo::Lot;
        use kunlun_common::position::{Charges, OrderKey};
        let mut b = ClassBook::new(20261113);
        b.seed(Lot {
            open_exec_id: "S-1".into(),
            open_order: OrderKey::new(20261112, 0),
            open_day: 20261112,
            qty,
            px: px("10"),
            ch: Charges::ZERO,
        });
        b
    }

    #[test]
    fn a_long_position_is_valued_at_the_low_and_a_short_one_at_the_high() {
        let sym = SymbolKey::new(Market::CnA, "600000");
        let extremes = Extremes::from([(sym.clone(), range("9.20", "10.70"))]);
        // 1,000 long from 10.00: 800 below the cost at 9.20; 1,000 short: 700 below at 10.70.
        assert_eq!(adverse_s(&held(1000), &sym, &extremes), Some(a("-800")));
        assert_eq!(adverse_s(&held(-1000), &sym, &extremes), Some(a("-700")));
        // At its close of 10.30 the long position is at 300, the short one at -300.
        let closes = Closes::from([(sym.clone(), px("10.30"))]);
        assert_eq!(
            (
                close_s(&held(1000), &sym, &closes),
                close_s(&held(-1000), &sym, &closes)
            ),
            (a("300"), a("-300"))
        );
        // No range, or no position: no adverse point.
        assert_eq!(
            adverse_s(&held(1000), &SymbolKey::new(Market::CnA, "600001"), &extremes),
            None
        );
        assert_eq!(adverse_s(&ClassBook::new(20261113), &sym, &extremes), None);
    }

    #[test]
    fn nodes_take_the_sum_of_their_adverse_points_before_their_close() {
        let (m, day) = (Market::CnA, 20261113);
        let start = |s: &str| DrawdownWindow::start(20261112, a(s));
        let acc = |s: &str| (DrawdownNode::Account(acct(s)), m, Ccy::CNY);
        let mut w = NodeWindows::from([
            (acc("A0010000001"), start("100")),
            ((DrawdownNode::Total, m, Ccy::CNY), start("100")),
        ]);
        // A0010000001: one track at -800 at its low (close 300), one without a range at 50, one
        // short at -700 at its high (close -300). B0020000003 is new: it starts at its close.
        let points = [
            TrackClose::new(acct("A0010000001"), Ccy::CNY, a("300"), Some(a("-800"))),
            TrackClose::new(acct("A0010000001"), Ccy::CNY, a("50"), None),
            TrackClose::new(acct("A0010000001"), Ccy::CNY, a("-300"), Some(a("-700"))),
            TrackClose::new(acct("B0020000003"), Ccy::CNY, a("40"), Some(a("-60"))),
        ];
        close_nodes(&mut w, m, day, points);
        // The account: adverse -1,450 (100 above it is the peak), close 50.
        assert_eq!(
            w[&acc("A0010000001")],
            DrawdownWindow {
                since_day: 20261112,
                base: a("100"),
                peak: a("100"),
                mdd: a("1550")
            }
        );
        assert_eq!(
            w[&acc("B0020000003")],
            DrawdownWindow::start(day, a("40")),
            "no adverse point on the day a window starts"
        );
        assert_eq!(
            w[&(DrawdownNode::Fund(*b"B002"), m, Ccy::CNY)],
            DrawdownWindow::start(day, a("40"))
        );
        // The total holds both accounts: adverse -1,510, close 90.
        assert_eq!(w[&(DrawdownNode::Total, m, Ccy::CNY)].mdd, a("1610"));
        // Without ranges the adverse points are the closes: the windows move as with the closes.
        let mut x = NodeWindows::from([(acc("A0010000001"), start("100"))]);
        let mut y = x.clone();
        close_nodes(
            &mut x,
            m,
            day,
            [TrackClose::new(acct("A0010000001"), Ccy::CNY, a("70"), None)],
        );
        y.get_mut(&acc("A0010000001")).unwrap().point(a("70"));
        assert_eq!(x[&acc("A0010000001")], y[&acc("A0010000001")]);
        assert!(
            DrawdownNode::Fund(*b"A001").holds(&acct("A0010000002"))
                && !DrawdownNode::Fund(*b"A001").holds(&acct("B0020000003"))
        );
        assert!(
            DrawdownNode::Total.holds(&acct("B0020000003"))
                && !DrawdownNode::Account(acct("A0010000001")).holds(&acct("A0010000002"))
        );
    }

    #[test]
    fn a_symbol_without_a_close_counts_at_zero() {
        let closes = Closes::from([(SymbolKey::new(Market::CnA, "600000"), "10.5".parse().unwrap())]);
        let x = close_marks(&closes, &SymbolKey::new(Market::CnA, "600000"));
        assert_eq!((x.m, x.m_prev), ("10.5".parse().unwrap(), "10.5".parse().unwrap()));
        assert_eq!(
            close_marks(&closes, &SymbolKey::new(Market::CnA, "000001")).m,
            Price::ZERO
        );
    }
}
