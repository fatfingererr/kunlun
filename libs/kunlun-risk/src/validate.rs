//! Settings validation shared by kunlun-system (before it writes a setting) and the engine, and
//! the estimate of a pool's use kunlun-system shows the manager-app (`used_est`).
//!
//! | Error | Manager code | When |
//! |---|---|---|
//! | [`ValidateError::Field`] | E4005 `invalid_field` | the shape: percentages out of range, a negative amount, a symbol not of the market's shape, repeated symbols, a row without a side |
//! | [`ValidateError::InvalidLevel`] | E4105 `risk_invalid_level` | a market the account cannot trade, lower above upper (both set), a lower level below zero where short positions are not allowed, a percentage other than 0 on a symbol whose baseline position is zero |
//!
//! A level given as 0 sets none on its side ([`LevelBound::is_unbounded`]) and passes every rule:
//! no lower level is zero where short positions are not allowed.
//! | [`ValidateError::LimitAboveCash`] | E5103 `risk_limit_above_cash` | an amount above the effective baseline cash (only once the day's baseline is known; a pending one accepts it and the engine cuts it when the baseline arrives) |
//!
//! The effective baseline cash and the baseline positions come from the day's `risk_baseline` row
//! of the account, read by the same market rules as the engine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use kunlun_common::manager::{ManagerError, ManagerErrorCode};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{BaselineAccount, FundingAdj, LevelBound, LevelRow, LimitInput, RiskSettings};

use crate::config::RiskConfig;
use crate::convert::{effective_base, limit_of, lower_of, upper_of};
use crate::rules::{OrderInput, Rulebook, SymbolView};

/// Why a setting is refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ValidateError {
    /// The shape of a field (E4005).
    #[error("{0}")]
    Field(String),
    /// A market rule of an inventory level (E4105).
    #[error("{0}")]
    InvalidLevel(String),
    /// A limit amount above the effective baseline cash (E5103).
    #[error("limit {amount} {ccy} is above the effective baseline cash {effective}")]
    LimitAboveCash {
        /// Currency.
        ccy: Ccy,
        /// The amount given.
        amount: Amount,
        /// The effective baseline cash.
        effective: Amount,
    },
}

impl ValidateError {
    /// The manager error code: 4005, 4105 or 5103.
    pub fn code(&self) -> u32 {
        match self {
            ValidateError::Field(_) => 4005,
            ValidateError::InvalidLevel(_) => ManagerErrorCode::RiskInvalidLevel.code(),
            ValidateError::LimitAboveCash { .. } => ManagerErrorCode::RiskLimitAboveCash.code(),
        }
    }

    /// The manager error to answer with.
    pub fn to_manager_error(&self) -> ManagerError {
        ManagerError::from_code(self.code(), self.to_string())
    }
}

/// What kunlun-system knows about an account when it validates or estimates.
#[derive(Debug, Clone, Copy)]
pub struct AccountBasis<'a> {
    /// Markets the account may trade (`TradingEntry.markets`).
    pub markets: &'a [Market],
    /// The account's baseline row of the current risk day; `None` while it is pending.
    pub baseline: Option<&'a BaselineAccount>,
    /// Markets whose positions the baseline holds (`RiskBaseline.markets`).
    pub baseline_markets: &'a [Market],
    /// Net transfers since the baseline, per currency.
    pub funding_adj: &'a [FundingAdj],
}

/// One fill or working order for [`Validator::estimate_used`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstimateItem {
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Side.
    pub side: Side,
    /// Fill price, or the limit price of a working order.
    pub price: Price,
    /// Fill quantity, or the working quantity.
    pub qty: u64,
}

/// Validation and estimates with the market rules of a configuration.
#[derive(Debug)]
pub struct Validator {
    rules: Rulebook,
}

impl Validator {
    /// With the market parameters of `config` (kunlun-system passes its own copy, for example
    /// the FX margin rate of its estimates).
    pub fn new(config: &RiskConfig) -> Self {
        Self {
            rules: Rulebook::new(config),
        }
    }

    /// With the default market parameters.
    pub fn standard() -> Self {
        Self {
            rules: Rulebook::standard(),
        }
    }

    /// The market rules.
    pub fn rules(&self) -> &Rulebook {
        &self.rules
    }

