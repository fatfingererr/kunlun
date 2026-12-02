//! `risk_setting_event` rows: one per changed limit or symbol of one write, never changed after.
//!
//! | Column | Content |
//! |---|---|
//! | `event_id` | the store sequence number of the row (unique, increasing) |
//! | `version` | the account's settings version after the write (one write, one version, every row) |
//! | `op` | `risk.set_limit`, `risk.set_levels`, `risk.reset`, `system.funding_adj`, `system.baseline` |
//! | `target_key` | `limit:{ccy}`, `level:{market}:{symbol}`, or `baseline:{day}:{ccy}` for the day's baseline |
//! | `before_json`, `after_json` | [`RiskLimitState`] or [`RiskLevelState`]: as given, as a number over the baseline then, source; `before` `null` when the target had no setting that day |
//! | `base_json` | [`RiskLimitBase`] or [`RiskLevelBase`]; `null` while the day's baseline is pending |
//! | `actor_user_id`, `actor_role` | the user and role; `null` and `system` for kunlun-system |

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{
    RiskAdjustments, RiskLevelBase, RiskLevelState, RiskLimitBase, RiskLimitState, RiskTargetKind,
};
use kunlun_common::market::Market;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{LevelBound, LevelRow, LevelSetting, LimitInput, LimitSetting, RiskDay, SettingSource};
use kunlun_common::system_store::Row;
use kunlun_risk::{AccountBasis, Validator};
use serde_json::{json, Value};

use crate::store::Caller;

/// Table of the events.
pub const T_RISK_EVENT: &str = "risk_setting_event";

/// One event row.
#[derive(Debug, Clone, PartialEq)]
pub struct EventRow {
    /// Store sequence number.
    pub event_id: u64,
    /// Risk day.
    pub day: RiskDay,
    /// Account.
    pub full_account: FullAccount,
    /// Fund.
    pub fund_code: String,
    /// Settings version after the write.
    pub version: u64,
    /// Operation.
    pub op: String,
    /// Limit or level.
    pub target_kind: RiskTargetKind,
    /// Currency of a limit.
    pub ccy: Option<Ccy>,
    /// Market of a level.
    pub market: Option<Market>,
    /// Symbol of a level.
    pub symbol: Option<String>,
    /// Target key.
    pub target_key: String,
    /// State before.
    pub before: Option<Value>,
    /// State after.
    pub after: Value,
    /// The baseline then.
    pub base: Option<Value>,
    /// Reason given.
    pub reason: Option<String>,
    /// Who.
    pub caller: Caller,
    /// Idempotency key of the write.
    pub request_id: String,
    /// When.
    pub created_us: i64,
}

impl EventRow {
    /// The row of the table.
    pub fn to_row(&self) -> Row {
        let role = match self.caller.role {
            Some(r) => serde_json::to_value(r).unwrap_or(Value::Null),
            None => json!("system"),
        };
        let row = json!({
            "event_id": self.event_id,
            "day": self.day.to_string(),
            "full_account": self.full_account.to_string(),
            "fund_code": self.fund_code,
            "version": self.version,
            "op": self.op,
            "target_kind": self.target_kind,
            "ccy": self.ccy.map(|c| c.as_str().to_string()),
            "market": self.market.map(|m| m.as_str()),
            "symbol": self.symbol,
            "target_key": self.target_key,
            "before_json": self.before,
            "after_json": self.after,
            "base_json": self.base,
            "reason": self.reason.as_ref().filter(|r| !r.is_empty()).map(|r| r.chars().take(256).collect::<String>()),
            "actor_user_id": self.caller.user_id.and_then(|u| i64::try_from(u).ok()),
            "actor_role": role,
            "peer_ip": self.caller.peer_ip,
            "request_id": self.request_id.chars().take(64).collect::<String>(),
            "created_us": self.created_us,
        });
        match row {
            Value::Object(m) => m,
            _ => Row::new(),
        }
    }
}

/// The state of the limit of `ccy` with `setting` (the default without one).
pub fn limit_state(
    validator: &Validator,
    basis: &AccountBasis<'_>,
    ccy: Ccy,
    setting: Option<&LimitSetting>,
) -> RiskLimitState {
    let input = setting.map_or(LimitInput::DEFAULT, |s| s.input);
    let converted = validator.limit_as_amount(basis, ccy, input);
    RiskLimitState {
        input,
        limit: converted.map(|(a, _)| a),
        clamped: converted.is_some_and(|(_, c)| c),
        source: if setting.is_some() {
            SettingSource::Manager
        } else {
            SettingSource::Default
        },
    }
}

/// The state of the levels of `symbol` in `market` with `setting` (the defaults without one).
pub fn level_state(
    validator: &Validator,
    basis: &AccountBasis<'_>,
    market: Market,
    symbol: &str,
    setting: Option<&LevelSetting>,
) -> RiskLevelState {
    let row = LevelRow {
        symbol: symbol.to_string(),
        lower: setting.and_then(|s| s.lower),
        upper: setting.and_then(|s| s.upper),
    };
    let (lower, upper) = validator.levels_as_numbers(basis, market, &row);
    RiskLevelState {
        lower_input: row.lower.unwrap_or(LevelBound::DEFAULT_LOWER),
        lower,
        upper_input: row.upper.unwrap_or(LevelBound::DEFAULT_UPPER),
        upper,
        source: if setting.is_some() {
            SettingSource::Manager
        } else {
            SettingSource::Default
        },
    }
}

