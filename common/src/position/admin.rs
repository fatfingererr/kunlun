//! K27: read-only PnL queries from kunlun-system to kunlun-position for the manager-app.
//!
//! ```text
//! request = [0x17 PayloadKind::PositionAdminQuery][UTF-8 JSON of one PositionAdminQuery]   (send_request)
//! answer  = UTF-8 JSON of one PositionAdminAnswer                            (reply bytes of commit_with_reply)
//! ```
//!
//! The link is the position service's K14 listener (`127.0.0.1:9120`), RedundantChannel label
//! `position_admin`, cumulative ack, one slot, loopback only.
//!
//! | `kind` | Query | Answer |
//! |---|---|---|
//! | `pnl` | [`PnlQuery`]: `level` and filters | `rows`: [`PnlRow`]s of the level, one per node and (market, currency) |
//! | `lots` | [`LotsQuery`]: filters | `lots`: [`LotRow`]s, oldest first per track |
//! | `cash` | [`CashQuery`]: account and currency filters | `cash`: [`CashRow`]s, one per (account, currency) the position service books cash for |
//!
//! Every query carries a [`FundScope`]: kunlun-system puts the funds the session may see
//! there (a manager's assigned funds, or `all` for an admin), and the position service never
//! answers rows outside it; a `total` row of a limited scope adds up the funds inside it.
//! Rows never mix currencies; amounts are decimal strings. A symbol row carries the round of its
//! track (the position since it last left zero): the liquidation cost of the round's closes
//! (`lc`, with `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`), the day it started (`round_since_day`),
//! and the last round that ended on the row's trading day (`ended_lc`, `ended_qty`); its
//! established cost is `avg_cost`. Rows of the total, a fund, an account, and a symbol carry the
//! drawdown of the node's P&L to date (see [`super::drawdown`]): the window's start day
//! (`dd_since_day`), the P&L to date at its start (`dd_base`), its highest P&L to date
//! (`dd_peak`) and the largest fall from it (`mdd`), both including the row's own mark, and the
//! denominator of the percentage (`mdd_capital`); a symbol row also carries the round that ended on
//! its trading day (`ended_mdd`, `ended_round_pnl`). Rows of the total, a fund, and an account carry
//! the summary of their day: the cash of their accounts (`cash`), the day's fills of their tracks
//! matched against each other and added up (`intraday_sum`), and whether their trading day is a
//! trading day of the market (`session`). A `pnl` query with `active_only` answers the symbol rows
//! of the active tracks only (see [`PositionFilter::active_only`]). The answer carries the engine time of
//! the read (`as_of_us`), the trading day of each market, and for the accounts of its rows the
//! highest report sequence the position service applied (`reply_seq_hwm`), which the risk
//! baseline uses to tell fills already in a position from fills still on their way.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::data::{CashSums, IntradaySum};
use super::drawdown::{DrawdownShown, DrawdownWindow};
use super::types::{Amount, Ccy, PnlLevel};
use crate::account_id::FullAccount;
use crate::manager::check;
use crate::market::Market;
use crate::payload_kind::PayloadKind;

/// Funds a query may see.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FundScope {
    /// Every fund (an admin's session).
    All,
    /// Only these funds; an empty list sees nothing.
    Only(Vec<String>),
}

impl FundScope {
    /// Whether `fund` is inside the scope.
    pub fn allows(&self, fund: &str) -> bool {
        match self {
            FundScope::All => true,
            FundScope::Only(list) => list.iter().any(|b| b == fund),
        }
    }

    /// Checks every fund code.
    pub fn validate(&self) -> Result<(), String> {
        match self {
            FundScope::All => Ok(()),
            FundScope::Only(list) => list.iter().try_for_each(|b| check::check_fund_code(b)),
        }
    }
}

/// Row filters besides the fund scope; `None` matches everything.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionFilter {
    /// Account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Symbol.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Market.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub market: Option<Market>,
    /// Currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
    /// Symbol level only: just the active tracks, those with a quantity, a fill, a fee, or a tax on
    /// their trading day, or a round that ended on it; the other levels are not affected. `false`
    /// (omitted) answers every track; a position service that does not know the field answers
    /// every track too.
    #[serde(default, skip_serializing_if = "is_false")]
    pub active_only: bool,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// PnL rows of one level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Level.
    pub level: PnlLevel,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Further filters.
    #[serde(flatten)]
    pub filter: PositionFilter,
}

/// FIFO lots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotsQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Further filters.
    #[serde(flatten)]
    pub filter: PositionFilter,
}

/// Cash the position service books for accounts: kunlun-system's transfers, the cash of A-share
/// fills, and the realized FX PnL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashQuery {
    /// Chosen by the sender and echoed in the answer.
    pub request_id: u64,
    /// Funds the query may see.
    pub funds: FundScope,
    /// Only this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<FullAccount>,
    /// Only this currency.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ccy: Option<Ccy>,
}

/// A query to kunlun-position.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PositionAdminQuery {
    /// PnL rows of one level.
    Pnl(PnlQuery),
    /// FIFO lots.
    Lots(LotsQuery),
    /// Cash of accounts.
    Cash(CashQuery),
}

impl PositionAdminQuery {
    /// `request_id` of the query.
    pub fn request_id(&self) -> u64 {
        match self {
            PositionAdminQuery::Pnl(q) => q.request_id,
            PositionAdminQuery::Lots(q) => q.request_id,
            PositionAdminQuery::Cash(q) => q.request_id,
        }
    }

    /// Fund scope of the query.
    pub fn funds(&self) -> &FundScope {
        match self {
            PositionAdminQuery::Pnl(q) => &q.funds,
            PositionAdminQuery::Lots(q) => &q.funds,
            PositionAdminQuery::Cash(q) => &q.funds,
        }
    }

