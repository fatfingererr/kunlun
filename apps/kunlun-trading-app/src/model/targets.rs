//! Target fields of a symbol: target quantity, the day's signed trades, completion, gaps and the
//! marks that go with them.
//!
//! A target is a side `s` and an amount `A` for one trading day (the target day). The day's buy
//! and sell totals `bq, ba, sq, sa` come with the target from the position service ([`Legs`]); they
//! are 0 while the target day has not begun. `P` is the latest price (the server's price when
//! there is none), a lot is 100 shares, and `Wq, Wa` are the shares and amount of the working
//! orders of the target's side ([`super::working`]):
//!
//! | Field | Value |
//! |---|---|
//! | target quantity (lots) | `ceil(A ÷ (per_unit(P) × 100))`, none without a positive price |
//! | traded amount (signed) | buy target `ba − sa`, sell target `sa − ba`; fills only, no charges |
//! | traded quantity (signed shares) | buy target `bq − sq`, sell target `sq − bq` |
//! | completion (bp) | `traded ÷ A`, rounded half away from zero; may be negative or above 100% |
//! | working rate (bp) | `Wq ÷ (target lots × 100)`, rounded the same; none without a target quantity above zero |
//! | covered rate (bp) | `(traded shares + Wq) ÷ (target lots × 100)`, rounded the same; may be negative |
//! | gap (amount) | `A − traded − Wa`; may be negative |
//! | gap (shares) | `target lots × 100 − traded shares − Wq`; may be negative |
//! | completion with working orders (bp, hover only) | `(traded + Wa) ÷ A` |
//!
//! Working orders of the other side change none of these; they are only shown. The completion, the
//! working rate and the covered rate show in whole percent, the decimals cut off toward zero
//! (`45%`, `-51%`, [`rate_text`]); other percentages with two decimals (`45.42%`). The order windows mark their target's progress with a
//! `*` right after the `%` while orders of the target's side work ([`with_star`]).
//!
//! The side column carries the target day when it is not today: the next calendar day in Shanghai
//! is "tomorrow" ([`TargetMarker::Tomorrow`]), any other day shows as `(MM-DD)`
//! ([`TargetMarker::Day`]).

use chrono::{Datelike, NaiveDate};
use kunlun_client::{Amount, Ccy, Price, Side, TargetSnapshot, TargetSource};

use super::lots::{format_lots, SHARES_PER_LOT};
use super::working::Working;

/// What a cell without a value shows.
pub const NO_VALUE: &str = "—";

/// Value of one lot at `price`: `per_unit(price) × 100`.
pub fn lot_value(price: Price) -> Amount {
    Amount::per_unit(&price).saturating_mul_qty(SHARES_PER_LOT as i64)
}

/// Lots it takes to trade `amount` at `price`, rounded up; `None` without a positive price.
pub fn target_lots(amount: Amount, price: Option<Price>) -> Option<u64> {
    let v = lot_value(price.filter(Price::is_positive)?);
    if !v.is_positive() {
        return None;
    }
    if !amount.is_positive() {
        return Some(0);
    }
    let lots = amount.0.div_euclid(v.0) + i128::from(amount.0.rem_euclid(v.0) != 0);
    u64::try_from(lots).ok()
}

/// The day's buy and sell totals of a symbol, every trade class added up.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Legs {
    /// Shares bought
    pub buy_qty: i64,
    /// Notional bought, without charges
    pub buy_amt: Amount,
    /// Shares sold
    pub sell_qty: i64,
    /// Notional sold, without charges
    pub sell_amt: Amount,
}

impl Legs {
    /// The totals a targets answer row carries.
    pub fn of(t: &TargetSnapshot) -> Legs {
        Legs {
            buy_qty: t.day_buy_qty,
            buy_amt: t.day_buy_amt,
            sell_qty: t.day_sell_qty,
            sell_amt: t.day_sell_amt,
        }
    }
}

