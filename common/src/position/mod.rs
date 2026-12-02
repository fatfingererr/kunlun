//! Position and PnL model shared by the position service and its consumers.
//!
//! Money is a fixed-point integer ([`Amount`], [`AMOUNT_SCALE`] decimal places), so notional,
//! FIFO matching costs, and every aggregate are exact; fees and taxes are kept as two separate
//! components ([`Charges`]) and are always whole multiples of the currency's minor unit
//! ([`ccy_minor_dp`], [`CcyDp`]). Splitting a charge between parts uses [`alloc_floor`]: each part
//! is rounded down to the minor unit and the last part takes the remainder, so the parts always
//! add up to the original exactly.
//!
//! | Module | Contents |
//! |---|---|
//! | [`types`] | [`Amount`], [`Ratio`], [`Charges`], [`ChargeSource`], [`Ccy`], [`CcyDp`], [`TradeClass`], [`MarkKind`], [`MarkPrice`], [`PnlLevel`], and the level keys [`FundId`], [`SymbolKey`], [`PositionKey`], [`OrderKey`], [`OrderRow`] |
//! | [`drawdown`] | Max drawdown and recovery factor of a node's P&L to date: the window [`DrawdownWindow`] and its read [`DrawdownNow`], a position track's [`DrawdownTrack`] with the round that ended ([`DrawdownEnded`]), and the figures a row shows ([`mdd_bp`], [`recovery_centi`], [`DrawdownShown`]) |
//! | [`data`] | K17 payload to kunlun-data: [`PositionBatch`] of fills, FIFO matches, PnL nodes with their drawdown ([`DrawdownRecord`]) and, on total, fund, and account nodes, the summary of their day ([`CashSums`], [`IntradaySum`]), history samples, marks, end-of-day lots, and target events ([`TargetEventRecord`]) |
//! | [`wire`] | Client position queries (query kinds 5–9) and target changes: [`PositionSnapshot`], [`PositionIntraday`], [`PositionCosts`] with the round of a position and its liquidation cost ([`RoundCosts`]), [`PositionDrawdown`] with the drawdown of the round, [`PnlSnapshot`], [`PnlDrawdown`] with the account's drawdown, [`OrderPnlSnapshot`], [`TargetSnapshot`] with its [`TargetSource`], [`CashSnapshot`] and their binary form; the K15 requests [`PositionQuery`] and [`PositionTarget`] from dispatch to kunlun-position |
//! | [`admin`] | K27 PnL, lot and cash queries from kunlun-system for the manager-app: [`PositionAdminQuery`] within a [`FundScope`], answered with a [`PositionAdminAnswer`] |
//!
//! Level keys, from the top of the hierarchy down:
//!
//! | Level | Key |
//! |---|---|
//! | Total | one root per (market, currency) |
//! | Fund | [`FundId`] (the fund code of the [`FullAccount`](crate::account_id::FullAccount)) |
//! | Account | [`FullAccount`](crate::account_id::FullAccount) |
//! | Symbol | [`PositionKey`] = account × [`SymbolKey`] × [`TradeClass`] |
//! | Order | [`OrderRow`]: the carry row (lots opened on earlier trading days) or one [`OrderKey`] |

pub mod admin;
pub mod data;
pub mod drawdown;
pub mod types;
pub mod wire;

pub use admin::{FundScope, PositionAdminAnswer, PositionAdminQuery};
pub use data::{
    CashSums, DrawdownRecord, FillRecord, HistoryRecord, IntradaySum, LotRecord, MarkRecord, MatchRecord, PnlRecord,
    PositionBatch, TargetEventRecord,
};
pub use drawdown::{
    bp_pct_text, centi_text, mdd_bp, recovery_centi, shown_recovery_centi, DrawdownEnded, DrawdownNow, DrawdownShown,
    DrawdownTrack, DrawdownWindow,
};
pub use types::{
    alloc_floor, ccy_minor_dp, fund_id_str, Amount, AmountParseError, Ccy, CcyDp, CcyError, ChargeSource, Charges,
    FundId, MarkKind, MarkPrice, OrderKey, OrderRow, PnlLevel, PositionKey, Qty, Ratio, RatioError, SymbolKey,
    TradeClass, AMOUNT_SCALE,
};
pub use wire::{
    CashSnapshot, IntradayFigures, OrderPnlSnapshot, PnlAmounts, PnlDrawdown, PnlSnapshot, PositionCosts,
    PositionDrawdown, PositionIntraday, PositionQuery, PositionSnapshot, PositionTarget, RoundCosts, TargetSnapshot,
    TargetSource,
};