/// What the markets of the basis deduct from the baseline cash of `ccy`.
pub fn margin_of(validator: &Validator, basis: &AccountBasis<'_>, ccy: Ccy) -> Amount {
    let Some(cash) = basis.baseline.and_then(|b| b.cash_of(ccy)) else {
        return Amount::ZERO;
    };
    basis
        .markets
        .iter()
        .filter_map(|m| validator.rules().get(*m))
        .map(|r| r.margin_deduction(cash))
        .max()
        .unwrap_or(Amount::ZERO)
}

/// The baseline of the pool of `ccy`; `None` while it is pending.
pub fn limit_base(validator: &Validator, basis: &AccountBasis<'_>, ccy: Ccy) -> Option<RiskLimitBase> {
    let b = basis.baseline?;
    let funding_adj = basis
        .funding_adj
        .iter()
        .find(|f| f.ccy == ccy)
        .map_or(Amount::ZERO, |f| f.amount);
    Some(RiskLimitBase {
        base_cash: b.cash_of(ccy).map_or(Amount::ZERO, |c| c.cash),
        adjustments: RiskAdjustments {
            margin: margin_of(validator, basis, ccy),
            funding_adj,
        },
    })
}

/// The baseline position of `symbol`; `None` while it is pending.
pub fn level_base(
    validator: &Validator,
    basis: &AccountBasis<'_>,
    market: Market,
    symbol: &str,
) -> Option<RiskLevelBase> {
    validator
        .base_qty(basis, market, symbol)
        .map(|base_qty| RiskLevelBase { base_qty })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::model::Role;
    use kunlun_common::risk::{BaselineAccount, BaselineCash, BaselinePosition};

    #[test]
    fn rows_pass_the_catalog_and_states_follow_the_baseline() {
        let v = Validator::standard();
        let full: FullAccount = "B0010000001".parse().unwrap();
        let account = BaselineAccount {
            full_account: full,
            fund_code: Some("B001".into()),
            cash: vec![BaselineCash {
                ccy: Ccy::CNY,
                cash: "1200000".parse().unwrap(),
                margin: Amount::ZERO,
            }],
            positions: vec![BaselinePosition {
                market: Market::CnA,
                symbol: "600519".into(),
                qty: 2000,
                q_open: 2000,
                synced_us: None,
            }],
            reply_seq_hwm: None,
        };
        let markets = [Market::CnA];
        let basis = AccountBasis {
            markets: &markets,
            baseline: Some(&account),
            baseline_markets: &markets,
            funding_adj: &[],
        };
        let limit = LimitSetting {
            ccy: Ccy::CNY,
            input: LimitInput::Pct { bp: 5000 },
            set_us: None,
        };
        let s = limit_state(&v, &basis, Ccy::CNY, Some(&limit));
        assert_eq!(
            (s.limit, s.clamped, s.source),
            (Some("600000".parse().unwrap()), false, SettingSource::Manager)
        );
        let d = limit_state(&v, &basis, Ccy::CNY, None);
        assert_eq!(
            (d.input, d.limit, d.source),
            (
                LimitInput::DEFAULT,
                Some("1200000".parse().unwrap()),
                SettingSource::Default
            )
        );
        let pending = AccountBasis {
            baseline: None,
            ..basis
        };
        assert_eq!(limit_state(&v, &pending, Ccy::CNY, Some(&limit)).limit, None);
        assert!(limit_base(&v, &pending, Ccy::CNY).is_none());
        let lv = level_state(&v, &basis, Market::CnA, "600519", None);
        assert_eq!(
            (lv.lower, lv.upper, lv.source),
            (Some(1000), Some(3000), SettingSource::Default)
        );
        assert_eq!(
            level_base(&v, &basis, Market::CnA, "000001"),
            Some(RiskLevelBase { base_qty: 0 })
        );
        let manager = Caller {
            user_id: Some(2),
            username: "mgr01".into(),
            role: Some(Role::Manager),
            peer_ip: Some("10.0.0.2".into()),
            session_id: Some(1),
            client_version: None,
        };
        let mut e = EventRow {
            event_id: 42,
            day: "2026-11-10".parse().unwrap(),
            full_account: full,
            fund_code: "B001".into(),
            version: 7,
            op: "risk.set_limit".into(),
            target_kind: RiskTargetKind::Limit,
            ccy: Some(Ccy::CNY),
            market: None,
            symbol: None,
            target_key: "limit:CNY".into(),
            before: None,
            after: serde_json::to_value(&s).unwrap(),
            base: serde_json::to_value(limit_base(&v, &basis, Ccy::CNY)).ok(),
            reason: Some(String::new()),
            caller: manager,
            request_id: "r-1".into(),
            created_us: 1,
        };
        let t = kunlun_system_schema::table(T_RISK_EVENT).unwrap();
        let row = e.to_row();
        t.check_row(kunlun_system_schema::RowOp::Insert, &row).unwrap();
        assert_eq!(
            (
                row["actor_role"].clone(),
                row["reason"].clone(),
                row["after_json"]["pct_bp"].clone()
            ),
            (json!("manager"), Value::Null, json!(5000))
        );
        assert_eq!(
            row["base_json"],
            json!({"base_cash": "1200000", "adjustments": {"margin": "0", "funding_adj": "0"}})
        );
        e.caller = Caller::system();
        let row = e.to_row();
        t.check_row(kunlun_system_schema::RowOp::Insert, &row).unwrap();
        assert_eq!(
            (row["actor_role"].clone(), row["actor_user_id"].clone()),
            (json!("system"), Value::Null)
        );
    }
}