/// The day's traded amount and shares signed by the target's `side`: what moved toward the target
/// is positive.
pub fn signed_traded(side: Side, legs: &Legs) -> (Amount, i64) {
    match side {
        Side::Buy => (legs.buy_amt - legs.sell_amt, legs.buy_qty.saturating_sub(legs.sell_qty)),
        Side::Sell => (legs.sell_amt - legs.buy_amt, legs.sell_qty.saturating_sub(legs.buy_qty)),
    }
}

/// `num ÷ den` in basis points, rounded half away from zero; `None` when `den` is not positive or
/// the result does not fit.
pub fn ratio_bp(num: Amount, den: Amount) -> Option<i64> {
    bp_of(num.0, den.0)
}

/// `num ÷ den` in basis points, rounded half away from zero; `None` when `den` is not positive or
/// the result does not fit.
fn bp_of(num: i128, den: i128) -> Option<i64> {
    if den <= 0 {
        return None;
    }
    let n = num.checked_mul(10_000)?;
    let (q, r) = (n / den, n % den);
    let bp = if r.abs().checked_mul(2)? >= den {
        q + n.signum()
    } else {
        q
    };
    i64::try_from(bp).ok()
}

/// `shares ÷ (lots × 100)` in basis points ([`ratio_bp`]'s rounding); `None` without a target
/// quantity above zero.
pub fn qty_rate_bp(shares: i64, lots: Option<u64>) -> Option<i64> {
    let target = lots?.checked_mul(SHARES_PER_LOT)?;
    bp_of(i128::from(shares), i128::from(target))
}

/// Completion of a target of `amount` with `traded` (signed) in basis points: fills only.
pub fn completion_bp(traded: Amount, amount: Amount) -> Option<i64> {
    ratio_bp(traded, amount)
}

/// Completion of a target of `amount` counting the working orders of its side as filled, in basis
/// points.
pub fn incl_working_bp(traded: Amount, same: &Working, amount: Amount) -> Option<i64> {
    ratio_bp(traded + same.amount, amount)
}

/// What is left of a target of `amount`: `amount − traded − working amount`; may be negative.
pub fn gap(amount: Amount, traded: Amount, same: &Working) -> Amount {
    amount - traded - same.amount
}

/// Shares left to the target quantity: `lots × 100 − traded shares − working shares`; may be
/// negative, `None` without a target quantity.
pub fn qty_gap(lots: Option<u64>, traded_shares: i64, same: &Working) -> Option<i64> {
    let target = i64::try_from(lots?.checked_mul(SHARES_PER_LOT)?).ok()?;
    let working = i64::try_from(same.shares).ok()?;
    Some(target.saturating_sub(traded_shares).saturating_sub(working))
}

/// `45.42%`: basis points as a percentage with two decimals.
pub fn pct_text(bp: i64) -> String {
    let sign = if bp < 0 { "-" } else { "" };
    let abs = bp.unsigned_abs();
    format!("{sign}{}.{:02}%", abs / 100, abs % 100)
}

/// A rate in basis points in whole percent, the decimals cut off (`88.89%` → `88%`, `-51.30%` →
/// `-51%`), or `—` without one.
pub fn rate_text(bp: Option<i64>) -> String {
    bp.map_or_else(|| NO_VALUE.to_string(), |bp| format!("{}%", bp / 100))
}

/// `45.42%*` when `star`, else `45.42%`.
pub fn with_star(bp: i64, star: bool) -> String {
    let mut s = pct_text(bp);
    if star {
        s.push('*');
    }
    s
}

/// Signed shares in lots: `-3`, `0.01`, `1.5`.
pub fn signed_lots(shares: i64) -> String {
    let lots = format_lots(shares.unsigned_abs());
    if shares < 0 {
        format!("-{lots}")
    } else {
        lots
    }
}

/// The date of a `YYYYMMDD` day.
pub fn day_of(yyyymmdd: u32) -> Option<NaiveDate> {
    let year = i32::try_from(yyyymmdd / 10_000).ok()?;
    NaiveDate::from_ymd_opt(year, yyyymmdd / 100 % 100, yyyymmdd % 100)
}