    /// The account filter of the query.
    pub fn account(&self) -> Option<&FullAccount> {
        match self {
            PositionAdminQuery::Pnl(q) => q.filter.account.as_ref(),
            PositionAdminQuery::Lots(q) => q.filter.account.as_ref(),
            PositionAdminQuery::Cash(q) => q.account.as_ref(),
        }
    }

    /// Name of the kind (`pnl`, `lots`, `cash`).
    pub fn kind_name(&self) -> &'static str {
        match self {
            PositionAdminQuery::Pnl(_) => "pnl",
            PositionAdminQuery::Lots(_) => "lots",
            PositionAdminQuery::Cash(_) => "cash",
        }
    }

    /// Checks the fund scope and that a filtered account lies inside it.
    pub fn validate(&self) -> Result<(), String> {
        let scope = self.funds();
        scope.validate()?;
        if let Some(a) = self.account() {
            if !scope.allows(a.fund_str()) {
                return Err(format!("account {a} is outside the fund scope"));
            }
        }
        let symbol = match self {
            PositionAdminQuery::Pnl(q) => q.filter.symbol.as_ref(),
            PositionAdminQuery::Lots(q) => q.filter.symbol.as_ref(),
            PositionAdminQuery::Cash(_) => None,
        };
        if let Some(s) = symbol {
            check::check_text("symbol", s, 16, false)?;
        }
        Ok(())
    }

    /// Envelope payload: `[0x17][JSON]`.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut out = Vec::with_capacity(160);
        out.push(PayloadKind::PositionAdminQuery.as_u8());
        serde_json::to_writer(&mut out, self)?;
        Ok(out)
    }

    /// Decode an envelope payload and check the message rules.
    pub fn decode(payload: &[u8]) -> Result<Self, AdminDecodeError> {
        let (&first, body) = payload.split_first().ok_or(AdminDecodeError::Empty)?;
        if first != PayloadKind::PositionAdminQuery.as_u8() {
            return Err(AdminDecodeError::Kind(first));
        }
        let q: Self = serde_json::from_slice(body).map_err(|e| AdminDecodeError::Json(e.to_string()))?;
        q.validate().map_err(AdminDecodeError::Invalid)?;
        Ok(q)
    }
}

/// Why a K27 payload cannot be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AdminDecodeError {
    /// No bytes.
    #[error("empty payload")]
    Empty,
    /// The first byte is not `PayloadKind::PositionAdminQuery`.
    #[error("payload kind {0:#04x} is not PositionAdminQuery (0x17)")]
    Kind(u8),
    /// The body is not the expected JSON.
    #[error("payload is not a position admin message: {0}")]
    Json(String),
    /// The message decoded but breaks a message rule.
    #[error("invalid position admin message: {0}")]
    Invalid(String),
}

/// Outcome of a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdminResult {
    /// Rows found (possibly none).
    Ok,
    /// The query breaks a rule.
    Invalid,
    /// The position service is recovering or the engine did not answer in time.
    Unavailable,
}

/// The PnL figures of one row; every field adds up across rows of the same market and currency.
/// A figure missing from a row reads as 0.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PnlFigures {
    /// PnL of the position carried in from the previous day.
    pub carry: Amount,
    /// PnL of the day's fills against the mark.
    pub trading: Amount,
    /// `carry + trading`.
    pub day_pnl: Amount,
    /// Fee of the day.
    pub fee: Amount,
    /// Tax of the day.
    pub tax: Amount,
    /// `day_pnl − fee − tax`.
    pub day_net: Amount,
    /// Realized PnL of the day, net of fee and tax.
    pub realized: Amount,
    /// Unrealized PnL.
    pub unrealized: Amount,
    /// Signed position value at the mark.
    pub market_value: Amount,
    /// Realized PnL since first booked.
    pub cum_realized: Amount,
    /// Fee since first booked.
    pub cum_fee: Amount,
    /// Tax since first booked.
    pub cum_tax: Amount,
}

