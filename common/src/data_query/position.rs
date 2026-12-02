//! Fund days: the `position_fund_days` kind of [`super::DataQuery`], with which kunlun-system (K12,
//! on its `system_store` channel, for the manager operations `pnl.fund_days` and
//! `pnl.account_days`) reads the ended days of one fund, or of one account of it, in one market and
//! currency from the `position_pnl` table kunlun-data keeps for kunlun-position.
//!
//! ```json
//! { "kind": "position_fund_days", "request_id": 41, "fund": "A001", "market": 2, "ccy": "CNY",
//!   "from_day": 20261105, "to_day": 20261124, "cursor_day": 0, "limit": 400 }
//! { "kind": "position_fund_days", "request_id": 42, "fund": "A001", "full_account": "A0010000004",
//!   "market": 2, "ccy": "CNY", "from_day": 20261105, "to_day": 20261124 }
//! { "request_id": 41, "result": "ok", "fund": "A001", "market": 2, "ccy": "CNY",
//!   "days": [ { "trading_day": 20261124, "revision": 0, "version": 1795536300000000, "accounts": 2,
//!               "figures": { "carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0",
//!                            "day_net": "0", "realized": "0", "unrealized": "112600",
//!                            "market_value": "4782400", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" },
//!               "intraday": { "realized": "0", "unrealized": "0", "partial": false },
//!               "cash": { "transfers": null, "flows": "-4700000", "cash": null },
//!               "drawdown": null, "session": null,
//!               "derived": ["market_value", "intraday", "flows"] } ],
//!   "next_cursor_day": 20261124, "has_more": false,
//!   "account_flows": [ { "full_account": "A0010000001", "flows": "-4700000" } ] }
//! ```
//!
//! # Pages
//!
//! | Rule | Meaning |
//! |---|---|
//! | Rows | The final rows (`is_final = 1`) of the fund's node (`level = 1`, `fund`) in `market` and `ccy` with `from_day <= trading_day <= to_day`, one per trading day (the newest `version`); every calendar day the position service ended has one, weekends and holidays included |
//! | Account | With `full_account` (an account of `fund`) the rows of that account's node (`level = 2`, `full_account`) instead, and everything a day without a day summary is completed from is limited to that account; the page echoes `full_account` (a page without it is the fund's) |
//! | Order | Ascending `trading_day` |
//! | Cursor | Keyset paging driven by the client: a page holds the days after `cursor_day` (exclusive; 0 for the first page); `next_cursor_day` is the last day of the page (the query's cursor without days) |
//! | Size | `limit` days (0 = [`FUND_DAYS_DEFAULT_LIMIT`], at most [`FUND_DAYS_MAX_LIMIT`]); one day more than the page holds sets `has_more` |
//!
//! # Days without a day summary
//!
//! A day whose row has no day summary (`session_open` NULL) is completed from the node's symbol
//! rows (`level = 3`) and fills (`position_fill`) of that day — the fund's, or the account's alone —
//! and the parts worked out are named in `derived` ([`Derived`]):
//!
//! | Part | Worked out as |
//! |---|---|
//! | `figures.market_value` | `Σ qty × mark` of the node's final symbol rows of the day (also on a day whose row lacks only `market_value`) |
//! | `intraday` | the sums of the symbol rows' `intraday_*` columns: `realized` `Σ round_sell_amt − round_buy_amt`, `unrealized` `Σ open_qty × mark − open_cost`; `partial` when a track with a fill on the day has none; `null` when no symbol row of the day has them |
//! | `cash.flows` | A-shares only: the node's fills of the currency up to and including the day, `Σ (sell +amount, buy −amount) − fee − tax` (the position service's cash of a cash-settled fill) |
//! | `cash.transfers`, `cash.cash`, `session` | left `null` for kunlun-system (the ledger's transfers, the weekday rule) |
//!
//! The last page (`has_more = false`) of an A-share range that holds such a day carries
//! `account_flows`: every account of the node with fills in the currency (the account itself for
//! an account's days) and the flows of all of its fills up to now (today's included), which
//! kunlun-system compares with the position service's cash before it uses the derived flows.
//! Amounts are decimal strings, added up exactly.
//!
//! | `result` | Meaning |
//! |---|---|
//! | `ok` | The page (may be empty) |
//! | `unavailable` | The data service cannot read the rows (database down, over the time limit, too many queries waiting); `detail` says why |
//! | `invalid` | A malformed fund code, market, day, range or cursor, or an account outside the fund |