/// How the side column names a target day that is not today.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetMarker {
    /// The next calendar day
    Tomorrow,
    /// Any other day
    Day {
        /// Month (1–12)
        month: u32,
        /// Day of the month
        day: u32,
    },
}

impl TargetMarker {
    /// `tomorrow` (the whole text the window shows for the next day, e.g. `(明日)`), or `(MM-DD)`.
    pub fn label(&self, tomorrow: &str) -> String {
        match self {
            TargetMarker::Tomorrow => tomorrow.to_string(),
            TargetMarker::Day { month, day } => format!("({month:02}-{day:02})"),
        }
    }
}

/// The mark of a target day `target_day` seen on `today` (both `YYYYMMDD`, Shanghai calendar);
/// `None` on the target day itself or for days that are not dates.
pub fn target_marker(target_day: u32, today: u32) -> Option<TargetMarker> {
    if target_day == today {
        return None;
    }
    let (target, today) = (day_of(target_day)?, day_of(today)?);
    if today.succ_opt() == Some(target) {
        Some(TargetMarker::Tomorrow)
    } else {
        Some(TargetMarker::Day {
            month: target.month(),
            day: target.day(),
        })
    }
}

/// The figures of a target of `side` and `amount` measured against the day's totals, a price and
/// the working orders of both sides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TargetFigures {
    /// Side
    pub side: Side,
    /// Amount
    pub amount: Amount,
    /// Price the target quantity is computed with
    pub price: Option<Price>,
    /// Target quantity in lots; `None` without a price
    pub lots: Option<u64>,
    /// Target quantity times the price (the estimated traded amount)
    pub estimated_amount: Option<Amount>,
    /// The day's totals
    pub legs: Legs,
    /// Traded amount signed by the side
    pub traded: Amount,
    /// Traded shares signed by the side
    pub traded_shares: i64,
    /// Completion in basis points (fills only)
    pub done_bp: Option<i64>,
    /// Working orders of the side
    pub same: Working,
    /// Working orders of the other side (shown only)
    pub opposite: Working,
    /// Completion counting the working orders of the side, in basis points
    pub incl_working_bp: Option<i64>,
    /// Working shares of the side over the target quantity, in basis points
    pub working_bp: Option<i64>,
    /// Traded and working shares of the side over the target quantity, in basis points
    pub aim_bp: Option<i64>,
    /// Amount left after fills and working orders of the side
    pub gap: Amount,
    /// Shares left after fills and working orders of the side
    pub qty_gap: Option<i64>,
}

impl TargetFigures {
    /// The figures of a target of `side` and `amount`.
    pub fn compute(
        side: Side,
        amount: Amount,
        legs: Legs,
        price: Option<Price>,
        same: Working,
        opposite: Working,
    ) -> TargetFigures {
        let lots = target_lots(amount, price);
        let (traded, traded_shares) = signed_traded(side, &legs);
        let estimated_amount = match (lots, price) {
            (Some(l), Some(p)) => i64::try_from(l).ok().map(|l| lot_value(p).saturating_mul_qty(l)),
            _ => None,
        };
        TargetFigures {
            side,
            amount,
            price,
            lots,
            estimated_amount,
            legs,
            traded,
            traded_shares,
            done_bp: completion_bp(traded, amount),
            same,
            opposite,
            incl_working_bp: incl_working_bp(traded, &same, amount),
            working_bp: qty_rate_bp(i64::try_from(same.shares).unwrap_or(i64::MAX), lots),
            aim_bp: qty_rate_bp(
                traded_shares.saturating_add(i64::try_from(same.shares).unwrap_or(i64::MAX)),
                lots,
            ),
            gap: gap(amount, traded, &same),
            qty_gap: qty_gap(lots, traded_shares, &same),
        }
    }

    /// Whether an order window marks the progress with `*`: orders of the side are working.
    pub fn star(&self) -> bool {
        self.same.any()
    }

    /// The completion cell: `45%`, or `—` without a value.
    pub fn done_text(&self) -> String {
        rate_text(self.done_bp)
    }