/// One PnL row: one node of one level for one (market, currency).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PnlRow {
    /// Level.
    pub level: PnlLevel,
    /// Node key (`T`, `F|{fund}`, `A|{account}`, `S|…`, `C|…`, `O|{order_id}`).
    pub node_key: String,
    /// Fund (every level below total).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fund: Option<String>,
    /// Account (account level and below).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full_account: Option<FullAccount>,
    /// Market.
    pub market: Market,
    /// Currency.
    pub ccy: Ccy,
    /// Trading day of the market.
    #[serde(default)]
    pub trading_day: Option<u32>,
    /// Accounts behind a total or fund row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts: Option<u64>,
    /// Funds behind a total row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub funds: Option<u64>,
    /// Liquidation cost of the track's running round (symbol rows; a decimal string): the round's
    /// closes net of their fee and tax (plus them for a short round) ÷ the quantity closed. `None`
    /// while the round has no closes, on other levels, and from a position service without rounds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lc: Option<String>,
    /// Quantity the running round closed (symbol rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lc_qty: Option<i64>,
    /// Trading day (`YYYYMMDD`) the running round started (symbol rows); 0 for a position held
    /// before tracking started; `None` while no round runs (the position is flat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub round_since_day: Option<u32>,
    /// Liquidation cost of the last round that ended on the row's trading day (symbol rows; a
    /// decimal string); `None` when none did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_lc: Option<String>,
    /// Quantity that round closed (symbol rows; 0 when none ended).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_qty: Option<i64>,
    /// Trading day (`YYYYMMDD`) the node's drawdown window started: a symbol row's running round,
    /// the series of an account, a fund, or the total since its first close. `None` while the node
    /// has no window, on order rows, and from a position service without drawdowns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dd_since_day: Option<u32>,
    /// P&L to date (`cum_realized + unrealized`) when the window started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dd_base: Option<Amount>,
    /// Highest P&L to date of the window, the row's own mark included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dd_peak: Option<Amount>,
    /// Max drawdown of the window: the largest fall of the P&L to date from `dd_peak`, the row's
    /// own mark included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mdd: Option<Amount>,
    /// Denominator of the max drawdown percentage: the account's net cash allocations in the row's
    /// currency (a symbol row takes its account's), their sum for a fund or the total; `None`
    /// without a cash record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mdd_capital: Option<Amount>,
    /// Max drawdown of the round that ended on the row's trading day (symbol rows); `None` when
    /// none did.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_mdd: Option<Amount>,
    /// P&L of that round.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_round_pnl: Option<Amount>,
    /// The cash of the node's accounts in the row's currency (total, fund, and account rows;
    /// [`CashSums`]): the sums of the `transfers`, `flows`, and `cash` of the `cash` query's rows of
    /// those accounts. `None` on other levels, when none of the accounts has a cash record, and from
    /// a position service without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cash: Option<CashSums>,
    /// The day's fills of the node's tracks, each track's matched against each other, added up
    /// (total, fund, and account rows; [`IntradaySum`]): the round trips realized and the
    /// unmatched rest at each track's mark, gross of fee and tax, `partial` when a track that
    /// traded no longer keeps every fill of its day. `None` on other levels and from a position
    /// service without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub intraday_sum: Option<IntradaySum>,
    /// Whether the row's trading day is a trading day of its market by the position service's
    /// trading calendar (total, fund, and account rows). `None` on other levels and from a position
    /// service without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<bool>,
    /// Bank transfer PnL of the fund ([`TransferPnl`]): set by kunlun-system on the fund rows of
    /// `pnl.fund` of the A-share market in CNY, the cost currency of its bank's shares; `None` on
    /// every other row and in the position service's answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transfer_pnl: Option<TransferPnl>,
    /// Figures.
    #[serde(flatten)]
    pub figures: PnlFigures,
    /// Further fields of the level (mark sources of aggregate rows; mark, quantity, cost and
    /// order fields of symbol and order rows; the closes of a symbol row's round, `lc_amt`,
    /// `lc_fee`, `lc_tax`).
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl PnlRow {
    /// The row's drawdown window; `None` unless `dd_since_day`, `dd_base`, `dd_peak`, and `mdd`
    /// are all set.
    pub fn drawdown_window(&self) -> Option<DrawdownWindow> {
        Some(DrawdownWindow {
            since_day: self.dd_since_day?,
            base: self.dd_base?,
            peak: self.dd_peak?,
            mdd: self.mdd?,
        })
    }

    /// The drawdown figures the row shows: the max drawdown over `mdd_capital` and the recovery
    /// factor, the window's P&L (`cum_realized + unrealized − dd_base`) over `mdd`. A row without
    /// a window but with a round that ended on its trading day (`ended_mdd`: a flat position
    /// back at zero that day) shows a max drawdown and a recovery factor of zero; any other row
    /// without a window shows none.
    pub fn drawdown_shown(&self) -> Option<DrawdownShown> {
        match self.drawdown_window() {
            Some(w) => {
                let pnl = self.figures.cum_realized + self.figures.unrealized - w.base;
                Some(DrawdownShown::of(pnl, w.mdd, self.mdd_capital))
            }
            None => self
                .ended_mdd
                .map(|_| DrawdownShown::of(Amount::ZERO, Amount::ZERO, self.mdd_capital)),
        }
    }
}

/// The bank transfer PnL of a fund: what its bank gained (positive) or gave up (negative) by
/// allocating shares to accounts at a cost basis other than the cost of its batches (decimal
/// strings in the cost currency).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferPnl {
    /// Of the transfers applied on the row's trading day.
    pub day: Amount,
    /// Of every transfer applied.
    pub cum: Amount,
}

/// One FIFO lot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LotRow {
    /// Trading day reported.
    #[serde(default)]
    pub trading_day: Option<u32>,
    /// Market.
    pub market: Market,
    /// Fund.
    pub fund: String,
    /// Account.
    pub full_account: FullAccount,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    #[serde(default)]
    pub trade_class: u8,
    /// Currency.
    pub ccy: Ccy,
    /// Opening execution (`XFER-{txn_uid}-{n}` for shares allocated from a bank).
    pub open_exec_id: String,
    /// Opening order.
    #[serde(default)]
    pub open_order_id: u64,
    /// Day the lot was opened.
    pub open_day: u32,
    /// Signed quantity.
    pub qty: i64,
    /// Opening price.
    pub open_px: String,
    /// Opening fee.
    pub open_fee: Amount,
    /// Opening tax.
    pub open_tax: Amount,
    /// Cost including fee and tax.
    pub cost: Amount,
    /// Mark price.
    #[serde(default)]
    pub mark: Option<String>,
    /// Time of the mark's source price (UTC unix microseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mark_ts_us: Option<i64>,
    /// Further fields.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// Cash of one account in one currency, as the position service books it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashRow {
    /// Fund.
    pub fund: String,
    /// Account.
    pub full_account: FullAccount,
    /// Currency.
    pub ccy: Ccy,
    /// Net of kunlun-system's allocations and recalls.
    #[serde(default)]
    pub transfers: Amount,
    /// Cash moved by A-share fills (full settlement).
    #[serde(default)]
    pub flows: Amount,
    /// `transfers + flows` plus the FX PnL realized since first booked.
    #[serde(default)]
    pub cash: Amount,
    /// Held by open A-share buy orders.
    #[serde(default)]
    pub orders: Amount,
    /// Held as margin: the unrealized FX loss.
    #[serde(default)]
    pub margin: Amount,
    /// What a recall can take now: `cash − orders − margin`, never below zero.
    #[serde(default)]
    pub recallable: Amount,
}

