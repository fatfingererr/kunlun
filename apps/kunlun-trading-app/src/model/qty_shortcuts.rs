//! The quantity shortcuts of the new order form: `100%`, `50%`, `30%`, `25%`, `20%` and `10%` of
//! the target quantity of the symbol's plan for today, in lots.
//!
//! The base is the plan tab's `目标数量` ([`super::targets::target_lots`]): the target amount over
//! the value of a lot at the plan's previous close ([`super::plan_price`]), rounded up. Only an
//! active target whose target day is today counts ([`plan_lots`]); without one, or without any
//! price, the shortcuts are off and say why
//! ([`BaseOff`]). A shortcut puts `⌊base × percent ÷ 100⌋` lots into the quantity field
//! ([`lots_at`]): the fraction is cut off, never rounded up.

use kunlun_client::{Price, TargetSnapshot};

use super::targets::target_lots;

/// The shortcuts, in percent of the base, in the order the form shows them.
pub const QTY_SHORTCUTS: [u32; 6] = [100, 50, 30, 25, 20, 10];

/// Why the shortcuts have no base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseOff {
    /// The symbol has no active target for today
    NoPlan,
    /// There is no price to turn the target amount into lots
    NoPrice,
}

/// The base of the shortcuts: the target quantity in lots of `target` (the symbol's row of the
/// targets answer) at the plan's previous close `price`, when it is an active target for `today`
/// (`YYYYMMDD`).
pub fn plan_lots(target: Option<&TargetSnapshot>, price: Option<Price>, today: u32) -> Result<u64, BaseOff> {
    let t = target
        .filter(|t| t.has_target() && t.trading_day == today)
        .ok_or(BaseOff::NoPlan)?;
    target_lots(t.amount, price).ok_or(BaseOff::NoPrice)
}

/// `pct` percent of `base` lots, the fraction cut off.
pub fn lots_at(base: u64, pct: u32) -> u64 {
    u64::try_from((u128::from(base) * u128::from(pct)) / 100).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use kunlun_client::{Amount, Ccy, Market, Side, TargetSource};

    use super::*;

    const DAY: u32 = 20_261_113;

    fn target(side: Option<Side>, amount: &str, day: u32) -> TargetSnapshot {
        TargetSnapshot {
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            trading_day: day,
            side,
            amount: amount.parse().unwrap(),
            rev: 1,
            set_us: 0,
            set_session_id: 0,
            source: TargetSource::Client,
            prev_side: None,
            prev_amount: Amount::ZERO,
            legs_day: day,
            day_buy_qty: 0,
            day_buy_amt: Amount::ZERO,
            day_sell_qty: 0,
            day_sell_amt: Amount::ZERO,
            note: String::new(),
        }
    }

    fn px(s: &str) -> Price {
        s.parse().unwrap()
    }

    #[test]
    fn the_base_is_todays_target_quantity_at_the_mark() {
        // 3,000,000.00 at 1,710.00: 17.54 lots, 18 as the plan tab shows them.
        let buy = target(Some(Side::Buy), "3000000", DAY);
        assert_eq!(plan_lots(Some(&buy), Some(px("1710.00")), DAY), Ok(18));
        let sell = target(Some(Side::Sell), "500000", DAY);
        assert_eq!(plan_lots(Some(&sell), Some(px("10.00")), DAY), Ok(500));
        assert_eq!(plan_lots(Some(&buy), None, DAY), Err(BaseOff::NoPrice));
        // Tomorrow's target, a cleared one, none at all: no plan for today.
        assert_eq!(
            plan_lots(
                Some(&target(Some(Side::Buy), "3000000", DAY + 1)),
                Some(px("1710.00")),
                DAY
            ),
            Err(BaseOff::NoPlan)
        );
        assert_eq!(
            plan_lots(Some(&target(None, "0", DAY)), Some(px("1710.00")), DAY),
            Err(BaseOff::NoPlan)
        );
        assert_eq!(plan_lots(None, Some(px("1710.00")), DAY), Err(BaseOff::NoPlan));
    }

    #[test]
    fn a_shortcut_cuts_the_fraction_off() {
        assert_eq!(QTY_SHORTCUTS.map(|p| lots_at(18, p)), [18, 9, 5, 4, 3, 1]);
        assert_eq!(QTY_SHORTCUTS.map(|p| lots_at(7, p)), [7, 3, 2, 1, 1, 0]);
        assert_eq!(lots_at(0, 100), 0);
        assert_eq!(lots_at(u64::MAX, 100), u64::MAX);
    }
}
