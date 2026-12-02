//! From settings as given to the numbers the checks use: limits as amounts and inventory levels as
//! quantities.
//!
//! - Effective baseline cash: `max(0, base_cash − adj_margin + adj_funding)`.
//! - Limit: a percentage gives `floor_minor(effective × bp / 10000)`; an amount gives
//!   `min(amount, effective)`, marked `clamped` when it was cut.
//! - Inventory level: a percentage gives `base + ceil(|base| × bp / 10000)` for the lower level and
//!   `base + floor(|base| × bp / 10000)` for the upper one (the narrower interval); a quantity is
//!   the level itself. A level given as 0 sets none: the lower level is `i64::MIN` and the upper
//!   one `i64::MAX`, so no order is ever refused on that side. A market without short positions
//!   keeps the lower level at zero or above. A symbol without a setting has −50 % / +50 %, which
//!   is `[0, 0]` when it is not held.

use kunlun_common::position::{ccy_minor_dp, Amount, Ccy};
use kunlun_common::risk::{LevelBound, LevelSetting, LimitInput, RiskSettings, SettingSource, BP_WHOLE};

/// `max(0, base_cash − adj_margin + adj_funding)`.
pub fn effective_base(base_cash: Amount, adj_margin: Amount, adj_funding: Amount) -> Amount {
    let v = base_cash - adj_margin + adj_funding;
    if v.is_negative() {
        Amount::ZERO
    } else {
        v
    }
}

/// The limit of `input` over an effective baseline, rounded down to the minor unit of `ccy`, and
/// whether an amount was cut to the baseline.
pub fn limit_of(input: LimitInput, effective: Amount, ccy: Ccy) -> (Amount, bool) {
    match input {
        LimitInput::Pct { bp } => {
            let bp = i64::from(bp.min(BP_WHOLE));
            let raw = effective.mul_div_floor(bp, i64::from(BP_WHOLE)).unwrap_or(Amount::ZERO);
            (raw.floor_to(ccy_minor_dp(ccy)), false)
        }
        LimitInput::Amount { amount } => {
            let amount = if amount.is_negative() { Amount::ZERO } else { amount };
            if amount > effective {
                (effective, true)
            } else {
                (amount, false)
            }
        }
    }
}

/// `floor(a × b / d)` and `ceil(a × b / d)` on `i128` for `d > 0`.
fn div_floor(n: i128, d: i128) -> i128 {
    n.div_euclid(d)
}

fn div_ceil(n: i128, d: i128) -> i128 {
    let q = n.div_euclid(d);
    if n.rem_euclid(d) == 0 {
        q
    } else {
        q + 1
    }
}

fn clamp_i64(v: i128) -> i64 {
    i64::try_from(v).unwrap_or(if v < 0 { i64::MIN } else { i64::MAX })
}

/// The lower level of `bound` over the baseline position `base`; `i64::MIN` for one given as 0
/// (no lower level).
pub fn lower_of(bound: LevelBound, base: i64) -> i64 {
    if bound.is_unbounded() {
        return i64::MIN;
    }
    match bound {
        LevelBound::Pct { bp } => {
            let delta = div_ceil(i128::from(base).abs() * i128::from(bp), i128::from(BP_WHOLE));
            clamp_i64(i128::from(base) + delta)
        }
        LevelBound::Qty { qty } => qty,
    }
}

/// The upper level of `bound` over the baseline position `base`; `i64::MAX` for one given as 0
/// (no upper level).
pub fn upper_of(bound: LevelBound, base: i64) -> i64 {
    if bound.is_unbounded() {
        return i64::MAX;
    }
    match bound {
        LevelBound::Pct { bp } => {
            let delta = div_floor(i128::from(base).abs() * i128::from(bp), i128::from(BP_WHOLE));
            clamp_i64(i128::from(base) + delta)
        }
        LevelBound::Qty { qty } => qty,
    }
}

/// Inventory levels of one symbol as numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levels {
    /// Lower level.
    pub lower: i64,
    /// Upper level.
    pub upper: i64,
    /// Lower level as given.
    pub lower_input: LevelBound,
    /// Upper level as given.
    pub upper_input: LevelBound,
    /// Where they come from.
    pub source: SettingSource,
    /// When the manager set them (0 for the default).
    pub set_us: i64,
}