/// The answer to one [`PositionAdminQuery`] (reply bytes, no kind byte).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PositionAdminAnswer {
    /// The query's `request_id`.
    pub request_id: u64,
    /// Outcome.
    pub result: AdminResult,
    /// Description of a result other than `ok`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    /// Engine time of the read.
    #[serde(default)]
    pub as_of_us: i64,
    /// Trading day of each market (`fx`, `cna`); `null` before the market's first day.
    #[serde(default)]
    pub trading_days: BTreeMap<String, Option<u32>>,
    /// `pnl`: the rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rows: Vec<PnlRow>,
    /// `lots`: the lots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lots: Vec<LotRow>,
    /// `cash`: the cash rows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cash: Vec<CashRow>,
    /// Per account of the answer's rows: the highest report sequence (`reply_seq`) the position
    /// service has applied to the account's positions and cash. An account missing here (or an
    /// answer of an earlier position service without the field) has no known mark.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub reply_seq_hwm: BTreeMap<FullAccount, u64>,
}

impl PositionAdminAnswer {
    /// An answer without rows.
    pub fn empty(request_id: u64, result: AdminResult, detail: impl Into<String>) -> Self {
        Self {
            request_id,
            result,
            detail: detail.into(),
            as_of_us: 0,
            trading_days: BTreeMap::new(),
            rows: Vec::new(),
            lots: Vec::new(),
            cash: Vec::new(),
            reply_seq_hwm: BTreeMap::new(),
        }
    }

    /// The highest report sequence the position service applied for `account`, when it says.
    pub fn reply_seq_hwm(&self, account: &FullAccount) -> Option<u64> {
        self.reply_seq_hwm.get(account).copied()
    }

    /// Drops every row, lot and cash row of a fund outside `scope` (and the report sequences of
    /// its accounts); returns how many rows, lots and cash rows were dropped. A `total` row has no
    /// fund and stays: the position service adds it up over the scope of the query.
    pub fn retain_scope(&mut self, scope: &FundScope) -> usize {
        let before = self.rows.len() + self.lots.len() + self.cash.len();
        self.rows.retain(|r| r.fund.as_deref().is_none_or(|b| scope.allows(b)));
        self.lots.retain(|l| scope.allows(&l.fund));
        self.cash.retain(|c| scope.allows(&c.fund));
        self.reply_seq_hwm.retain(|a, _| scope.allows(a.fund_str()));
        before - (self.rows.len() + self.lots.len() + self.cash.len())
    }

    /// Reply bytes: the JSON alone.
    pub fn encode(&self) -> Result<Vec<u8>, serde_json::Error> {
        serde_json::to_vec(self)
    }

    /// Decode reply bytes.
    pub fn decode(bytes: &[u8]) -> Result<Self, AdminDecodeError> {
        if bytes.is_empty() {
            return Err(AdminDecodeError::Empty);
        }
        serde_json::from_slice(bytes).map_err(|e| AdminDecodeError::Json(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn acct(s: &str) -> FullAccount {
        s.parse().unwrap()
    }

    #[test]
    fn queries_round_trip_with_their_kind_byte() {
        let q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: 3,
            level: PnlLevel::Fund,
            funds: FundScope::Only(vec!["B001".into()]),
            filter: PositionFilter {
                ccy: Some(Ccy::CNY),
                ..PositionFilter::default()
            },
        });
        let bytes = q.encode().unwrap();
        assert_eq!(bytes[0], 0x17);
        assert_eq!(
            &bytes[1..],
            br#"{"kind":"pnl","request_id":3,"level":"fund","funds":{"only":["B001"]},"ccy":"CNY"}"#
        );
        assert_eq!(PositionAdminQuery::decode(&bytes).unwrap(), q);
        assert_eq!(q.request_id(), 3);
        let lots = PositionAdminQuery::Lots(LotsQuery {
            request_id: 4,
            funds: FundScope::All,
            filter: PositionFilter {
                account: Some(acct("B0010000001")),
                symbol: Some("600519".into()),
                market: Some(Market::CnA),
                ccy: None,
                active_only: false,
            },
        });
        let bytes = lots.encode().unwrap();
        assert_eq!(
            &bytes[1..],
            br#"{"kind":"lots","request_id":4,"funds":"all","account":"B0010000001","symbol":"600519","market":"cna"}"#
        );
        assert_eq!(PositionAdminQuery::decode(&bytes).unwrap(), lots);
        assert_eq!(lots.funds(), &FundScope::All);
        assert_eq!((lots.account(), lots.kind_name()), (Some(&acct("B0010000001")), "lots"));
        let cash = PositionAdminQuery::Cash(CashQuery {
            request_id: 5,
            funds: FundScope::Only(vec!["B001".into()]),
            account: Some(acct("B0010000001")),
            ccy: None,
        });
        let bytes = cash.encode().unwrap();
        assert_eq!(
            &bytes[1..],
            br#"{"kind":"cash","request_id":5,"funds":{"only":["B001"]},"account":"B0010000001"}"#
        );
        assert_eq!(PositionAdminQuery::decode(&bytes).unwrap(), cash);
        assert_eq!((cash.request_id(), cash.kind_name()), (5, "cash"));
        assert_eq!(PositionAdminQuery::decode(&[]), Err(AdminDecodeError::Empty));
        assert_eq!(PositionAdminQuery::decode(b"\x12{}"), Err(AdminDecodeError::Kind(0x12)));
        assert!(matches!(
            PositionAdminQuery::decode(b"\x17{\"kind\":\"orders\",\"request_id\":1}"),
            Err(AdminDecodeError::Json(_))
        ));
        assert!(
            matches!(
                PositionAdminQuery::decode(b"\x17{\"kind\":\"pnl\",\"request_id\":1,\"level\":\"total\"}"),
                Err(AdminDecodeError::Json(_))
            ),
            "the fund scope is required"
        );
    }

    #[test]
    fn symbol_queries_may_ask_for_the_active_tracks_only() {
        let q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: 7,
            level: PnlLevel::Symbol,
            funds: FundScope::Only(vec!["A001".into()]),
            filter: PositionFilter {
                market: Some(Market::CnA),
                ccy: Some(Ccy::CNY),
                active_only: true,
                ..PositionFilter::default()
            },
        });
        let bytes = q.encode().unwrap();
        assert_eq!(&bytes[1..], br#"{"kind":"pnl","request_id":7,"level":"symbol","funds":{"only":["A001"]},"market":"cna","ccy":"CNY","active_only":true}"#);
        assert_eq!(PositionAdminQuery::decode(&bytes).unwrap(), q);
        // Without the field, every track: the query of a sender that does not know it.
        let body =
            br#"{"kind":"pnl","request_id":7,"level":"symbol","funds":{"only":["A001"]},"market":"cna","ccy":"CNY"}"#;
        let all = PositionAdminQuery::decode(&[b"\x17".as_slice(), body.as_slice()].concat()).unwrap();
        let PositionAdminQuery::Pnl(p) = &all else {
            panic!("{all:?}")
        };
        assert!(!p.filter.active_only);
        assert!(
            !String::from_utf8(all.encode().unwrap())
                .unwrap()
                .contains("active_only"),
            "left out when false"
        );
    }