use serde::{Deserialize, Serialize};

use crate::account_id::FullAccount;
use crate::manager::check::check_fund_code;
use crate::position::admin::PnlFigures;
use crate::position::data::IntradaySum;
use crate::position::{Amount, Ccy};

use super::DataQueryError;

/// Days per page when the query leaves `limit` at 0.
pub const FUND_DAYS_DEFAULT_LIMIT: u32 = 400;
/// Most days per page.
pub const FUND_DAYS_MAX_LIMIT: u32 = 1_000;

/// Outcome of a fund days query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum FundDaysResult {
    /// The answer (a page may be empty).
    Ok = 0,
    /// The rows cannot be read.
    Unavailable = 1,
    /// A malformed fund code, market, day, range or cursor, or an account outside the fund.
    Invalid = 2,
}

impl FundDaysResult {
    /// Every result, in code order.
    pub const ALL: [FundDaysResult; 3] = [FundDaysResult::Ok, FundDaysResult::Unavailable, FundDaysResult::Invalid];

    /// Code of the result.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Name used in JSON, logs and metrics.
    pub const fn as_str(self) -> &'static str {
        match self {
            FundDaysResult::Ok => "ok",
            FundDaysResult::Unavailable => "unavailable",
            FundDaysResult::Invalid => "invalid",
        }
    }
}

/// A part of a day worked out instead of read from the day's summary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Derived {
    /// `figures.market_value` from the symbol rows (`Σ qty × mark`).
    MarketValue,
    /// `intraday` from the symbol rows' matched fills.
    Intraday,
    /// `cash.flows` from the fills.
    Flows,
    /// `cash.transfers` from kunlun-system's ledger.
    Transfers,
    /// The derived flows did not match the position service's cash of today: `cash.flows` and
    /// `cash.cash` are `null`.
    CashMismatch,
    /// The ledger's transfers did not match the position service's cash of today:
    /// `cash.transfers` and `cash.cash` are `null`.
    TransfersMismatch,
}

impl Derived {
    /// Name used in JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Derived::MarketValue => "market_value",
            Derived::Intraday => "intraday",
            Derived::Flows => "flows",
            Derived::Transfers => "transfers",
            Derived::CashMismatch => "cash_mismatch",
            Derived::TransfersMismatch => "transfers_mismatch",
        }
    }
}

/// One page of the ended days of one fund, or of one account of it, in one market and currency.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundDaysQuery {
    /// Chosen by the sender and echoed in the page.
    pub request_id: u64,
    /// Fund code.
    pub fund: String,
    /// One account of the fund: the days of its own node, completed from its own symbol rows and
    /// fills; absent for the fund's days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Market code (1 FX, 2 A-shares).
    pub market: u8,
    /// Currency of the rows.
    pub ccy: Ccy,
    /// First day of the range (`YYYYMMDD`, inclusive).
    pub from_day: u32,
    /// Last day of the range (`YYYYMMDD`, inclusive).
    pub to_day: u32,
    /// Days after this one (exclusive); 0 for the first page.
    #[serde(default)]
    pub cursor_day: u32,
    /// Days per page; 0 lets the data service choose.
    #[serde(default)]
    pub limit: u32,
}

/// Whether `v` is a `YYYYMMDD` date.
fn is_day(v: u32) -> bool {
    crate::instrument::day_of_number(v).is_some()
}