    /// The effective baseline cash of `ccy`: cash minus what the account's markets deduct, plus
    /// the transfers since; `None` while the baseline is pending.
    pub fn effective_cash(&self, basis: &AccountBasis<'_>, ccy: Ccy) -> Option<Amount> {
        let row = basis.baseline?;
        let funding = basis
            .funding_adj
            .iter()
            .find(|f| f.ccy == ccy)
            .map_or(Amount::ZERO, |f| f.amount);
        let Some(cash) = row.cash_of(ccy) else {
            return Some(effective_base(Amount::ZERO, Amount::ZERO, funding));
        };
        let margin = basis
            .markets
            .iter()
            .filter_map(|m| self.rules.get(*m))
            .map(|r| r.margin_deduction(cash))
            .max()
            .unwrap_or(Amount::ZERO);
        Some(effective_base(cash.cash, margin, funding))
    }

    /// The baseline position of `symbol` as the market reads it; `None` while the baseline (or
    /// the market's positions in it) is pending.
    pub fn base_qty(&self, basis: &AccountBasis<'_>, market: Market, symbol: &str) -> Option<i64> {
        let row = basis.baseline?;
        if !basis.baseline_markets.contains(&market) {
            return None;
        }
        let rules = self.rules.get(market)?;
        Some(
            row.position(market, symbol)
                .map_or(0, |p| rules.baseline_position(p).base_qty),
        )
    }

    /// The limit of `input` as an amount and whether it was cut; `None` while the baseline is
    /// pending.
    pub fn limit_as_amount(&self, basis: &AccountBasis<'_>, ccy: Ccy, input: LimitInput) -> Option<(Amount, bool)> {
        self.effective_cash(basis, ccy).map(|eff| limit_of(input, eff, ccy))
    }

    /// The levels of `row` as quantities; `None` for a side without a level (given as 0) and for
    /// one that needs a pending baseline.
    pub fn levels_as_numbers(
        &self,
        basis: &AccountBasis<'_>,
        market: Market,
        row: &LevelRow,
    ) -> (Option<i64>, Option<i64>) {
        let (lower, upper) = self.level_numbers(basis, market, row);
        let set = |b: Option<LevelBound>| !b.is_some_and(|b| b.is_unbounded());
        (lower.filter(|_| set(row.lower)), upper.filter(|_| set(row.upper)))
    }

    /// The levels of `row` as the engine holds them: a side without a level is `i64::MIN` (zero
    /// where short positions are not allowed) or `i64::MAX`; `None` for a side that needs a
    /// pending baseline.
    fn level_numbers(&self, basis: &AccountBasis<'_>, market: Market, row: &LevelRow) -> (Option<i64>, Option<i64>) {
        let base = self.base_qty(basis, market, &row.symbol);
        let side = |given: Option<LevelBound>, default: LevelBound, lower: bool| -> Option<i64> {
            let bound = given.unwrap_or(default);
            let of = |b: i64| if lower { lower_of(bound, b) } else { upper_of(bound, b) };
            match (bound, base) {
                _ if bound.is_unbounded() => Some(of(0)),
                (LevelBound::Qty { qty }, _) => Some(qty),
                (LevelBound::Pct { .. }, Some(b)) => Some(of(b)),
                (LevelBound::Pct { .. }, None) => None,
            }
        };
        let mut lower = side(row.lower, LevelBound::DEFAULT_LOWER, true);
        let open_lower = row.lower.is_none_or(|b| b.is_unbounded());
        if open_lower && !self.rules.get(market).is_some_and(|r| r.allows_short()) {
            lower = lower.map(|l| l.max(0));
        }
        (lower, side(row.upper, LevelBound::DEFAULT_UPPER, false))
    }

    /// Checks one limit (`risk.set_limit`).
    pub fn check_limit(&self, basis: &AccountBasis<'_>, ccy: Ccy, input: LimitInput) -> Result<(), ValidateError> {
        input
            .validate()
            .map_err(|e| ValidateError::Field(format!("limit {ccy}: {e}")))?;
        let used_by_market = basis
            .markets
            .iter()
            .any(|m| self.rules.get(*m).is_some_and(|r| r.may_use_pool(ccy)));
        let has_cash = basis.baseline.is_some_and(|b| b.cash_of(ccy).is_some());
        if !used_by_market && !has_cash {
            return Err(ValidateError::Field(format!(
                "currency {ccy} is neither used by the account's markets nor held as cash"
            )));
        }
        if let (LimitInput::Amount { amount }, Some(effective)) = (input, self.effective_cash(basis, ccy)) {
            if amount > effective {
                return Err(ValidateError::LimitAboveCash { ccy, amount, effective });
            }
        }
        Ok(())
    }