    #[test]
    fn aggregate_rows_carry_their_day_summary_and_older_rows_still_decode() {
        let a = |s: &str| s.parse::<Amount>().unwrap();
        let text = r#"{"level":"fund","node_key":"F|A001","fund":"A001","market":"cna","ccy":"CNY","trading_day":20261125,"accounts":2,
            "day_net":"29900","market_value":"5978000","cash":{"transfers":"7900000","flows":"-5835500","cash":"2064500"},
            "intraday_sum":{"realized":"1400","unrealized":"4500","partial":false},"session":true}"#;
        let row: PnlRow = serde_json::from_str(text).unwrap();
        assert_eq!(
            row.cash,
            Some(CashSums {
                transfers: a("7900000"),
                flows: a("-5835500"),
                cash: a("2064500")
            })
        );
        assert_eq!(
            row.intraday_sum,
            Some(IntradaySum {
                realized: a("1400"),
                unrealized: a("4500"),
                partial: false
            })
        );
        assert_eq!((row.session, row.figures.market_value), (Some(true), a("5978000")));
        assert!(
            ["cash", "intraday_sum", "session"]
                .iter()
                .all(|k| !row.extra.contains_key(*k)),
            "typed fields are not repeated in extra"
        );
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(
            v["cash"],
            json!({"transfers": "7900000", "flows": "-5835500", "cash": "2064500"})
        );
        assert_eq!(
            v["intraday_sum"],
            json!({"realized": "1400", "unrealized": "4500", "partial": false})
        );
        assert_eq!(serde_json::from_value::<PnlRow>(v).unwrap(), row);
        // A row of a position service without the summary, and the nulls of an end-of-day line.
        let old: PnlRow = serde_json::from_str(
            r#"{"level":"fund","node_key":"F|A001","fund":"A001","market":"cna","ccy":"CNY","day_net":"1"}"#,
        )
        .unwrap();
        assert_eq!((old.cash, old.intraday_sum, old.session), (None, None, None));
        let text = String::from_utf8(serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(
            !text.contains("cash") && !text.contains("intraday_sum") && !text.contains("session"),
            "left out when absent: {text}"
        );
        let nulls: PnlRow = serde_json::from_str(
            r#"{"level":"account","node_key":"A|A0010000001","market":"cna","ccy":"CNY","cash":null,"session":null}"#,
        )
        .unwrap();
        assert_eq!((nulls.cash, nulls.session), (None, None));
    }

    #[test]
    fn fund_scope_is_enforced() {
        assert!(FundScope::All.allows("B001"));
        assert!(FundScope::Only(vec!["B001".into()]).allows("B001"));
        assert!(!FundScope::Only(vec!["B001".into()]).allows("B002"));
        assert!(!FundScope::Only(vec![]).allows("B001"), "an empty scope sees nothing");
        let outside = PositionAdminQuery::Pnl(PnlQuery {
            request_id: 1,
            level: PnlLevel::Account,
            funds: FundScope::Only(vec!["B001".into()]),
            filter: PositionFilter {
                account: Some(acct("B0020000001")),
                ..PositionFilter::default()
            },
        });
        assert!(matches!(
            PositionAdminQuery::decode(&outside.encode().unwrap()),
            Err(AdminDecodeError::Invalid(_))
        ));
        let bad_code = PositionAdminQuery::Lots(LotsQuery {
            request_id: 1,
            funds: FundScope::Only(vec!["B0".into()]),
            filter: PositionFilter::default(),
        });
        assert!(bad_code.validate().is_err());
        let cash_outside = PositionAdminQuery::Cash(CashQuery {
            request_id: 1,
            funds: FundScope::Only(vec!["B001".into()]),
            account: Some(acct("B0020000001")),
            ccy: None,
        });
        assert!(matches!(
            PositionAdminQuery::decode(&cash_outside.encode().unwrap()),
            Err(AdminDecodeError::Invalid(_))
        ));
    }