    /// The working rate cell: `11%`, or `—` without a target quantity.
    pub fn working_text(&self) -> String {
        rate_text(self.working_bp)
    }

    /// The covered rate cell: `55%`, or `—` without a target quantity.
    pub fn aim_text(&self) -> String {
        rate_text(self.aim_bp)
    }

    /// The base of a percentage of the gap: the gap, never below zero.
    pub fn gap_base(&self) -> Amount {
        self.gap.max(Amount::ZERO)
    }

    /// The target quantity in shares.
    pub fn target_shares(&self) -> Option<u64> {
        self.lots?.checked_mul(SHARES_PER_LOT)
    }
}

/// Everything the target columns of a row show and their hovers tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetView {
    /// Figures of the target
    pub figures: TargetFigures,
    /// Currency of the amounts
    pub ccy: Ccy,
    /// Target day (`YYYYMMDD`)
    pub target_day: u32,
    /// Mark of the target day when it is not today
    pub marker: Option<TargetMarker>,
    /// Version of the symbol's target
    pub rev: u32,
    /// When the target was set (unix microseconds)
    pub set_us: i64,
    /// Who set it
    pub source: TargetSource,
    /// Side before the last change
    pub prev_side: Option<Side>,
    /// Amount before the last change
    pub prev_amount: Amount,
    /// Note
    pub note: String,
}

impl TargetView {
    /// The view of the targets answer row `t` with `price` and the working orders of the target's
    /// side (`same`) and of the other side, on Shanghai day `today` (`YYYYMMDD`); `None` when the row
    /// has no active target.
    pub fn of(
        t: &TargetSnapshot,
        price: Option<Price>,
        same: Working,
        opposite: Working,
        today: u32,
    ) -> Option<TargetView> {
        let side = t.side?;
        Some(TargetView {
            figures: TargetFigures::compute(side, t.amount, Legs::of(t), price, same, opposite),
            ccy: t.ccy,
            target_day: t.trading_day,
            marker: target_marker(t.trading_day, today),
            rev: t.rev,
            set_us: t.set_us,
            source: t.source,
            prev_side: t.prev_side,
            prev_amount: t.prev_amount,
            note: t.note.clone(),
        })
    }
}

/// The completion cell of a row: its view's, or `—` without a target.
#[cfg(test)]
pub fn done_cell(view: Option<&TargetView>) -> String {
    view.map_or_else(|| NO_VALUE.to_string(), |v| v.figures.done_text())
}

#[cfg(test)]
mod tests {
    use kunlun_client::Market;

    use super::*;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    fn legs(bq: i64, ba: &str, sq: i64, sa: &str) -> Legs {
        Legs {
            buy_qty: bq,
            buy_amt: amt(ba),
            sell_qty: sq,
            sell_amt: amt(sa),
        }
    }

    fn working(shares: u64, amount: &str) -> Working {
        Working {
            shares,
            amount: amt(amount),
            estimated: false,
        }
    }