/// The levels of a symbol with baseline `base` and an optional setting; `allows_short = false`
/// keeps the lower level at zero or above.
pub fn levels_of(setting: Option<&LevelSetting>, base: i64, allows_short: bool) -> Levels {
    let (lower_input, upper_input) = match setting {
        Some(s) => (s.lower_or_default(), s.upper_or_default()),
        None => (LevelBound::DEFAULT_LOWER, LevelBound::DEFAULT_UPPER),
    };
    let mut lower = lower_of(lower_input, base);
    if !allows_short {
        lower = lower.max(0);
    }
    Levels {
        lower,
        upper: upper_of(upper_input, base),
        lower_input,
        upper_input,
        source: if setting.is_some() {
            SettingSource::Manager
        } else {
            SettingSource::Default
        },
        set_us: setting.and_then(|s| s.set_us).unwrap_or(0),
    }
}

/// Parameters of one limit pool derived from the settings and the baseline.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolParams {
    /// Net transfers since the baseline.
    pub adj_funding: Amount,
    /// The limit as given.
    pub input: LimitInput,
    /// Where it comes from.
    pub source: SettingSource,
    /// When the manager set it (0 for the default).
    pub set_us: i64,
    /// The limit as an amount.
    pub limit: Amount,
    /// The amount was cut to the effective baseline.
    pub clamped: bool,
}