impl FundDaysQuery {
    /// The query's rules: a fund code, an account (when given) of that fund, market 1 or 2,
    /// `from_day <= to_day` both dates, and a cursor of 0 or a day inside the range; `invalid`
    /// otherwise.
    pub fn check(&self) -> Result<(), FundDaysResult> {
        let range = is_day(self.from_day) && is_day(self.to_day) && self.from_day <= self.to_day;
        let cursor = self.cursor_day == 0 || (self.from_day..=self.to_day).contains(&self.cursor_day);
        let account = self.full_account.is_none_or(|a| a.fund_str() == self.fund);
        if check_fund_code(&self.fund).is_err() || !account || !matches!(self.market, 1 | 2) || !range || !cursor {
            return Err(FundDaysResult::Invalid);
        }
        Ok(())
    }

    /// Days of this page: `limit` (0 = default) capped by `max` and [`FUND_DAYS_MAX_LIMIT`].
    pub fn effective_limit(&self, max: u32) -> u32 {
        let want = if self.limit == 0 {
            FUND_DAYS_DEFAULT_LIMIT
        } else {
            self.limit
        };
        want.min(max.max(1)).min(FUND_DAYS_MAX_LIMIT)
    }
}

/// The cash of a fund's accounts (or of one account) at the end of a day; a part not known is
/// `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayCash {
    /// Cash allocated minus cash recalled.
    #[serde(default)]
    pub transfers: Option<Amount>,
    /// Cash moved by A-share fills: sells minus buys, minus fee and tax.
    #[serde(default)]
    pub flows: Option<Amount>,
    /// `transfers + flows` plus the FX PnL realized since first booked.
    #[serde(default)]
    pub cash: Option<Amount>,
}

/// The drawdown window of a fund (or of one account) at the end of a day and its denominator; a
/// part not known is `null`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DayDrawdown {
    /// Trading day the window started.
    #[serde(default)]
    pub since_day: Option<u32>,
    /// P&L to date when the window started.
    #[serde(default)]
    pub base: Option<Amount>,
    /// Highest P&L to date of the window.
    #[serde(default)]
    pub peak: Option<Amount>,
    /// Largest fall of the P&L to date from `peak`.
    #[serde(default)]
    pub mdd: Option<Amount>,
    /// Denominator of the max drawdown percentage: the deposits of the node's accounts.
    #[serde(default)]
    pub capital: Option<Amount>,
}

impl DayDrawdown {
    /// Whether no part is known.
    pub fn is_empty(&self) -> bool {
        *self == DayDrawdown::default()
    }
}

/// One ended day of a fund (or of one account): the final figures of its node's row and the
/// summary of the day.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundDayRecord {
    /// Trading day (`YYYYMMDD`).
    pub trading_day: u32,
    /// Corrections of the day after its end (0 for the first end of day).
    #[serde(default)]
    pub revision: u32,
    /// Version of the row (engine-wide increasing).
    #[serde(default)]
    pub version: u64,
    /// Accounts behind the fund row; `null` on an account's days.
    #[serde(default)]
    pub accounts: Option<u32>,
    /// The PnL figures of the node's row at the day's closes.
    pub figures: PnlFigures,
    /// The day's fills of the node's tracks matched against each other and added up.
    #[serde(default)]
    pub intraday: Option<IntradaySum>,
    /// The cash of the node's accounts at the end of the day; `null` without a cash record.
    #[serde(default)]
    pub cash: Option<DayCash>,
    /// The node's drawdown window at the end of the day; `null` when the row has none.
    #[serde(default)]
    pub drawdown: Option<DayDrawdown>,
    /// Whether the day was a trading day by the position service's calendar; `null` for a day
    /// without a day summary.
    #[serde(default)]
    pub session: Option<bool>,
    /// The parts worked out instead of read from the day's summary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub derived: Vec<Derived>,
}

/// The flows of all fills of one account in the page's currency.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountFlows {
    /// Account.
    pub full_account: FullAccount,
    /// `Σ (sell +amount, buy −amount) − fee − tax` of every fill of the account.
    pub flows: Amount,
}