    #[test]
    fn answers_keep_only_rows_inside_the_scope() {
        let row = |level: PnlLevel, fund: Option<&str>| PnlRow {
            level,
            node_key: fund.map_or("T".to_string(), |b| format!("F|{b}")),
            fund: fund.map(str::to_string),
            full_account: None,
            market: Market::CnA,
            ccy: Ccy::CNY,
            trading_day: None,
            accounts: None,
            funds: None,
            lc: None,
            lc_qty: None,
            round_since_day: None,
            ended_lc: None,
            ended_qty: None,
            dd_since_day: None,
            dd_base: None,
            dd_peak: None,
            mdd: None,
            mdd_capital: None,
            ended_mdd: None,
            ended_round_pnl: None,
            cash: None,
            intraday_sum: None,
            session: None,
            transfer_pnl: None,
            figures: PnlFigures::default(),
            extra: Map::new(),
        };
        let cash = |a: &str| CashRow {
            fund: a[..4].to_string(),
            full_account: acct(a),
            ccy: Ccy::CNY,
            transfers: Amount::ZERO,
            flows: Amount::ZERO,
            cash: Amount::from_units(5),
            orders: Amount::ZERO,
            margin: Amount::ZERO,
            recallable: Amount::from_units(5),
        };
        let mut a = PositionAdminAnswer::empty(1, AdminResult::Ok, "");
        a.rows = vec![
            row(PnlLevel::Total, None),
            row(PnlLevel::Fund, Some("B001")),
            row(PnlLevel::Fund, Some("B002")),
        ];
        a.cash = vec![cash("B0010000001"), cash("B0020000001")];
        let text = String::from_utf8(a.encode().unwrap()).unwrap();
        assert!(text.contains(r#""cash":[{"fund":"B001","full_account":"B0010000001","ccy":"CNY","transfers":"0","flows":"0","cash":"5","#), "{text}");
        assert_eq!(PositionAdminAnswer::decode(text.as_bytes()).unwrap(), a);
        let mut all = a.clone();
        assert_eq!(all.retain_scope(&FundScope::All), 0);
        assert_eq!(a.retain_scope(&FundScope::Only(vec!["B001".into()])), 2);
        assert_eq!(
            a.rows.iter().map(|r| r.node_key.as_str()).collect::<Vec<_>>(),
            ["T", "F|B001"]
        );
        assert_eq!(a.cash.len(), 1);
        assert_eq!(
            a.retain_scope(&FundScope::Only(vec![])),
            2,
            "an empty scope drops every fund"
        );
    }

    #[test]
    fn fund_rows_may_carry_the_bank_transfer_pnl() {
        let text = r#"{"level":"fund","node_key":"F|B001","fund":"B001","market":"cna","ccy":"CNY","trading_day":20261103,"day_pnl":"10"}"#;
        let mut row: PnlRow = serde_json::from_str(text).unwrap();
        assert_eq!(row.transfer_pnl, None, "a row of the position service has none");
        assert!(
            !serde_json::to_string(&row).unwrap().contains("transfer_pnl"),
            "left out when absent"
        );
        row.transfer_pnl = Some(TransferPnl {
            day: "-355.84".parse().unwrap(),
            cum: Amount::from_units(3_000),
        });
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["transfer_pnl"], json!({"day": "-355.84", "cum": "3000"}));
        assert!(
            v.get("day").is_none() && row.extra.is_empty(),
            "a field of its own, not a figure"
        );
        assert_eq!(serde_json::from_value::<PnlRow>(v).unwrap(), row);
    }

    #[test]
    fn answers_carry_the_report_sequence_of_each_account() {
        let mut a = PositionAdminAnswer::empty(6, AdminResult::Ok, "");
        assert!(
            !String::from_utf8(a.encode().unwrap())
                .unwrap()
                .contains("reply_seq_hwm"),
            "left out when empty"
        );
        a.reply_seq_hwm = BTreeMap::from([(acct("B0010000001"), 88_123), (acct("B0020000001"), 7)]);
        let text = String::from_utf8(a.encode().unwrap()).unwrap();
        assert!(
            text.contains(r#""reply_seq_hwm":{"B0010000001":88123,"B0020000001":7}"#),
            "{text}"
        );
        let back = PositionAdminAnswer::decode(text.as_bytes()).unwrap();
        assert_eq!(back, a);
        assert_eq!(
            (
                back.reply_seq_hwm(&acct("B0010000001")),
                back.reply_seq_hwm(&acct("B0030000001"))
            ),
            (Some(88_123), None)
        );
        // An answer of an earlier position service has no marks.
        let old = PositionAdminAnswer::decode(br#"{"request_id":6,"result":"ok","cash":[]}"#).unwrap();
        assert!(old.reply_seq_hwm.is_empty());
        // Accounts outside the scope lose their marks with their rows.
        a.retain_scope(&FundScope::Only(vec!["B001".into()]));
        assert_eq!(a.reply_seq_hwm.keys().collect::<Vec<_>>(), [&acct("B0010000001")]);
    }

    #[test]
    fn rows_show_their_drawdown_figures() {
        let a = |s: &str| s.parse::<Amount>().unwrap();
        // The account of the worked example at the close of D7: P&L to date 1,126.07 since a start
        // at 0, a max drawdown of 6,000 over deposits of 1,000,000.
        let text = r#"{"level":"account","node_key":"A|B0010000001","fund":"B001","full_account":"B0010000001","market":"cna",
            "ccy":"CNY","cum_realized":"1429.1","unrealized":"-303.03","dd_since_day":20261113,"dd_base":"0",
            "dd_peak":"5459.1","mdd":"6000","mdd_capital":"1000000"}"#;
        let mut row: PnlRow = serde_json::from_str(text).unwrap();
        assert_eq!(
            row.drawdown_window(),
            Some(DrawdownWindow {
                since_day: 20261113,
                base: a("0"),
                peak: a("5459.1"),
                mdd: a("6000")
            })
        );
        let shown = row.drawdown_shown().unwrap();
        assert_eq!((shown.mdd_bp, shown.recovery_centi), (Some(60), 19));
        // The position's new round on the same day: a drawdown below 0.01% shows a recovery factor
        // of 0; without a capital the factor follows the amounts.
        (
            row.dd_base,
            row.dd_peak,
            row.mdd,
            row.figures.cum_realized,
            row.figures.unrealized,
        ) = (
            Some(a("1429.1")),
            Some(a("1429.1")),
            Some(a("3.03")),
            a("1429.1"),
            a("-3.03"),
        );
        let shown = row.drawdown_shown().unwrap();
        assert_eq!(
            (shown.mdd_bp, shown.recovery_centi, shown.below_one_bp),
            (Some(0), 0, true)
        );
        row.mdd_capital = None;
        let shown = row.drawdown_shown().unwrap();
        assert_eq!((shown.mdd_bp, shown.recovery_centi), (None, -100));
        // A missing window field means no window.
        row.dd_peak = None;
        assert_eq!((row.drawdown_window(), row.drawdown_shown()), (None, None));
        // A flat position whose round ended on the day: no window, 0.00% and 0.00 (with the
        // capital; without one the percentage stays out); a window shows its own figures.
        (
            row.dd_since_day,
            row.dd_base,
            row.mdd,
            row.ended_mdd,
            row.ended_round_pnl,
        ) = (None, None, None, Some(a("6000")), Some(a("1429.1")));
        row.mdd_capital = Some(a("1000000"));
        let shown = row.drawdown_shown().unwrap();
        assert_eq!(
            (shown.mdd_bp, shown.recovery_centi, shown.below_one_bp),
            (Some(0), 0, false)
        );
        row.mdd_capital = None;
        assert_eq!(
            row.drawdown_shown().map(|s| (s.mdd_bp, s.recovery_centi)),
            Some((None, 0))
        );
        (row.dd_since_day, row.dd_base, row.dd_peak, row.mdd, row.mdd_capital) = (
            Some(20261119),
            Some(a("1429.1")),
            Some(a("1429.1")),
            Some(a("303.03")),
            Some(a("1000000")),
        );
        row.figures.unrealized = a("-303.03");
        assert_eq!(
            row.drawdown_shown().map(|s| (s.mdd_bp, s.recovery_centi)),
            Some((Some(3), -100)),
            "a new round of the same day"
        );
    }

    #[test]
    fn answers_carry_typed_rows_and_keep_level_fields() {
        let figures = json!({
            "carry": "0", "trading": "47675.00", "day_pnl": "47675.00", "fee": "3070.00", "tax": "775.00",
            "day_net": "43830.00", "realized": "47675.00", "unrealized": "0", "market_value": "0",
            "cum_realized": "47675.00", "cum_fee": "3070.00", "cum_tax": "775.00"
        });
        let mut fund_row = json!({
            "level": "fund", "node_key": "F|B001", "fund": "B001", "market": "cna", "ccy": "CNY",
            "trading_day": 20261103, "accounts": 1, "mark_kinds": {"close": 1}, "oldest_mark_ts_us": 5
        });
        fund_row
            .as_object_mut()
            .unwrap()
            .extend(figures.as_object().unwrap().clone());
        let text = json!({
            "request_id": 3, "result": "ok", "as_of_us": 1_762_164_000_000_000_i64,
            "trading_days": {"cna": 20261103, "fx": null}, "rows": [fund_row]
        })
        .to_string();
        let answer = PositionAdminAnswer::decode(text.as_bytes()).unwrap();
        assert_eq!(answer.result, AdminResult::Ok);
        assert_eq!(answer.trading_days["fx"], None);
        let row = &answer.rows[0];
        assert_eq!(
            (row.level, row.fund.as_deref(), row.market, row.ccy, row.accounts),
            (PnlLevel::Fund, Some("B001"), Market::CnA, Ccy::CNY, Some(1))
        );
        assert_eq!(row.figures.realized.to_string(), "47675");
        assert_eq!(row.extra.get("oldest_mark_ts_us"), Some(&json!(5)));
        assert!(!row.extra.contains_key("realized"), "figures are not repeated in extra");
        assert_eq!(PositionAdminAnswer::decode(&answer.encode().unwrap()).unwrap(), answer);
        let lot = json!({
            "kind": "lot", "trading_day": 20261103, "market": "cna", "fund": "B001", "full_account": "B0010000001",
            "symbol": "600519", "trade_class": 0, "ccy": "CNY", "open_exec_id": "XFER-01JD00000000000000000000T5-1",
            "open_order_id": 0, "open_day": 20261102, "qty": 500000, "open_px": "1500.00", "open_fee": "0",
            "open_tax": "0", "cost": "750000000.00", "mark": "1550.00"
        });
        let lots = PositionAdminAnswer::decode(
            json!({"request_id": 4, "result": "ok", "lots": [lot]})
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(
            (lots.lots[0].qty, lots.lots[0].open_day, lots.lots[0].extra.get("kind")),
            (500_000, 20261102, Some(&json!("lot")))
        );
        assert_eq!(PositionAdminAnswer::decode(&lots.encode().unwrap()).unwrap(), lots);
        // A symbol row: the round's typed fields, its closes in the extra fields.
        let mut symbol_row = json!({
            "level": "symbol", "node_key": "S|B0010000001|600519|0", "fund": "B001", "full_account": "B0010000001",
            "market": "cna", "ccy": "CNY", "trading_day": 20261103, "qty": 1000, "avg_cost": "103.103000",
            "lc": "109.890000", "lc_qty": 1000, "lc_amt": "110000", "lc_fee": "110", "lc_tax": "0",
            "round_since_day": 20261030, "ended_lc": null, "ended_qty": 0
        });
        symbol_row
            .as_object_mut()
            .unwrap()
            .extend(figures.as_object().unwrap().clone());
        let text = json!({ "request_id": 6, "result": "ok", "rows": [symbol_row] }).to_string();
        let answer = PositionAdminAnswer::decode(text.as_bytes()).unwrap();
        let row = &answer.rows[0];
        assert_eq!(
            (row.lc.as_deref(), row.lc_qty, row.round_since_day),
            (Some("109.890000"), Some(1000), Some(20261030))
        );
        assert_eq!((row.ended_lc.as_deref(), row.ended_qty), (None, Some(0)));
        assert_eq!(
            (
                row.extra.get("lc_amt"),
                row.extra.get("lc_fee"),
                row.extra.get("avg_cost")
            ),
            (Some(&json!("110000")), Some(&json!("110")), Some(&json!("103.103000")))
        );
        assert!(
            !row.extra.contains_key("lc") && !row.extra.contains_key("round_since_day"),
            "typed fields are not repeated in extra"
        );
        assert_eq!(PositionAdminAnswer::decode(&answer.encode().unwrap()).unwrap(), answer);
        // A flat track whose round ended on the day; and a row of a position service without rounds.
        let flat = json!({ "level": "symbol", "node_key": "S|B0010000001|600519|0", "market": "cna", "ccy": "CNY",
            "lc": null, "lc_qty": 0, "round_since_day": null, "ended_lc": "110.889000", "ended_qty": 1000 });
        let older = json!({ "level": "symbol", "node_key": "S|B0010000001|000001|0", "market": "cna", "ccy": "CNY", "avg_cost": "10.000000" });
        let both = PositionAdminAnswer::decode(
            json!({ "request_id": 7, "result": "ok", "rows": [flat, older] })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let (flat, older) = (&both.rows[0], &both.rows[1]);
        assert_eq!(
            (
                flat.lc.as_deref(),
                flat.round_since_day,
                flat.ended_lc.as_deref(),
                flat.ended_qty
            ),
            (None, None, Some("110.889000"), Some(1000))
        );
        assert_eq!(
            (
                older.lc.as_deref(),
                older.lc_qty,
                older.round_since_day,
                older.ended_lc.as_deref(),
                older.ended_qty
            ),
            (None, None, None, None, None)
        );
        let text = String::from_utf8(both.encode().unwrap()).unwrap();
        assert!(!text.contains("round_since_day"), "absent fields are left out: {text}");

        // A symbol row with its drawdown: typed fields, not repeated in extra.
        let mut dd_row = json!({
            "level": "symbol", "node_key": "S|B0010000001|600519|0", "fund": "B001", "full_account": "B0010000001",
            "market": "cna", "ccy": "CNY", "trading_day": 20261119, "dd_since_day": 20261119, "dd_base": "1429.1",
            "dd_peak": "1429.1", "mdd": "303.03", "mdd_capital": "1000000", "ended_mdd": "6000", "ended_round_pnl": "1429.1"
        });
        dd_row
            .as_object_mut()
            .unwrap()
            .extend(figures.as_object().unwrap().clone());
        let answer = PositionAdminAnswer::decode(
            json!({ "request_id": 8, "result": "ok", "rows": [dd_row] })
                .to_string()
                .as_bytes(),
        )
        .unwrap();
        let row = &answer.rows[0];
        let a = |s: &str| s.parse::<Amount>().unwrap();
        assert_eq!(
            (row.dd_since_day, row.dd_base, row.dd_peak, row.mdd),
            (Some(20261119), Some(a("1429.1")), Some(a("1429.1")), Some(a("303.03")))
        );
        assert_eq!(
            (row.mdd_capital, row.ended_mdd, row.ended_round_pnl),
            (Some(a("1000000")), Some(a("6000")), Some(a("1429.1")))
        );
        assert!([
            "dd_since_day",
            "dd_base",
            "dd_peak",
            "mdd",
            "mdd_capital",
            "ended_mdd",
            "ended_round_pnl"
        ]
        .iter()
        .all(|k| !row.extra.contains_key(*k)));
        assert_eq!(PositionAdminAnswer::decode(&answer.encode().unwrap()).unwrap(), answer);
        let text = String::from_utf8(answer.encode().unwrap()).unwrap();
        assert!(text.contains(r#""dd_since_day":20261119,"dd_base":"1429.1","dd_peak":"1429.1","mdd":"303.03","mdd_capital":"1000000","ended_mdd":"6000","ended_round_pnl":"1429.1""#), "{text}");
        assert!(
            !String::from_utf8(both.encode().unwrap()).unwrap().contains("mdd"),
            "rows without a drawdown leave the fields out"
        );
        assert_eq!(
            (both.rows[1].drawdown_window(), both.rows[1].drawdown_shown()),
            (None, None)
        );

        let down = PositionAdminAnswer::empty(5, AdminResult::Unavailable, "recovering");
        assert_eq!(
            String::from_utf8(down.encode().unwrap()).unwrap(),
            r#"{"request_id":5,"result":"unavailable","detail":"recovering","as_of_us":0,"trading_days":{}}"#
        );
        assert_eq!(PositionAdminAnswer::decode(b""), Err(AdminDecodeError::Empty));
    }
}