/// The parameters of the pool of `ccy` with baseline cash `base_cash` and deduction `adj_margin`,
/// under `settings` (the settings of the day, or `None` for the defaults).
pub fn pool_params(ccy: Ccy, base_cash: Amount, adj_margin: Amount, settings: Option<&RiskSettings>) -> PoolParams {
    let adj_funding = settings.map_or(Amount::ZERO, |s| s.funding_adj(ccy));
    let setting = settings.and_then(|s| s.limit(ccy));
    let input = setting.map_or(LimitInput::DEFAULT, |l| l.input);
    let (limit, clamped) = limit_of(input, effective_base(base_cash, adj_margin, adj_funding), ccy);
    PoolParams {
        adj_funding,
        input,
        source: if setting.is_some() {
            SettingSource::Manager
        } else {
            SettingSource::Default
        },
        set_us: setting.and_then(|l| l.set_us).unwrap_or(0),
        limit,
        clamped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn amt(s: &str) -> Amount {
        s.parse().unwrap()
    }

    #[test]
    fn effective_base_never_below_zero() {
        assert_eq!(effective_base(amt("100000"), amt("5000"), Amount::ZERO), amt("95000"));
        assert_eq!(effective_base(amt("100"), amt("50"), amt("-200")), Amount::ZERO);
        assert_eq!(effective_base(amt("-10"), Amount::ZERO, Amount::ZERO), Amount::ZERO);
        assert_eq!(effective_base(amt("100"), Amount::ZERO, amt("25.5")), amt("125.5"));
    }

    #[test]
    fn limits_round_down_and_clamp() {
        let base = amt("1200000.00");
        assert_eq!(
            limit_of(LimitInput::Pct { bp: 5000 }, base, Ccy::CNY),
            (amt("600000"), false)
        );
        assert_eq!(
            limit_of(LimitInput::Pct { bp: 4000 }, base, Ccy::CNY),
            (amt("480000"), false)
        );
        assert_eq!(
            limit_of(LimitInput::Pct { bp: 3333 }, amt("100.00"), Ccy::CNY),
            (amt("33.33"), false)
        );
        assert_eq!(
            limit_of(LimitInput::Pct { bp: 3333 }, amt("101"), Ccy::JPY),
            (amt("33"), false)
        );
        assert_eq!(
            limit_of(LimitInput::Pct { bp: 10000 }, Amount::ZERO, Ccy::USD),
            (Amount::ZERO, false)
        );
        assert_eq!(
            limit_of(LimitInput::Amount { amount: amt("50000") }, base, Ccy::CNY),
            (amt("50000"), false)
        );
        assert_eq!(
            limit_of(LimitInput::Amount { amount: amt("2000000") }, base, Ccy::CNY),
            (base, true)
        );
        assert_eq!(
            limit_of(LimitInput::Amount { amount: amt("1200000") }, base, Ccy::CNY),
            (base, false)
        );
    }

    #[test]
    fn levels_take_the_narrow_interval() {
        assert_eq!(lower_of(LevelBound::DEFAULT_LOWER, 2000), 1000);
        assert_eq!(upper_of(LevelBound::DEFAULT_UPPER, 2000), 3000);
        // 2001 × 50 % = 1000.5: the lower level rounds up, the upper level down.
        assert_eq!(lower_of(LevelBound::DEFAULT_LOWER, 2001), 1001);
        assert_eq!(upper_of(LevelBound::DEFAULT_UPPER, 2001), 3001);
        // A short position: −100,000 gives [−150,000, −50,000].
        assert_eq!(lower_of(LevelBound::DEFAULT_LOWER, -100_000), -150_000);
        assert_eq!(upper_of(LevelBound::DEFAULT_UPPER, -100_000), -50_000);
        assert_eq!(lower_of(LevelBound::Pct { bp: -3333 }, -1001), -1001 - 333);
        assert_eq!(upper_of(LevelBound::Pct { bp: 3333 }, -1001), -1001 + 333);
        assert_eq!(lower_of(LevelBound::Qty { qty: -7 }, 100), -7);
        assert_eq!(upper_of(LevelBound::DEFAULT_UPPER, 0), 0);
        assert_eq!(upper_of(LevelBound::Pct { bp: i32::MAX }, i64::MAX), i64::MAX);
    }

    #[test]
    fn levels_of_settings_and_defaults() {
        let unset = levels_of(None, 0, false);
        assert_eq!((unset.lower, unset.upper, unset.source), (0, 0, SettingSource::Default));
        let set = LevelSetting {
            symbol: "000002".into(),
            lower: None,
            upper: Some(LevelBound::Qty { qty: 5000 }),
            set_us: Some(7),
        };
        let l = levels_of(Some(&set), 0, false);
        assert_eq!(
            (l.lower, l.upper, l.source, l.set_us),
            (0, 5000, SettingSource::Manager, 7)
        );
        let neg = LevelSetting {
            symbol: "600519".into(),
            lower: Some(LevelBound::Qty { qty: -10 }),
            upper: None,
            set_us: None,
        };
        assert_eq!(levels_of(Some(&neg), 100, false).lower, 0);
        assert_eq!(levels_of(Some(&neg), 100, true).lower, -10);
    }

    #[test]
    fn a_level_given_as_zero_sets_none() {
        for none in [LevelBound::NONE, LevelBound::Pct { bp: 0 }] {
            assert_eq!((lower_of(none, 2000), upper_of(none, 2000)), (i64::MIN, i64::MAX));
            assert_eq!((lower_of(none, -5000), upper_of(none, 0)), (i64::MIN, i64::MAX));
        }
        // Where short positions are not allowed, no lower level is zero.
        let open = LevelSetting {
            symbol: "600519".into(),
            lower: Some(LevelBound::NONE),
            upper: Some(LevelBound::NONE),
            set_us: Some(3),
        };
        let l = levels_of(Some(&open), 2000, false);
        assert_eq!(
            (l.lower, l.upper, l.lower_input, l.source),
            (0, i64::MAX, LevelBound::NONE, SettingSource::Manager)
        );
        assert_eq!(levels_of(Some(&open), 2000, true).lower, i64::MIN);
        // One side open, the other as before.
        let upper_only = LevelSetting {
            symbol: "EURUSD".into(),
            lower: Some(LevelBound::NONE),
            upper: Some(LevelBound::Qty { qty: 300_000 }),
            set_us: None,
        };
        let l = levels_of(Some(&upper_only), 200_000, true);
        assert_eq!((l.lower, l.upper), (i64::MIN, 300_000));
    }

    #[test]
    fn pool_params_follow_the_settings() {
        let mut s = RiskSettings::new(3, "2026-11-10".parse().unwrap());
        s.limits.push(kunlun_common::risk::LimitSetting {
            ccy: Ccy::CNY,
            input: LimitInput::Pct { bp: 5000 },
            set_us: Some(9),
        });
        s.funding_adj.push(kunlun_common::risk::FundingAdj {
            ccy: Ccy::CNY,
            amount: amt("-200000"),
            generation: 4,
        });
        let p = pool_params(Ccy::CNY, amt("1200000"), Amount::ZERO, Some(&s));
        assert_eq!(p.limit, amt("500000"));
        assert_eq!(p.adj_funding, amt("-200000"));
        assert_eq!((p.source, p.set_us), (SettingSource::Manager, 9));
        let d = pool_params(Ccy::USD, amt("100000"), amt("5000"), Some(&s));
        assert_eq!(
            (d.limit, d.source, d.input),
            (amt("95000"), SettingSource::Default, LimitInput::DEFAULT)
        );
    }
}