/// The answer to a [`FundDaysQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundDaysPage {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: FundDaysResult,
    /// The query's fund.
    #[serde(default)]
    pub fund: String,
    /// The query's account; absent on a page of the fund's days (and from a kunlun-data that reads
    /// the fund's days only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// The query's market code.
    #[serde(default)]
    pub market: u8,
    /// The query's currency.
    pub ccy: Ccy,
    /// Days in ascending `trading_day`.
    #[serde(default)]
    pub days: Vec<FundDayRecord>,
    /// Cursor of the next page: the last day of this one (the query's cursor without days).
    #[serde(default)]
    pub next_cursor_day: u32,
    /// Whether more days follow.
    #[serde(default)]
    pub has_more: bool,
    /// Last page of an A-share range with a day without a day summary: the flows of every account of
    /// the node up to now.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub account_flows: Vec<AccountFlows>,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl FundDaysPage {
    /// A page without days.
    pub fn empty(q: &FundDaysQuery, result: FundDaysResult, detail: impl Into<String>) -> Self {
        Self {
            request_id: q.request_id,
            result,
            fund: q.fund.clone(),
            full_account: q.full_account,
            market: q.market,
            ccy: q.ccy,
            days: Vec::new(),
            next_cursor_day: q.cursor_day,
            has_more: false,
            account_flows: Vec::new(),
            detail: detail.into(),
        }
    }

    /// The page of `days` read for `q` in ascending order with at most `limit` of them kept: the
    /// store reads `limit + 1` days, and the extra one sets `has_more`.
    pub fn from_days(q: &FundDaysQuery, mut days: Vec<FundDayRecord>, limit: u32) -> Self {
        let limit = usize::try_from(limit).unwrap_or(usize::MAX).max(1);
        let has_more = days.len() > limit;
        days.truncate(limit);
        let next_cursor_day = days.last().map_or(q.cursor_day, |d| d.trading_day);
        Self {
            next_cursor_day,
            has_more,
            days,
            ..Self::empty(q, FundDaysResult::Ok, "")
        }
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes; a page with more than [`FUND_DAYS_MAX_LIMIT`] days or out of order is
    /// [`DataQueryError::Invalid`].
    pub fn decode(bytes: &[u8]) -> Result<Self, DataQueryError> {
        if bytes.is_empty() {
            return Err(DataQueryError::Empty);
        }
        let page: Self = serde_json::from_slice(bytes).map_err(|e| DataQueryError::Json(e.to_string()))?;
        if page.days.len() > FUND_DAYS_MAX_LIMIT as usize {
            return Err(DataQueryError::Invalid(format!(
                "{} days; at most {FUND_DAYS_MAX_LIMIT} are allowed",
                page.days.len()
            )));
        }
        if page.days.windows(2).any(|w| w[0].trading_day >= w[1].trading_day) {
            return Err(DataQueryError::Invalid(
                "days are not in ascending trading_day order".into(),
            ));
        }
        Ok(page)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_query::DataQuery;
    use serde_json::json;

    fn query() -> FundDaysQuery {
        FundDaysQuery {
            request_id: 41,
            fund: "A001".into(),
            full_account: None,
            market: 2,
            ccy: Ccy::CNY,
            from_day: 20261105,
            to_day: 20261124,
            cursor_day: 0,
            limit: 0,
        }
    }

    fn day(d: u32) -> FundDayRecord {
        FundDayRecord {
            trading_day: d,
            revision: 0,
            version: 7,
            accounts: Some(2),
            figures: PnlFigures {
                unrealized: "112600".parse().unwrap(),
                market_value: "4782400".parse().unwrap(),
                ..PnlFigures::default()
            },
            intraday: Some(IntradaySum::default()),
            cash: Some(DayCash {
                transfers: None,
                flows: Some("-4700000".parse().unwrap()),
                cash: None,
            }),
            drawdown: None,
            session: None,
            derived: vec![Derived::MarketValue, Derived::Intraday, Derived::Flows],
        }
    }

    #[test]
    fn the_query_travels_as_json_with_its_kind() {
        let q = DataQuery::PositionFundDays(query());
        let payload = q.encode().unwrap();
        assert_eq!(
            std::str::from_utf8(&payload[1..]).unwrap(),
            r#"{"kind":"position_fund_days","request_id":41,"fund":"A001","market":2,"ccy":"CNY","from_day":20261105,"to_day":20261124,"cursor_day":0,"limit":0}"#
        );
        assert_eq!(DataQuery::decode(&payload).unwrap(), q);
        assert_eq!(
            (q.kind_name(), q.request_id(), q.is_system()),
            ("position_fund_days", 41, false)
        );
        let min = br#"{"kind":"position_fund_days","request_id":1,"fund":"A001","market":2,"ccy":"CNY","from_day":20261105,"to_day":20261105}"#;
        let mut p = vec![0x11];
        p.extend_from_slice(min);
        let DataQuery::PositionFundDays(m) = DataQuery::decode(&p).unwrap() else {
            panic!("not a fund days query")
        };
        assert_eq!((m.cursor_day, m.limit, m.full_account), (0, 0, None));
    }

    #[test]
    fn the_rules_of_a_query() {
        assert_eq!(query().check(), Ok(()));
        for (what, q) in [
            (
                "a fund code of three",
                FundDaysQuery {
                    fund: "A01".into(),
                    ..query()
                },
            ),
            ("an unknown market", FundDaysQuery { market: 3, ..query() }),
            (
                "not a date",
                FundDaysQuery {
                    from_day: 20261132,
                    ..query()
                },
            ),
            (
                "a reversed range",
                FundDaysQuery {
                    from_day: 20261125,
                    ..query()
                },
            ),
            (
                "a cursor before the range",
                FundDaysQuery {
                    cursor_day: 20261104,
                    ..query()
                },
            ),
            (
                "a cursor after the range",
                FundDaysQuery {
                    cursor_day: 20261125,
                    ..query()
                },
            ),
        ] {
            assert_eq!(q.check(), Err(FundDaysResult::Invalid), "{what}");
        }
        assert_eq!(
            FundDaysQuery {
                cursor_day: 20261110,
                ..query()
            }
            .check(),
            Ok(())
        );
        assert_eq!(
            FundDaysQuery {
                from_day: 20261124,
                ..query()
            }
            .check(),
            Ok(()),
            "a range of one day"
        );
        assert_eq!(
            (
                query().effective_limit(5_000),
                FundDaysQuery { limit: 10, ..query() }.effective_limit(5),
                FundDaysQuery {
                    limit: 9_999,
                    ..query()
                }
                .effective_limit(9_999)
            ),
            (FUND_DAYS_DEFAULT_LIMIT, 5, FUND_DAYS_MAX_LIMIT)
        );
        assert_eq!(
            FundDaysResult::ALL.map(FundDaysResult::as_str),
            ["ok", "unavailable", "invalid"]
        );
    }

    #[test]
    fn pages_hold_their_limit_and_keep_the_unknown_parts_null() {
        let days = vec![day(20261122), day(20261123), day(20261124)];
        let p = FundDaysPage::from_days(&query(), days.clone(), 2);
        assert_eq!(
            (p.days.len(), p.has_more, p.next_cursor_day, p.result),
            (2, true, 20261123, FundDaysResult::Ok)
        );
        let p = FundDaysPage::from_days(&query(), days.clone(), 3);
        assert_eq!((p.days.len(), p.has_more, p.next_cursor_day), (3, false, 20261124));
        let none = FundDaysPage::from_days(
            &FundDaysQuery {
                cursor_day: 20261124,
                ..query()
            },
            Vec::new(),
            3,
        );
        assert_eq!((none.days.len(), none.next_cursor_day), (0, 20261124));

        let mut p = FundDaysPage::from_days(&query(), vec![day(20261124)], 400);
        p.account_flows = vec![AccountFlows {
            full_account: "A0010000001".parse().unwrap(),
            flows: "-4700000".parse().unwrap(),
        }];
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(
            v["days"][0]["cash"],
            json!({"transfers": null, "flows": "-4700000", "cash": null})
        );
        assert_eq!(
            (v["days"][0]["drawdown"].clone(), v["days"][0]["session"].clone()),
            (json!(null), json!(null))
        );
        assert_eq!(v["days"][0]["derived"], json!(["market_value", "intraday", "flows"]));
        assert_eq!(v["days"][0]["figures"]["market_value"], "4782400");
        assert_eq!(
            v["account_flows"],
            json!([{"full_account": "A0010000001", "flows": "-4700000"}])
        );
        assert_eq!(
            (v["fund"].clone(), v["market"].clone(), v["ccy"].clone()),
            (json!("A001"), json!(2), json!("CNY"))
        );
        assert_eq!(FundDaysPage::decode(&p.encode().unwrap()).unwrap(), p);
        // A day with its summary and no derived part leaves `derived` out.
        let summed = FundDayRecord {
            derived: Vec::new(),
            session: Some(false),
            ..day(20261122)
        };
        assert!(serde_json::to_value(&summed).unwrap().get("derived").is_none());

        let bad = FundDaysPage {
            days: vec![day(20261124), day(20261123)],
            ..p
        };
        assert!(matches!(
            FundDaysPage::decode(&bad.encode().unwrap()),
            Err(DataQueryError::Invalid(_))
        ));
        let down = FundDaysPage::empty(&query(), FundDaysResult::Unavailable, "database down");
        assert_eq!(FundDaysPage::decode(&down.encode().unwrap()).unwrap(), down);
        assert!(FundDaysPage::decode(b"").is_err());
        assert_eq!(
            Derived::TransfersMismatch.as_str(),
            serde_json::to_value(Derived::TransfersMismatch).unwrap()
        );
    }

    #[test]
    fn an_account_query_reads_its_own_days_and_older_peers_still_parse() {
        let account: FullAccount = "A0010000004".parse().unwrap();
        let q = FundDaysQuery {
            full_account: Some(account),
            ..query()
        };
        let payload = DataQuery::PositionFundDays(q.clone()).encode().unwrap();
        assert_eq!(
            std::str::from_utf8(&payload[1..]).unwrap(),
            r#"{"kind":"position_fund_days","request_id":41,"fund":"A001","full_account":"A0010000004","market":2,"ccy":"CNY","from_day":20261105,"to_day":20261124,"cursor_day":0,"limit":0}"#
        );
        assert_eq!(
            DataQuery::decode(&payload).unwrap(),
            DataQuery::PositionFundDays(q.clone())
        );
        assert_eq!(q.check(), Ok(()));
        let elsewhere = FundDaysQuery {
            full_account: Some("B0010000001".parse().unwrap()),
            ..query()
        };
        assert_eq!(
            elsewhere.check(),
            Err(FundDaysResult::Invalid),
            "an account of another fund"
        );
        // A query of a kunlun-system that reads the fund's days only: no account.
        let fund_only = DataQuery::PositionFundDays(query()).encode().unwrap();
        assert!(!std::str::from_utf8(&fund_only[1..]).unwrap().contains("full_account"));

        // The page echoes the account; a page without it is the fund's.
        let p = FundDaysPage::from_days(&q, vec![day(20261124)], 400);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(
            (v["fund"].clone(), v["full_account"].clone()),
            (json!("A001"), json!("A0010000004"))
        );
        assert_eq!(FundDaysPage::decode(&p.encode().unwrap()).unwrap(), p);
        assert_eq!(
            FundDaysPage::empty(&q, FundDaysResult::Invalid, "").full_account,
            Some(account)
        );
        let fund_page = serde_json::to_value(FundDaysPage::from_days(&query(), Vec::new(), 400)).unwrap();
        assert!(fund_page.get("full_account").is_none(), "{fund_page}");
        let older = br#"{"request_id":42,"result":"ok","fund":"A001","market":2,"ccy":"CNY","days":[],"next_cursor_day":0,"has_more":false}"#;
        assert_eq!(
            FundDaysPage::decode(older).unwrap().full_account,
            None,
            "a kunlun-data that reads the fund's days only"
        );
    }
}