    /// Checks the rows of one market (`risk.set_levels`).
    pub fn check_levels(
        &self,
        basis: &AccountBasis<'_>,
        market: Market,
        rows: &[LevelRow],
    ) -> Result<(), ValidateError> {
        if !basis.markets.contains(&market) {
            return Err(ValidateError::InvalidLevel(format!(
                "the account does not trade market {market}"
            )));
        }
        let rules = self
            .rules
            .get(market)
            .ok_or_else(|| ValidateError::InvalidLevel(format!("no rules for market {market}")))?;
        for (i, row) in rows.iter().enumerate() {
            row.validate(market).map_err(ValidateError::Field)?;
            if rows[..i].iter().any(|o| o.symbol == row.symbol) {
                return Err(ValidateError::Field(format!("rows repeat symbol {}", row.symbol)));
            }
            let base = self.base_qty(basis, market, &row.symbol);
            let gives_pct = [row.lower, row.upper]
                .iter()
                .any(|b| matches!(b, Some(LevelBound::Pct { bp }) if *bp != 0));
            if base == Some(0) && gives_pct {
                return Err(ValidateError::InvalidLevel(format!(
                    "{}: the baseline position is zero; give quantities, not percentages",
                    row.symbol
                )));
            }
            let (lower, upper) = self.level_numbers(basis, market, row);
            if let (Some(l), Some(u)) = (lower, upper) {
                if l > u {
                    return Err(ValidateError::InvalidLevel(format!(
                        "{}: lower level {l} is above upper level {u}",
                        row.symbol
                    )));
                }
            }
            if let Some(l) = lower {
                rules
                    .validate_levels(l, upper.unwrap_or(i64::MAX))
                    .map_err(|e| ValidateError::InvalidLevel(format!("{}: {e}", row.symbol)))?;
            }
        }
        Ok(())
    }

    /// Checks whole settings: their shape, every limit and every market's levels.
    pub fn check_settings(&self, basis: &AccountBasis<'_>, settings: &RiskSettings) -> Result<(), ValidateError> {
        settings.validate().map_err(ValidateError::Field)?;
        for l in &settings.limits {
            self.check_limit(basis, l.ccy, l.input)?;
        }
        for (market, levels) in &settings.levels {
            let rows: Vec<LevelRow> = levels
                .iter()
                .map(|l| LevelRow {
                    symbol: l.symbol.clone(),
                    lower: l.lower,
                    upper: l.upper,
                })
                .collect();
            self.check_levels(basis, *market, &rows)?;
        }
        Ok(())
    }

    /// Estimated use of every pool: the day's `fills` in the order they happened, then the
    /// `working` orders, each measured by its market's rules against the position the earlier
    /// items left (A-shares: buy fill amounts plus working buy amounts; FX: margin of the opening
    /// parts). Items that cannot be measured are skipped.
    pub fn estimate_used(
        &self,
        basis: &AccountBasis<'_>,
        fills: &[EstimateItem],
        working: &[EstimateItem],
    ) -> BTreeMap<Ccy, Amount> {
        let mut used: BTreeMap<Ccy, Amount> = BTreeMap::new();
        let mut views: BTreeMap<(Market, String), SymbolView> = BTreeMap::new();
        for (item, is_fill) in fills
            .iter()
            .map(|f| (f, true))
            .chain(working.iter().map(|w| (w, false)))
        {
            let Some(rules) = self.rules.get(item.market) else {
                continue;
            };
            let Ok(qty) = i64::try_from(item.qty) else {
                continue;
            };
            let key = (item.market, item.symbol.clone());
            let sym = views.get(&key).copied().unwrap_or_else(|| {
                let base = self.base_qty(basis, item.market, &item.symbol).unwrap_or(0);
                SymbolView {
                    base_qty: base,
                    qty_now: base,
                    ..SymbolView::default()
                }
            });
            let input = OrderInput {
                market: item.market,
                symbol: &item.symbol,
                side: item.side,
                market_order: false,
                price: item.price,
                qty,
            };
            let Ok(a) = rules.assess(&input, &sym) else {
                continue;
            };
            *used.entry(a.pool).or_default() += a.usage;
            let mut next = sym;
            let signed = match item.side {
                Side::Buy => qty,
                Side::Sell => -qty,
            };
            if is_fill {
                next.qty_now = next.qty_now.saturating_add(signed);
            } else if item.side == Side::Buy {
                next.wb = next.wb.saturating_add(qty);
            } else {
                next.ws = next.ws.saturating_add(qty);
            }
            views.insert(key, next);
        }
        used
    }
}

#[cfg(test)]
mod tests;