    fn target(side: Option<Side>, amount: &str, l: Legs, day: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: day,
            side,
            amount: amt(amount),
            rev: 3,
            set_us: 1_794_200_000_000_000,
            set_session_id: 7,
            source: TargetSource::Client,
            prev_side: Some(Side::Sell),
            prev_amount: amt("500000"),
            legs_day: day,
            day_buy_qty: l.buy_qty,
            day_buy_amt: l.buy_amt,
            day_sell_qty: l.sell_qty,
            day_sell_amt: l.sell_amt,
            note: "分三天建仓".into(),
        }
    }

    #[test]
    fn target_quantities_round_up_to_whole_lots() {
        let table = [
            ("3000000", Some("1710.00"), Some(18)),
            ("171000", Some("1710.00"), Some(1)),
            ("171000.01", Some("1710.00"), Some(2)),
            ("100000", Some("3.912"), Some(256)),
            ("0.01", Some("1710.00"), Some(1)),
            ("3000000", Some("0"), None),
            ("3000000", Some("0.00"), None),
            ("3000000", None, None),
        ];
        for (a, p, lots) in table {
            assert_eq!(target_lots(amt(a), p.map(px)), lots, "{a} at {p:?}");
        }
        assert_eq!(lot_value(px("3.912")), amt("391.2"));
        assert_eq!(target_lots(Amount::ZERO, Some(px("1710"))), Some(0));
    }

    #[test]
    fn the_days_trades_and_completion_follow_the_side() {
        // (side, A, buys, sells, traded, lots, completion)
        let table = [
            (
                Side::Buy,
                "3000000",
                (1_000, "1705000"),
                (200, "342400"),
                "1362600",
                "8",
                "45.42%",
            ),
            (
                Side::Buy,
                "1000000",
                (0, "0"),
                (300, "513000"),
                "-513000",
                "-3",
                "-51.30%",
            ),
            (
                Side::Sell,
                "500000",
                (0, "0"),
                (300, "513600"),
                "513600",
                "3",
                "102.72%",
            ),
            (
                Side::Sell,
                "500000",
                (100, "171000"),
                (0, "0"),
                "-171000",
                "-1",
                "-34.20%",
            ),
            (Side::Buy, "1000000", (0, "0"), (0, "0"), "0", "0", "0.00%"),
            (Side::Buy, "3000000", (1, "1705"), (0, "0"), "1705", "0.01", "0.06%"),
        ];
        for (side, a, (bq, ba), (sq, sa), traded, lots, done) in table {
            let l = legs(bq, ba, sq, sa);
            let (t, shares) = signed_traded(side, &l);
            assert_eq!(t, amt(traded), "{side:?} {a}");
            assert_eq!(signed_lots(shares), lots, "{side:?} {a}");
            assert_eq!(pct_text(completion_bp(t, amt(a)).unwrap()), done, "{side:?} {a}");
        }
        // Without a target there is nothing to show.
        let none = target(None, "0", legs(1_000, "1705000", 0, "0"), 20_261_109);
        assert_eq!(
            TargetView::of(
                &none,
                Some(px("1710")),
                Working::default(),
                Working::default(),
                20_261_109
            ),
            None
        );
        assert_eq!(done_cell(None), "—");
        assert_eq!(completion_bp(amt("1"), Amount::ZERO), None);
    }

    #[test]
    fn a_buy_target_without_working_orders() {
        // Buy 3,000,000.00 at 1,710.00 after buying 1,000 and selling 200 today.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("3000000"),
            legs(1_000, "1705000", 200, "342400"),
            Some(px("1710.00")),
            Working::default(),
            Working::default(),
        );
        assert_eq!(
            (f.lots, f.target_shares(), f.estimated_amount),
            (Some(18), Some(1_800), Some(amt("3078000")))
        );
        assert_eq!((f.traded, f.traded_shares), (amt("1362600"), 800));
        assert_eq!((f.done_bp, f.done_text()), (Some(4_542), "45%".to_string()));
        assert_eq!(
            (f.gap, f.qty_gap, f.gap_base()),
            (amt("1637400"), Some(1_000), amt("1637400"))
        );
        assert_eq!(f.incl_working_bp, Some(4_542));
        // 800 of 1,800 shares traded, none working.
        assert_eq!((f.working_text(), f.aim_text()), ("0%".to_string(), "44%".to_string()));
        assert!(!f.star());
    }

    #[test]
    fn working_orders_of_the_side_shrink_the_gap_and_raise_the_rates() {
        // The same with 2 lots at 1,710.00 working on the buy side: 200 and 1,000 of 1,800 shares.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("3000000"),
            legs(1_000, "1705000", 200, "342400"),
            Some(px("1710.00")),
            working(200, "342000"),
            Working::default(),
        );
        assert_eq!((f.done_text(), f.star()), ("45%".to_string(), true));
        assert_eq!(
            (f.working_bp, f.working_text(), f.aim_bp, f.aim_text()),
            (Some(1_111), "11%".to_string(), Some(5_556), "55%".to_string())
        );
        assert_eq!(f.incl_working_bp.map(pct_text).as_deref(), Some("56.82%"));
        assert_eq!((f.gap, f.qty_gap), (amt("1295400"), Some(800)));
        // A working sell order changes nothing of a buy target.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("3000000"),
            legs(1_000, "1705000", 200, "342400"),
            Some(px("1710.00")),
            Working::default(),
            working(300, "513600"),
        );
        assert_eq!(
            (f.done_text(), f.gap, f.working_text(), f.aim_text()),
            ("45%".to_string(), amt("1637400"), "0%".to_string(), "44%".to_string())
        );
        assert_eq!(f.opposite.shares, 300);
    }

    #[test]
    fn trades_against_the_target_and_beyond_it() {
        // A buy target with only sells today.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("1000000"),
            legs(0, "0", 300, "513000"),
            Some(px("1710.00")),
            Working::default(),
            Working::default(),
        );
        assert_eq!(
            (f.traded, signed_lots(f.traded_shares), f.done_text(), f.gap),
            (amt("-513000"), "-3".to_string(), "-51%".to_string(), amt("1513000"))
        );
        assert_eq!(
            (f.lots, f.aim_text()),
            (Some(6), "-50%".to_string()),
            "-300 of 600 shares"
        );
        // A sell target overshot.
        let f = TargetFigures::compute(
            Side::Sell,
            amt("500000"),
            legs(0, "0", 300, "513600"),
            Some(px("1712.00")),
            Working::default(),
            Working::default(),
        );
        assert_eq!(
            (f.traded, f.done_text(), f.gap, f.gap_base()),
            (amt("513600"), "102%".to_string(), amt("-13600"), Amount::ZERO)
        );
        // A sell target at 34.24% with 300 shares at 1,712.00 working.
        let f = TargetFigures::compute(
            Side::Sell,
            amt("1000000"),
            legs(0, "0", 200, "342400"),
            Some(px("1710.00")),
            working(300, "513600"),
            Working::default(),
        );
        assert_eq!(
            (f.done_text(), f.gap, f.lots, f.qty_gap),
            ("34%".to_string(), amt("144000"), Some(6), Some(100))
        );
        assert_eq!(
            (f.working_text(), f.aim_text()),
            ("50%".to_string(), "83%".to_string()),
            "300 and 500 of 600 shares"
        );
        // A three-decimal price.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("100000"),
            Legs::default(),
            Some(px("3.912")),
            Working::default(),
            Working::default(),
        );
        assert_eq!((f.lots, f.estimated_amount), (Some(256), Some(amt("100147.2"))));
        // No price yet: no quantity, the rest still holds.
        let f = TargetFigures::compute(
            Side::Buy,
            amt("100000"),
            Legs::default(),
            None,
            Working::default(),
            Working::default(),
        );
        assert_eq!(
            (f.lots, f.estimated_amount, f.qty_gap, f.done_text()),
            (None, None, None, "0%".to_string())
        );
        assert_eq!((f.working_text(), f.aim_text()), ("—".to_string(), "—".to_string()));
        assert_eq!(
            (
                qty_rate_bp(100, Some(0)),
                qty_rate_bp(1, Some(3)),
                qty_rate_bp(2, Some(3))
            ),
            (None, Some(33), Some(67))
        );
    }

    #[test]
    fn the_star_follows_the_working_orders_of_the_side_and_the_completion_has_none() {
        let cases = [
            (4_542, working(200, "342000"), Working::default(), "45%", true),
            (4_542, Working::default(), Working::default(), "45%", false),
            (4_542, Working::default(), working(300, "513600"), "45%", false),
            (-5_130, working(100, "171000"), Working::default(), "-51%", true),
        ];
        for (bp, same, opposite, text, star) in cases {
            let f = TargetFigures {
                done_bp: Some(bp),
                same,
                opposite,
                ..TargetFigures::compute(Side::Buy, amt("1"), Legs::default(), None, same, opposite)
            };
            assert_eq!((f.done_text(), f.star()), (text.to_string(), star));
        }
        assert_eq!(with_star(0, true), "0.00%*");
        assert_eq!(with_star(-5, false), "-0.05%");
        assert_eq!(pct_text(10_272), "102.72%");
        assert_eq!(pct_text(0), "0.00%");
    }

    #[test]
    fn percentages_round_half_away_from_zero() {
        assert_eq!(ratio_bp(amt("1"), amt("3")), Some(3_333));
        assert_eq!(ratio_bp(amt("2"), amt("3")), Some(6_667));
        assert_eq!(ratio_bp(amt("-2"), amt("3")), Some(-6_667));
        assert_eq!(
            ratio_bp(amt("0.00005"), amt("1")),
            Some(1),
            "half a basis point rounds up"
        );
        assert_eq!(ratio_bp(amt("-0.00005"), amt("1")), Some(-1), "and down below zero");
        assert_eq!(ratio_bp(amt("0.000049"), amt("1")), Some(0));
        assert_eq!(ratio_bp(amt("1"), amt("-1")), None);
        assert_eq!(ratio_bp(Amount::MAX, amt("1")), None, "does not fit");
    }

    #[test]
    fn target_days_other_than_today_are_marked() {
        // Friday 2026-11-06.
        assert_eq!(target_marker(20_261_106, 20_261_106), None);
        assert_eq!(target_marker(20_261_107, 20_261_106), Some(TargetMarker::Tomorrow));
        let monday = target_marker(20_261_109, 20_261_106).unwrap();
        assert_eq!(monday, TargetMarker::Day { month: 11, day: 9 });
        assert_eq!(monday.label("(明日)"), "(11-09)");
        assert_eq!(TargetMarker::Tomorrow.label("(明日)"), "(明日)");
        // Across a month and a year.
        assert_eq!(target_marker(20_261_201, 20_261_130), Some(TargetMarker::Tomorrow));
        assert_eq!(target_marker(20_270_101, 20_261_231), Some(TargetMarker::Tomorrow));
        assert_eq!(
            target_marker(20_270_104, 20_261_231).map(|m| m.label("")).as_deref(),
            Some("(01-04)")
        );
        // A day already past (before the server rolls the day after midnight) shows its date.
        assert_eq!(
            target_marker(20_261_106, 20_261_107).map(|m| m.label("")).as_deref(),
            Some("(11-06)")
        );
        assert_eq!(target_marker(0, 20_261_106), None);
        assert_eq!(target_marker(20_261_106, 0), None);
    }

    #[test]
    fn the_view_of_a_targets_row() {
        let t = target(
            Some(Side::Buy),
            "3000000",
            legs(1_000, "1705000", 200, "342400"),
            20_261_109,
        );
        let v = TargetView::of(
            &t,
            Some(px("1710.00")),
            working(200, "342000"),
            working(300, "513600"),
            20_261_109,
        )
        .unwrap();
        assert_eq!(
            (v.figures.done_text(), v.figures.gap, v.marker),
            ("45%".to_string(), amt("1295400"), None)
        );
        assert_eq!(done_cell(Some(&v)), "45%");
        assert_eq!(
            (v.ccy, v.target_day, v.rev, v.source, v.prev_side, v.prev_amount),
            (
                Ccy::CNY,
                20_261_109,
                3,
                TargetSource::Client,
                Some(Side::Sell),
                amt("500000")
            )
        );
        assert_eq!(v.note, "分三天建仓");
        // Set in the evening for the next day: nothing traded yet, working orders queued for it.
        let t = target(Some(Side::Buy), "3000000", Legs::default(), 20_261_110);
        let v = TargetView::of(
            &t,
            Some(px("1710.00")),
            working(200, "342000"),
            Working::default(),
            20_261_109,
        )
        .unwrap();
        assert_eq!(
            (v.figures.done_text(), v.figures.working_text(), v.marker),
            ("0%".to_string(), "11%".to_string(), Some(TargetMarker::Tomorrow))
        );
    }
}
