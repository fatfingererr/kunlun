//! Write-ahead log of the engine: `{data_dir}/{YYYYMMDD}/position.wal`.
//!
//! The file uses the shared `cache_wal` framing (append-only mmap, CRC per record, header epoch)
//! with magic `POSWAL01`; the epoch and the directory name are the trading day of
//! `[position] wal_day_market`. Every record is one engine input that changed state, written
//! right after it was applied, so replaying the records in order onto the matching snapshot
//! rebuilds the same state. The `cache_id` of a record is its kind; the payload is JSON
//! (`op` = 1).
//!
//! | cache_id | Record | Content |
//! |---|---|---|
//! | 0x01 | [`ReportRec`] | trading day, (49,56,34) dedup key, reply_seq, and source of a processed report |
//! | 0x02 | [`FillRec`] | a fill with its fee, tax, charge source, and FIFO effect |
//! | 0x03 | [`OrderMetaRec`] | an order status change without a fill |
//! | 0x04 | [`RolloverRec`] | a market moving to its next trading day, with the frozen closes and the frozen price ranges of the day before |
//! | 0x05 | [`MarkOverrideRec`] | the complete set of manual marks after a change |
//! | 0x06 | [`SeedRec`] | opening lots imported from a file |
//! | 0x07 | [`AdjustmentRec`] | a correction of a kept earlier day: a corrected close |
//! | 0x08 | [`ReconcileProgressRec`] | how far reply's FIX log files were read, per UTC date |
//! | 0x09 | [`RecalcRec`] | a track's day rebuilt in ExecID order: its new FIFO revision and the FIFO matches of the day's other fills |
//! | 0x0A | [`ExportCursorRec`] | how far kunlun-data has acknowledged the fills of the WALs and the end-of-day exports |
//! | 0x0B | [`TransferRec`] | a funding transfer of kunlun-system decided: the published transfer, the answer, the trading day and the opening day of lots transferred in, and the FIFO matches of a recall of shares at a cost basis with their revision |
//! | 0x0C | [`TargetRec`] | a change of a client's trading target: set, clear, expiry, or a revision of an expired target's day totals, with its version, the target day, who made it, and the previous target |
//! | 0x0D | [`DrawdownBackfillRec`] | the drawdown backfill of a market from the end-of-day exports: its oldest kept day, the closes of the kept days that had none, the drawdown its tracks carry into that day, and the windows of its accounts, funds, and total before that day's close |
//! | 0x0E | [`DrawdownRebaseRec`] | the drawdown windows measured again with the daily price ranges: the drawdown basis after it, and per market its oldest kept day, the price ranges of its kept days, the drawdown its tracks carry into that day, and the windows of its accounts, funds, and total before that day's close |
//!
//! A fill record carries the FIFO revision of its track's day ([`FillRec::fifo_rev`]), so its
//! matches and those of the recalculation records that follow it form the complete match set of
//! that revision. A recall of shares at a cost basis comes before every fill of its track's day;
//! its matches ([`TransferRec::matches`]) belong to the revision the day had then, and every
//! later rebuild of the day writes them again with the day's other matches. A target record is
//! synced to disk before its change is answered. A drawdown backfill record carries the inputs
//! read from the end-of-day files, and a drawdown rebase record the inputs computed from them and
//! from kunlun-data's bars, so their replay never reads either again. Replay skips unknown
//! kinds; a record whose JSON cannot be decoded stops recovery with an error rather than silently
//! losing state.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

use kunlun_common::account_id::FullAccount;
use kunlun_common::cache_wal::{self, CacheId, CacheWalManager, WalOp};
use kunlun_common::market::{Market, Price};
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy, DrawdownTrack, PositionKey, Qty, SymbolKey, TargetSource, TradeClass};
use serde::{Deserialize, Serialize};
use tracing::warn;

use super::dto::{
    extremes_map, node_dds, node_windows, opt_side_str, price_map, price_str, prices_of, ranges_of, EffectDto, FillDto,
    LotDto, MarkEntryDto, MatchDto, NodeDrawdownDto, OrderEventDto, RangeDto, SymPriceDto,
};
use crate::engine::drawdown::{Closes, DayRange, Extremes, NodeWindows};
pub use crate::export::cursor::ExportCursorRec;
pub use crate::reconcile::fixlog::FileProgress;

/// WAL magic.
pub const WAL_MAGIC: &[u8; 8] = b"POSWAL01";
/// WAL file name inside a daily directory.
pub const WAL_FILE: &str = "position.wal";
/// Payload encoding of every record: JSON.
pub const OP_JSON: WalOp = WalOp(1);

/// Record kinds (`cache_id`).
pub mod kind {
    use kunlun_common::cache_wal::CacheId;

    /// [`super::ReportRec`]
    pub const REPORT: CacheId = CacheId(0x01);
    /// [`super::FillRec`]
    pub const FILL: CacheId = CacheId(0x02);
    /// [`super::OrderMetaRec`]
    pub const ORDER_META: CacheId = CacheId(0x03);
    /// [`super::RolloverRec`]
    pub const ROLLOVER: CacheId = CacheId(0x04);
    /// [`super::MarkOverrideRec`]
    pub const MARK_OVERRIDE: CacheId = CacheId(0x05);
    /// [`super::SeedRec`]
    pub const SEED: CacheId = CacheId(0x06);
    /// [`super::AdjustmentRec`]
    pub const ADJUSTMENT: CacheId = CacheId(0x07);
    /// [`super::ReconcileProgressRec`]
    pub const RECONCILE_PROGRESS: CacheId = CacheId(0x08);
    /// [`super::RecalcRec`]
    pub const RECALC: CacheId = CacheId(0x09);
    /// [`super::ExportCursorRec`]
    pub const EXPORT_CURSOR: CacheId = CacheId(0x0A);
    /// [`super::TransferRec`]
    pub const TRANSFER: CacheId = CacheId(0x0B);
    /// [`super::TargetRec`]
    pub const TARGET: CacheId = CacheId(0x0C);
    /// [`super::DrawdownBackfillRec`]
    pub const DRAWDOWN_BACKFILL: CacheId = CacheId(0x0D);
    /// [`super::DrawdownRebaseRec`]
    pub const DRAWDOWN_REBASE: CacheId = CacheId(0x0E);
}

/// A processed report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportRec {
    /// Trading day of the dedup key.
    pub day: u32,
    /// (49,56,34) dedup key.
    pub dedup_key: u64,
    /// reply_seq of the Ver=11 frame.
    pub reply_seq: u64,
    /// `live` or `fix_log`.
    pub source: String,
    /// The account of the FX fill the report booked; the account's FX report sequence mark
    /// follows the report's reply_seq.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fx_fill: Option<FullAccount>,
}

fn is_zero(v: &u32) -> bool {
    *v == 0
}

/// An applied fill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FillRec {
    /// The fill, with fee, tax, and charge source.
    pub fill: FillDto,
    /// Its FIFO effect when it was applied.
    pub effect: EffectDto,
    /// FIFO revision of the track's day after the fill; its matches belong to this revision.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fifo_rev: u32,
}

/// Matches of one recalculation record at most; a larger day is written as several parts.
pub const RECALC_MATCHES_PER_RECORD: usize = 1_000;

/// One FIFO match of a rebuilt day with the fill that closed the lot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecalcMatchDto {
    /// ExecID of the closing fill (the identity of a close at a basis).
    pub close_exec_id: String,
    /// Order of the closing fill (0 for a close at a basis).
    pub close_order_id: u64,
    /// The match.
    pub matched: MatchDto,
}

/// A track's day rebuilt in ExecID order (record 0x09): its new FIFO revision and the matches of
/// the day's lots taken out at a basis (closing order 0) and of every fill of the day except the
/// one that caused the rebuild (its own fill record carries them). Readers of the matches take
/// the highest revision of a track and day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecalcRec {
    /// Account.
    pub account: kunlun_common::account_id::FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: kunlun_common::position::TradeClass,
    /// Trading day rebuilt.
    pub day: u32,
    /// FIFO revision after the rebuild.
    pub fifo_rev: u32,
    /// `out_of_order` (a fill of the day arrived after a higher ExecID) or `late_fill` (a fill of
    /// an earlier day changed the opening lots).
    pub cause: String,
    /// ExecID of the fill that caused the rebuild.
    pub exec_id: String,
    /// Part of the record, from 1.
    pub part: u32,
    /// Number of parts.
    pub parts: u32,
    /// Matches of this part.
    pub matches: Vec<RecalcMatchDto>,
}

/// A correction of a kept earlier day (record 0x07); `kind` = `close`: the official close of
/// `symbol` on `day` replaces the close frozen at the rollover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdjustmentRec {
    /// `close`.
    pub kind: String,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trading day corrected.
    pub day: u32,
    /// Corrected close.
    #[serde(with = "price_str")]
    pub close: Price,
    /// Time of the correction.
    pub ts_us: i64,
}

/// How far reply's FIX log files were read (record 0x08): the byte offset after the last complete
/// line read, per UTC date directory.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReconcileProgressRec {
    /// Offsets per file.
    pub files: Vec<FileProgress>,
}

/// An order status change without a fill.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OrderMetaRec {
    /// The event.
    pub event: OrderEventDto,
}

/// Close of one symbol frozen at a rollover.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CloseDto {
    /// Symbol.
    pub symbol: String,
    /// Close.
    #[serde(with = "price_str")]
    pub close: Price,
}

/// A market moving to its next trading day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RolloverRec {
    /// Market.
    pub market: Market,
    /// Day before; `None` when the market had no day yet.
    pub from_day: Option<u32>,
    /// Day after.
    pub to_day: u32,
    /// Closes of the market's symbols.
    pub closes: Vec<CloseDto>,
    /// Price ranges of the market's symbols over the day before, frozen with the closes (the
    /// adverse points of its close); absent: none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extremes: Vec<RangeDto>,
    /// Time of the rollover.
    pub ts_us: i64,
}

impl RolloverRec {
    /// The price ranges of the record. An entry without a symbol or whose low is not above zero or
    /// above its high is left out: the rollover itself never fails for it, its symbol takes no
    /// adverse point.
    pub fn extremes(&self) -> Extremes {
        self.extremes
            .iter()
            .filter(|r| !r.symbol.is_empty())
            .filter_map(|r| DayRange::new(r.low, r.high).map(|range| (SymbolKey::new(self.market, &r.symbol), range)))
            .collect()
    }
}

/// The complete set of manual marks.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MarkOverrideRec {
    /// Manual marks.
    pub marks: Vec<MarkEntryDto>,
}

/// One imported opening lot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedLotDto {
    /// Account.
    pub account: kunlun_common::account_id::FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: kunlun_common::position::TradeClass,
    /// Trade currency.
    pub ccy: kunlun_common::position::Ccy,
    /// The lot.
    pub lot: LotDto,
}

/// Opening lots imported from a file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeedRec {
    /// Content hash of the imported file; a file is imported once.
    pub file_hash: String,
    /// File path, for the log.
    pub file: String,
    /// Lots.
    pub lots: Vec<SeedLotDto>,
}

/// A funding transfer of kunlun-system decided (record 0x0B). Replaying it books the same
/// change again: cash in or out, lots `XFER-{txn_uid}-{n}` opened on `open_day` (at the batches'
/// cost, or at the transfer's cost basis without fee or tax), or the lots of a recall taken out
/// first-in first-out (checked against the answer's lots; at their own cost, or at the cost
/// basis with the FIFO matches of `matches`, checked too).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferRec {
    /// The transfer as the publication carried it.
    pub transfer: kunlun_common::directory::FundingTransfer,
    /// Generation of the publication.
    pub generation: u64,
    /// The answer.
    pub result: kunlun_common::directory::TxnResult,
    /// Trading day of the transfer's market when it was applied.
    pub day: u32,
    /// Opening day of lots transferred in (the trading day before `day`).
    pub open_day: u32,
    /// Time it was applied.
    pub ts_us: i64,
    /// FIFO revision of the track's day when a recall of shares at a cost basis took its lots;
    /// the revision `matches` belong to.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub fifo_rev: u32,
    /// FIFO matches of a recall of shares at a cost basis, one per lot taken, oldest first: the
    /// lot's own cost closed at the basis without fee or tax (closing ExecID
    /// `RECALL-{txn_uid}`, closing order 0); empty for every other transfer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub matches: Vec<MatchDto>,
}

/// What a [`TargetRec`] does to its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetChange {
    /// A client set the target (a new one, or one replacing the active target).
    Set,
    /// A client cleared the active target.
    Clear,
    /// The day rollover ended a target of an earlier day.
    Expire,
    /// The day totals of an expired target, corrected after its day ended; the key's version
    /// stays.
    Revise,
}

impl TargetChange {
    /// Text form: `set`, `clear`, `expire`, `revise`.
    pub const fn as_str(self) -> &'static str {
        match self {
            TargetChange::Set => "set",
            TargetChange::Clear => "clear",
            TargetChange::Expire => "expire",
            TargetChange::Revise => "revise",
        }
    }
}

/// Buy and sell totals of a target day, every trade class added up (gross of charges).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetLegs {
    /// Trading day of the totals.
    pub day: u32,
    /// Quantity bought.
    pub buy_qty: Qty,
    /// Notional bought.
    pub buy_amt: Amount,
    /// Quantity sold.
    pub sell_qty: Qty,
    /// Notional sold.
    pub sell_amt: Amount,
}

/// A change of a client's trading target (record 0x0C). Replaying the records of a key in order
/// rebuilds its version, active target, last event, and last expiry; nothing is computed again
/// from the clock.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetRec {
    /// Account.
    pub account: FullAccount,
    /// Market.
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Currency of the amounts.
    pub ccy: Ccy,
    /// Target day (`YYYYMMDD`): of the new target for a set, of the ended target otherwise.
    pub day: u32,
    /// `set`, `clear`, `expire`, or `revise`.
    pub action: TargetChange,
    /// Side of the target after a set; `null` otherwise.
    #[serde(default, with = "opt_side_str")]
    pub side: Option<Side>,
    /// Amount of the target after a set; `null` otherwise.
    #[serde(default)]
    pub amount: Option<Amount>,
    /// Side of the target the change replaced or ended; `null` when there was none.
    #[serde(default, with = "opt_side_str")]
    pub prev_side: Option<Side>,
    /// Amount of the target the change replaced or ended; `null` when there was none.
    #[serde(default)]
    pub prev_amount: Option<Amount>,
    /// Version of the key after the change (a revision keeps the version of its expiry).
    pub rev: u32,
    /// Revision of an expiry's day totals, from 1; 0 for every other change.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub revision: u32,
    /// Version the client saw; `rev − 1` for an expiry and a revision.
    pub base_rev: u32,
    /// Who made the change.
    pub source: TargetSource,
    /// Dispatch session of the client; 0 for the rollover.
    #[serde(default)]
    pub session_id: u64,
    /// `request_id` of the client's `TargetSet`; 0 for the rollover.
    #[serde(default)]
    pub request_id: u32,
    /// Note of the target after a set.
    #[serde(default)]
    pub note: String,
    /// Time of the change (microseconds since the Unix epoch).
    pub ts_us: i64,
    /// Buy and sell totals of the target day, carried by an expiry and a revision.
    #[serde(default)]
    pub legs: Option<TargetLegs>,
}

/// The closes of one kept day that had none, from the summary of its end-of-day export.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackfillClosesDto {
    /// Trading day.
    pub day: u32,
    /// Closes of the day.
    pub closes: Vec<SymPriceDto>,
}

/// The drawdown one track carries into the oldest kept day.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackfillTrackDto {
    /// Account.
    pub account: FullAccount,
    /// Symbol.
    pub symbol: String,
    /// Trade class.
    pub class: TradeClass,
    /// Trade currency.
    pub ccy: Ccy,
    /// The drawdown at the start of the day.
    pub dd: DrawdownTrack,
}

/// The drawdown backfill of one market from its end-of-day exports (record 0x0D,
/// [`crate::engine::backfill`]). Replaying it applies the same inputs again
/// ([`crate::engine::book::Ledger::apply_drawdown_backfill`]).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownBackfillRec {
    /// Market.
    pub market: Market,
    /// Oldest kept day of the market (`K0`).
    pub from_day: u32,
    /// Closes of the kept days that had none.
    pub closes: Vec<BackfillClosesDto>,
    /// Drawdown the tracks start `from_day` with; tracks without drawdown are left out.
    pub tracks: Vec<BackfillTrackDto>,
    /// Windows of the market's accounts, funds, and total before the close of `from_day`.
    pub nodes: Vec<NodeDrawdownDto>,
}

/// Inputs of a drawdown backfill as the ledger takes them: the closes per kept day, the drawdown
/// per track and currency, the node windows.
pub type BackfillInputs = (
    BTreeMap<u32, Closes>,
    BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
    NodeWindows,
);

impl DrawdownBackfillRec {
    /// The record of the backfill of `market` from `from_day` with these inputs.
    pub fn new(
        market: Market,
        from_day: u32,
        closes: &BTreeMap<u32, Closes>,
        tracks: &BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
        nodes: &NodeWindows,
    ) -> Self {
        Self {
            market,
            from_day,
            closes: closes
                .iter()
                .map(|(day, c)| BackfillClosesDto {
                    day: *day,
                    closes: prices_of(c),
                })
                .collect(),
            tracks: tracks
                .iter()
                .map(|((k, ccy), dd)| BackfillTrackDto {
                    account: k.account,
                    symbol: k.sym.symbol.to_string(),
                    class: k.class,
                    ccy: *ccy,
                    dd: *dd,
                })
                .collect(),
            nodes: node_dds(nodes),
        }
    }

    /// The inputs of the record; a symbol that is empty or a node of another market is an error.
    pub fn inputs(&self) -> Result<BackfillInputs, String> {
        let closes = self
            .closes
            .iter()
            .map(|c| Ok((c.day, price_map(self.market, c.closes.clone())?)))
            .collect::<Result<BTreeMap<u32, Closes>, String>>()?;
        let mut tracks = BTreeMap::new();
        for t in &self.tracks {
            if t.symbol.is_empty() {
                return Err("drawdown of a track without a symbol".into());
            }
            tracks.insert(
                (
                    PositionKey::new(t.account, SymbolKey::new(self.market, &t.symbol), t.class),
                    t.ccy,
                ),
                t.dd,
            );
        }
        let nodes = node_windows(self.nodes.clone())?;
        if let Some(((_, m, _), _)) = nodes.iter().find(|((_, m, _), _)| *m != self.market) {
            return Err(format!("a node window of {m} in the backfill of {}", self.market));
        }
        Ok((closes, tracks, nodes))
    }
}

/// The price ranges given to one kept day by a drawdown rebase.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeptRangesDto {
    /// Trading day.
    pub day: u32,
    /// Ranges of the day's symbols.
    pub ranges: Vec<RangeDto>,
}

/// One market of a drawdown rebase: what its windows are measured again from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RebaseMarketDto {
    /// Market.
    pub market: Market,
    /// Oldest kept day of the market (`K0`), or its current day when it keeps none.
    pub from_day: u32,
    /// Price ranges of the kept days from `from_day` on, by day; a kept day not listed keeps its
    /// own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extremes: Vec<KeptRangesDto>,
    /// Drawdown the tracks start `from_day` with, each day's adverse point included; tracks
    /// without drawdown are left out.
    pub tracks: Vec<BackfillTrackDto>,
    /// Windows of the market's accounts, funds, and total before the close of `from_day` (the
    /// current windows when no day is kept).
    pub nodes: Vec<NodeDrawdownDto>,
}

/// Inputs of one market of a drawdown rebase as the ledger takes them: the ranges per kept day,
/// the drawdown per track and currency, the node windows.
pub type RebaseInputs = (
    BTreeMap<u32, Extremes>,
    BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
    NodeWindows,
);

impl RebaseMarketDto {
    /// The rebase of `market` from `from_day` with these inputs.
    pub fn new(
        market: Market,
        from_day: u32,
        extremes: &BTreeMap<u32, Extremes>,
        tracks: &BTreeMap<(PositionKey, Ccy), DrawdownTrack>,
        nodes: &NodeWindows,
    ) -> Self {
        let backfill = DrawdownBackfillRec::new(market, from_day, &BTreeMap::new(), tracks, nodes);
        Self {
            market,
            from_day,
            extremes: extremes
                .iter()
                .map(|(day, e)| KeptRangesDto {
                    day: *day,
                    ranges: ranges_of(e),
                })
                .collect(),
            tracks: backfill.tracks,
            nodes: backfill.nodes,
        }
    }

    /// The inputs; a range that is not one, a symbol that is empty, or a node of another market
    /// is an error.
    pub fn inputs(&self) -> Result<RebaseInputs, String> {
        let extremes = self
            .extremes
            .iter()
            .map(|k| Ok((k.day, extremes_map(self.market, k.ranges.clone())?)))
            .collect::<Result<BTreeMap<u32, Extremes>, String>>()?;
        let backfill = DrawdownBackfillRec {
            market: self.market,
            from_day: self.from_day,
            closes: Vec::new(),
            tracks: self.tracks.clone(),
            nodes: self.nodes.clone(),
        };
        let (_, tracks, nodes) = backfill.inputs()?;
        Ok((extremes, tracks, nodes))
    }
}

/// The drawdown windows measured again with the daily price ranges (record 0x0E,
/// [`crate::engine::rebase`]). Replaying it applies the same inputs again
/// ([`crate::engine::book::Ledger::apply_drawdown_rebase`]) and sets the drawdown basis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrawdownRebaseRec {
    /// Drawdown basis after the record: 0 the closes only, 1 with the daily ranges.
    pub basis: u8,
    /// The markets measured again.
    pub markets: Vec<RebaseMarketDto>,
}

/// One WAL record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WalRecord {
    /// 0x01
    Report(ReportRec),
    /// 0x02
    Fill(Box<FillRec>),
    /// 0x03
    OrderMeta(OrderMetaRec),
    /// 0x04
    Rollover(RolloverRec),
    /// 0x05
    MarkOverride(MarkOverrideRec),
    /// 0x06
    Seed(SeedRec),
    /// 0x07
    Adjustment(AdjustmentRec),
    /// 0x08
    ReconcileProgress(ReconcileProgressRec),
    /// 0x09
    Recalc(Box<RecalcRec>),
    /// 0x0A
    ExportCursor(ExportCursorRec),
    /// 0x0B
    Transfer(Box<TransferRec>),
    /// 0x0C
    Target(Box<TargetRec>),
    /// 0x0D
    DrawdownBackfill(Box<DrawdownBackfillRec>),
    /// 0x0E
    DrawdownRebase(Box<DrawdownRebaseRec>),
}

impl WalRecord {
    /// Record kind.
    pub fn cache_id(&self) -> CacheId {
        match self {
            WalRecord::Report(_) => kind::REPORT,
            WalRecord::Fill(_) => kind::FILL,
            WalRecord::OrderMeta(_) => kind::ORDER_META,
            WalRecord::Rollover(_) => kind::ROLLOVER,
            WalRecord::MarkOverride(_) => kind::MARK_OVERRIDE,
            WalRecord::Seed(_) => kind::SEED,
            WalRecord::Adjustment(_) => kind::ADJUSTMENT,
            WalRecord::ReconcileProgress(_) => kind::RECONCILE_PROGRESS,
            WalRecord::Recalc(_) => kind::RECALC,
            WalRecord::ExportCursor(_) => kind::EXPORT_CURSOR,
            WalRecord::Transfer(_) => kind::TRANSFER,
            WalRecord::Target(_) => kind::TARGET,
            WalRecord::DrawdownBackfill(_) => kind::DRAWDOWN_BACKFILL,
            WalRecord::DrawdownRebase(_) => kind::DRAWDOWN_REBASE,
        }
    }

    /// JSON payload.
    pub fn encode(&self) -> Result<Vec<u8>, String> {
        let r = match self {
            WalRecord::Report(r) => serde_json::to_vec(r),
            WalRecord::Fill(r) => serde_json::to_vec(r),
            WalRecord::OrderMeta(r) => serde_json::to_vec(r),
            WalRecord::Rollover(r) => serde_json::to_vec(r),
            WalRecord::MarkOverride(r) => serde_json::to_vec(r),
            WalRecord::Seed(r) => serde_json::to_vec(r),
            WalRecord::Adjustment(r) => serde_json::to_vec(r),
            WalRecord::ReconcileProgress(r) => serde_json::to_vec(r),
            WalRecord::Recalc(r) => serde_json::to_vec(r),
            WalRecord::ExportCursor(r) => serde_json::to_vec(r),
            WalRecord::Transfer(r) => serde_json::to_vec(r),
            WalRecord::Target(r) => serde_json::to_vec(r),
            WalRecord::DrawdownBackfill(r) => serde_json::to_vec(r),
            WalRecord::DrawdownRebase(r) => serde_json::to_vec(r),
        };
        r.map_err(|e| format!("cannot encode WAL record: {e}"))
    }

    /// Decode a record; `Ok(None)` for an unknown kind.
    pub fn decode(cache_id: CacheId, payload: &[u8]) -> Result<Option<WalRecord>, String> {
        fn json<T: for<'de> Deserialize<'de>>(p: &[u8]) -> Result<T, String> {
            serde_json::from_slice(p).map_err(|e| e.to_string())
        }
        let rec = match cache_id {
            kind::REPORT => WalRecord::Report(json(payload)?),
            kind::FILL => WalRecord::Fill(Box::new(json(payload)?)),
            kind::ORDER_META => WalRecord::OrderMeta(json(payload)?),
            kind::ROLLOVER => WalRecord::Rollover(json(payload)?),
            kind::MARK_OVERRIDE => WalRecord::MarkOverride(json(payload)?),
            kind::SEED => WalRecord::Seed(json(payload)?),
            kind::ADJUSTMENT => WalRecord::Adjustment(json(payload)?),
            kind::RECONCILE_PROGRESS => WalRecord::ReconcileProgress(json(payload)?),
            kind::RECALC => WalRecord::Recalc(Box::new(json(payload)?)),
            kind::EXPORT_CURSOR => WalRecord::ExportCursor(json(payload)?),
            kind::TRANSFER => WalRecord::Transfer(Box::new(json(payload)?)),
            kind::TARGET => WalRecord::Target(Box::new(json(payload)?)),
            kind::DRAWDOWN_BACKFILL => WalRecord::DrawdownBackfill(Box::new(json(payload)?)),
            kind::DRAWDOWN_REBASE => WalRecord::DrawdownRebase(Box::new(json(payload)?)),
            _ => {
                return Ok(None);
            }
        };
        Ok(Some(rec))
    }
}

/// Records of one WAL file.
#[derive(Debug, Default)]
pub struct ReplayedFile {
    /// Decoded records in file order, each with its position among all records of the file.
    pub records: Vec<(u64, WalRecord)>,
    /// Number of valid records in the file, unknown kinds included.
    pub total: u64,
}

/// Read every valid record of the WAL of `day` in `dir`; a missing file is empty. Reading stops
/// at the first framing or CRC error (a torn tail).
pub fn read_file(dir: &Path, day: u32) -> Result<ReplayedFile, String> {
    let path = dir.join(WAL_FILE);
    let (raw, _) =
        cache_wal::replay(&path, WAL_MAGIC, Some(u64::from(day))).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = ReplayedFile {
        records: Vec::with_capacity(raw.len()),
        total: raw.len() as u64,
    };
    for (i, r) in raw.into_iter().enumerate() {
        match WalRecord::decode(r.cache_id, &r.payload) {
            Ok(Some(rec)) => out.records.push((i as u64, rec)),
            Ok(None) => {}
            Err(e) => {
                return Err(format!(
                    "{} record {i} (kind {:#04x}): {e}",
                    path.display(),
                    r.cache_id.raw()
                ));
            }
        }
    }
    Ok(out)
}

/// Write handle of the current daily WAL. Appends come from the engine; flushes may come from
/// another task.
pub struct PositionWal {
    inner: Mutex<WalFile>,
    dirty: AtomicBool,
    records: AtomicU64,
    initial_bytes: usize,
}

struct WalFile {
    mgr: CacheWalManager,
    day: u32,
    dir: PathBuf,
}

impl PositionWal {
    /// Handle of the WAL of `day` in `dir`, which already holds `records` valid records; the
    /// file is created on the first append with `initial_bytes` preallocated.
    pub fn open(dir: &Path, day: u32, records: u64, initial_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(WalFile {
                mgr: CacheWalManager::new(dir.join(WAL_FILE), WAL_MAGIC, u64::from(day))
                    .with_initial_size(initial_bytes),
                day,
                dir: dir.to_path_buf(),
            }),
            dirty: AtomicBool::new(false),
            records: AtomicU64::new(records),
            initial_bytes,
        }
    }

    fn file(&self) -> std::sync::MutexGuard<'_, WalFile> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Append one record at `ts_us`.
    pub fn append(&self, rec: &WalRecord, ts_us: i64) -> Result<(), String> {
        let payload = rec.encode()?;
        let mut f = self.file();
        f.mgr
            .append(rec.cache_id(), OP_JSON, u64::try_from(ts_us).unwrap_or(0), &payload)?;
        self.records.fetch_add(1, Ordering::AcqRel);
        self.dirty.store(true, Ordering::Release);
        Ok(())
    }

    /// Valid records in the current file.
    pub fn records(&self) -> u64 {
        self.records.load(Ordering::Acquire)
    }

    /// Trading day of the current file.
    pub fn day(&self) -> u32 {
        self.file().day
    }

    /// Directory of the current file.
    pub fn dir(&self) -> PathBuf {
        self.file().dir.clone()
    }

    /// Flush to disk when records were appended since the last flush; a failure is logged and the
    /// file stays due for the next flush.
    pub fn fsync_if_dirty(&self) {
        if let Err(e) = self.sync() {
            warn!("position.wal: fsync.failed {e}");
        }
    }

    /// Flush to disk when records were appended since the last flush, and say whether everything
    /// appended so far is on disk; after a failure the file stays due for the next flush. The flag
    /// is tested and the flush made under the file lock (appends set the flag under it too), so
    /// `Ok` never returns while another caller's flush of the same records is still running.
    pub fn sync(&self) -> Result<(), String> {
        let f = self.file();
        if !self.dirty.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        f.mgr.fsync().map_err(|e| {
            self.dirty.store(true, Ordering::Release);
            format!("day={} err=\"{e}\"", f.day)
        })
    }

    /// Flush the current file and continue in the WAL of `day` in `dir`, which starts empty.
    pub fn rotate(&self, dir: &Path, day: u32) {
        let mut f = self.file();
        if let Err(e) = f.mgr.fsync() {
            warn!("position.wal: rotate.fsync.failed day={} err=\"{e}\"", f.day);
        }
        f.mgr.close();
        f.mgr =
            CacheWalManager::new(dir.join(WAL_FILE), WAL_MAGIC, u64::from(day)).with_initial_size(self.initial_bytes);
        f.day = day;
        f.dir = dir.to_path_buf();
        self.records.store(0, Ordering::Release);
        self.dirty.store(false, Ordering::Release);
    }

    /// Flush and release the file.
    pub fn close(&self) {
        let mut f = self.file();
        if let Err(e) = f.mgr.fsync() {
            warn!("position.wal: close.fsync.failed day={} err=\"{e}\"", f.day);
        }
        f.mgr.close();
        self.dirty.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(seq: u64) -> WalRecord {
        WalRecord::Report(ReportRec {
            day: 20261030,
            dedup_key: seq * 7,
            reply_seq: seq,
            source: "live".into(),
            fx_fill: None,
        })
    }

    #[test]
    fn append_read_and_rotate() {
        let dir = tempfile::tempdir().unwrap();
        let d1 = dir.path().join("20261030");
        let wal = PositionWal::open(&d1, 20261030, 0, 64 * 1024);
        assert_eq!(read_file(&d1, 20261030).unwrap().total, 0, "a missing file is empty");
        wal.append(&report(1), 1).unwrap();
        let roll = WalRecord::Rollover(RolloverRec {
            market: Market::CnA,
            from_day: Some(20261030),
            to_day: 20261031,
            closes: vec![CloseDto {
                symbol: "600519".into(),
                close: "1700.00".parse().unwrap(),
            }],
            extremes: Vec::new(),
            ts_us: 2,
        });
        wal.append(&roll, 2).unwrap();
        wal.sync().unwrap();
        wal.sync().unwrap();
        wal.fsync_if_dirty();
        assert_eq!(wal.records(), 2);
        let read = read_file(&d1, 20261030).unwrap();
        assert_eq!(read.total, 2);
        assert_eq!(read.records[0], (0, report(1)));
        assert_eq!(read.records[1], (1, roll));
        assert!(read_file(&d1, 20261031).is_err(), "the epoch must match the day");

        let d2 = dir.path().join("20261031");
        wal.rotate(&d2, 20261031);
        assert_eq!((wal.records(), wal.day()), (0, 20261031));
        wal.append(&report(2), 3).unwrap();
        wal.close();
        assert_eq!(read_file(&d2, 20261031).unwrap().records, vec![(0, report(2))]);
        assert_eq!(
            read_file(&d1, 20261030).unwrap().total,
            2,
            "the earlier file is unchanged"
        );

        // A reopened handle continues after the existing records.
        let again = PositionWal::open(&d2, 20261031, 1, 64 * 1024);
        again.append(&report(3), 4).unwrap();
        again.close();
        let read = read_file(&d2, 20261031).unwrap();
        assert_eq!(read.records.iter().map(|(i, _)| *i).collect::<Vec<_>>(), vec![0, 1]);
    }

    fn target_set() -> TargetRec {
        TargetRec {
            account: "A0010000001".parse().unwrap(),
            market: Market::CnA,
            symbol: "600519".into(),
            ccy: Ccy::CNY,
            day: 20261106,
            action: TargetChange::Set,
            side: Some(Side::Buy),
            amount: Some(Amount::from_units(3_000_000)),
            prev_side: Some(Side::Sell),
            prev_amount: Some(Amount::from_units(500_000)),
            rev: 4,
            revision: 0,
            base_rev: 3,
            source: TargetSource::Client,
            session_id: 7_340_032_000_001,
            request_id: 12,
            note: "分三天建仓".into(),
            ts_us: 1_793_930_112_000_000,
            legs: None,
        }
    }

    #[test]
    fn target_records_have_the_specified_json() {
        let set = WalRecord::Target(Box::new(target_set()));
        assert_eq!(set.cache_id(), kind::TARGET);
        let json: serde_json::Value = serde_json::from_slice(&set.encode().unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "account": "A0010000001", "market": "cna", "symbol": "600519", "ccy": "CNY", "day": 20261106,
                "action": "set", "side": "buy", "amount": "3000000", "prev_side": "sell", "prev_amount": "500000",
                "rev": 4, "base_rev": 3, "source": "client", "session_id": 7_340_032_000_001_u64, "request_id": 12,
                "note": "分三天建仓", "ts_us": 1_793_930_112_000_000_i64, "legs": null
            })
        );
        assert_eq!(
            WalRecord::decode(kind::TARGET, &set.encode().unwrap()).unwrap(),
            Some(set)
        );
        // An expiry carries the day totals; a revision its number.
        let revise = TargetRec {
            action: TargetChange::Revise,
            side: None,
            amount: None,
            rev: 5,
            revision: 1,
            base_rev: 4,
            source: TargetSource::Rollover,
            session_id: 0,
            request_id: 0,
            note: String::new(),
            legs: Some(TargetLegs {
                day: 20261106,
                buy_qty: 1900,
                buy_amt: Amount::from_units(3_243_600),
                sell_qty: 200,
                sell_amt: Amount::from_units(342_400),
            }),
            ..target_set()
        };
        let rec = WalRecord::Target(Box::new(revise));
        let json: serde_json::Value = serde_json::from_slice(&rec.encode().unwrap()).unwrap();
        assert_eq!(
            (
                json["action"].as_str(),
                json["revision"].as_u64(),
                json["side"].is_null()
            ),
            (Some("revise"), Some(1), true)
        );
        assert_eq!(
            json["legs"],
            serde_json::json!({ "day": 20261106, "buy_qty": 1900, "buy_amt": "3243600", "sell_qty": 200, "sell_amt": "342400" })
        );
        assert_eq!(
            WalRecord::decode(kind::TARGET, &rec.encode().unwrap()).unwrap(),
            Some(rec)
        );
        // Missing optional fields read as none; a set's revision is not written.
        let short = br#"{"account":"A0010000001","market":"cna","symbol":"600519","ccy":"CNY","day":20261106,"action":"clear","rev":2,"base_rev":1,"source":"client","ts_us":5}"#;
        let Some(WalRecord::Target(t)) = WalRecord::decode(kind::TARGET, short).unwrap() else {
            panic!("a target record");
        };
        assert_eq!(
            (t.side, t.amount, t.revision, t.legs, t.note.as_str()),
            (None, None, 0, None, "")
        );
        assert!(
            !String::from_utf8(WalRecord::Target(Box::new(target_set())).encode().unwrap())
                .unwrap()
                .contains("revision")
        );
        assert!(WalRecord::decode(kind::TARGET, br#"{"action":"move"}"#).is_err());
        let bad_side = serde_json::to_string(&target_set())
            .unwrap()
            .replace("\"buy\"", "\"long\"");
        assert!(WalRecord::decode(kind::TARGET, bad_side.as_bytes()).is_err());
    }

    #[test]
    fn replay_reads_target_records_and_skips_unknown_kinds() {
        let dir = tempfile::tempdir().unwrap();
        let mut mgr = CacheWalManager::new(dir.path().join(WAL_FILE), WAL_MAGIC, 20261106).with_initial_size(64 * 1024);
        let target = WalRecord::Target(Box::new(target_set()));
        for (id, payload) in [
            (kind::REPORT, report(1).encode().unwrap()),
            (CacheId(0x7F), b"{\"later\":1}".to_vec()),
            (kind::TARGET, target.encode().unwrap()),
        ] {
            mgr.append(id, OP_JSON, 1, &payload).unwrap();
        }
        mgr.fsync().unwrap();
        mgr.close();
        let read = read_file(dir.path(), 20261106).unwrap();
        assert_eq!(read.total, 3, "the unknown record still counts as a record of the file");
        assert_eq!(read.records, vec![(0, report(1)), (2, target)]);
    }

    #[test]
    fn a_recall_at_a_cost_basis_carries_its_matches_and_other_transfers_none() {
        use kunlun_common::directory::{FundingTransfer, TxnOutcome, TxnResult};
        use kunlun_common::manager::model::{Asset, PartialPolicy, TransferKind};

        let transfer = FundingTransfer {
            txn_uid: "01JD00000000000000000000T7".into(),
            txn_seq: 7,
            kind: TransferKind::Recall,
            full_account: "B0010000001".parse().unwrap(),
            asset: Asset::stock("600519"),
            amount_minor: None,
            qty: Some(500),
            zeroing: false,
            partial_policy: PartialPolicy::Allow,
            lots: vec![],
            requested_us: 1,
            first_generation: 8,
            cost_basis: Some("14".into()),
        };
        let result = TxnResult {
            txn_uid: transfer.txn_uid.clone(),
            outcome: TxnOutcome::Applied,
            applied_amount_minor: None,
            applied_qty: Some(500),
            cut_amount_minor: None,
            cut_qty: None,
            reason_code: None,
            lots: vec![],
        };
        let matched = MatchDto {
            open_exec_id: "XFER-01JD00000000000000000000T5-1".into(),
            open_order_id: 0,
            open_order_day: 20261102,
            open_day: 20261102,
            qty: 500,
            open_px: "12".parse().unwrap(),
            close_px: "14".parse().unwrap(),
            open_fee: Amount::ZERO,
            open_tax: Amount::ZERO,
            close_fee: Amount::ZERO,
            close_tax: Amount::ZERO,
            cost: Amount::from_units(6_000),
            realized: Amount::from_units(1_000),
        };
        let rec = TransferRec {
            transfer,
            generation: 8,
            result,
            day: 20261104,
            open_day: 20261103,
            ts_us: 5,
            fifo_rev: 2,
            matches: vec![matched],
        };
        let w = WalRecord::Transfer(Box::new(rec.clone()));
        let json: serde_json::Value = serde_json::from_slice(&w.encode().unwrap()).unwrap();
        assert_eq!(
            (
                json["fifo_rev"].as_u64(),
                json["matches"][0]["close_px"].as_str(),
                json["matches"][0]["realized"].as_str()
            ),
            (Some(2), Some("14"), Some("1000"))
        );
        assert_eq!(
            WalRecord::decode(kind::TRANSFER, &w.encode().unwrap()).unwrap(),
            Some(w)
        );
        // Every other transfer writes neither field, and a record without them reads as none.
        let plain = TransferRec {
            fifo_rev: 0,
            matches: vec![],
            ..rec
        };
        let json = serde_json::to_value(&plain).unwrap();
        assert!(
            json.get("fifo_rev").is_none() && json.get("matches").is_none(),
            "{json}"
        );
        let Some(WalRecord::Transfer(back)) = WalRecord::decode(kind::TRANSFER, json.to_string().as_bytes()).unwrap()
        else {
            panic!("a transfer record");
        };
        assert_eq!(*back, plain);
    }

    #[test]
    fn unknown_kinds_are_skipped_and_bad_json_is_an_error() {
        assert_eq!(WalRecord::decode(CacheId(0x7F), b"{}").unwrap(), None);
        assert!(WalRecord::decode(kind::DRAWDOWN_BACKFILL, b"{}").is_err());
        assert!(WalRecord::decode(kind::TARGET, b"{}").is_err());
        assert!(WalRecord::decode(kind::TRANSFER, b"{}").is_err());
        assert!(WalRecord::decode(kind::RECALC, b"{}").is_err());
        let progress = WalRecord::ReconcileProgress(ReconcileProgressRec {
            files: vec![FileProgress {
                date: 20261030,
                offset: 77,
            }],
        });
        assert_eq!(
            WalRecord::decode(kind::RECONCILE_PROGRESS, &progress.encode().unwrap()).unwrap(),
            Some(progress)
        );
        let adj = WalRecord::Adjustment(AdjustmentRec {
            kind: "close".into(),
            market: Market::CnA,
            symbol: "600519".into(),
            day: 20261029,
            close: "1712.00".parse().unwrap(),
            ts_us: 5,
        });
        assert_eq!(
            WalRecord::decode(kind::ADJUSTMENT, &adj.encode().unwrap()).unwrap(),
            Some(adj)
        );
        let cursor = WalRecord::ExportCursor(ExportCursorRec {
            fills: Some(crate::export::cursor::WalPos {
                day: 20261030,
                offset: 4096,
            }),
            eod: vec![crate::export::cursor::EodCursor {
                market: Market::CnA,
                day: 20261029,
                revision: 1,
            }],
        });
        assert_eq!(cursor.cache_id(), kind::EXPORT_CURSOR);
        assert_eq!(
            WalRecord::decode(kind::EXPORT_CURSOR, &cursor.encode().unwrap()).unwrap(),
            Some(cursor)
        );
        assert!(WalRecord::decode(kind::REPORT, b"{").is_err());
        let r = report(5);
        assert_eq!(WalRecord::decode(r.cache_id(), &r.encode().unwrap()).unwrap(), Some(r));
    }

    #[test]
    fn a_rollover_carries_the_price_ranges_of_its_day() {
        let px = |s: &str| s.parse::<Price>().unwrap();
        let rec = RolloverRec {
            market: Market::CnA,
            from_day: Some(20261120),
            to_day: 20261121,
            closes: vec![CloseDto {
                symbol: "601899".into(),
                close: px("23.73"),
            }],
            extremes: vec![RangeDto {
                symbol: "601899".into(),
                low: px("22.56"),
                high: px("23.91"),
            }],
            ts_us: 3,
        };
        let w = WalRecord::Rollover(rec.clone());
        let json: serde_json::Value = serde_json::from_slice(&w.encode().unwrap()).unwrap();
        assert_eq!(
            json["extremes"],
            serde_json::json!([{ "symbol": "601899", "low": "22.56", "high": "23.91" }])
        );
        assert_eq!(
            WalRecord::decode(kind::ROLLOVER, &w.encode().unwrap()).unwrap(),
            Some(w)
        );
        let want = Extremes::from([(
            SymbolKey::new(Market::CnA, "601899"),
            DayRange {
                low: px("22.56"),
                high: px("23.91"),
            },
        )]);
        assert_eq!(rec.extremes(), want);
        // A record without ranges does not write them, and one written without them reads as none.
        let plain = RolloverRec {
            extremes: Vec::new(),
            ..rec.clone()
        };
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("extremes").is_none(), "{json}");
        let old = br#"{"market":"cna","from_day":20261120,"to_day":20261121,"closes":[{"symbol":"601899","close":"23.73"}],"ts_us":3}"#;
        let Some(WalRecord::Rollover(back)) = WalRecord::decode(kind::ROLLOVER, old).unwrap() else {
            panic!("a rollover record");
        };
        assert_eq!((back.clone(), back.extremes()), (plain, Extremes::new()));
        // An entry that is not a range is left out, the others kept.
        let mut bad = rec;
        bad.extremes.push(RangeDto {
            symbol: "603993".into(),
            low: px("12"),
            high: px("11"),
        });
        bad.extremes.push(RangeDto {
            symbol: String::new(),
            low: px("1"),
            high: px("2"),
        });
        assert_eq!(bad.extremes(), want);
    }

    #[test]
    fn a_drawdown_backfill_carries_its_inputs() {
        use crate::engine::drawdown::DrawdownNode;
        use kunlun_common::position::DrawdownWindow;

        let a = |s: &str| s.parse::<Amount>().unwrap();
        let sym = SymbolKey::new(Market::CnA, "601899");
        let account: FullAccount = "A0010000004".parse().unwrap();
        let closes = BTreeMap::from([
            (20261123, Closes::from([(sym.clone(), "16.95".parse().unwrap())])),
            (20261124, Closes::new()),
        ]);
        let window = DrawdownWindow {
            since_day: 20261112,
            base: Amount::ZERO,
            peak: a("1566.58"),
            mdd: a("169841.21"),
        };
        let tracks = BTreeMap::from([(
            (PositionKey::new(account, sym, TradeClass::Cash), Ccy::CNY),
            DrawdownTrack {
                window: Some(window),
                ended: None,
            },
        )]);
        let nodes = NodeWindows::from([
            (
                (DrawdownNode::Account(account), Market::CnA, Ccy::CNY),
                DrawdownWindow {
                    since_day: 20261105,
                    base: a("595.86"),
                    peak: a("1357.86"),
                    mdd: a("571832.29"),
                },
            ),
            (
                (DrawdownNode::Total, Market::CnA, Ccy::CNY),
                DrawdownWindow::start(20261105, a("595.86")),
            ),
        ]);
        let rec = DrawdownBackfillRec::new(Market::CnA, 20261123, &closes, &tracks, &nodes);
        let w = WalRecord::DrawdownBackfill(Box::new(rec.clone()));
        assert_eq!(w.cache_id(), kind::DRAWDOWN_BACKFILL);
        let json: serde_json::Value = serde_json::from_slice(&w.encode().unwrap()).unwrap();
        assert_eq!(
            json["closes"][0],
            serde_json::json!({ "day": 20261123, "closes": [{ "symbol": "601899", "px": "16.95" }] })
        );
        assert_eq!(
            json["tracks"][0],
            serde_json::json!({ "account": "A0010000004", "symbol": "601899", "class": "cash", "ccy": "CNY",
                "dd": { "window": { "since_day": 20261112, "base": "0", "peak": "1566.58", "mdd": "169841.21" } } })
        );
        assert_eq!(json["nodes"].as_array().map(Vec::len), Some(2));
        assert_eq!(
            WalRecord::decode(kind::DRAWDOWN_BACKFILL, &w.encode().unwrap()).unwrap(),
            Some(w)
        );
        assert_eq!(rec.inputs().unwrap(), (closes, tracks, nodes));
        // A node of another market, or a track without a symbol, is refused.
        let mut other = rec.clone();
        other.nodes[0].market = Market::Fx;
        assert!(other.inputs().is_err());
        let mut empty = rec;
        empty.tracks[0].symbol.clear();
        assert!(empty.inputs().is_err());
    }

    #[test]
    fn a_drawdown_rebase_carries_its_basis_and_inputs() {
        use crate::engine::drawdown::DrawdownNode;
        use kunlun_common::position::DrawdownWindow;

        let a = |s: &str| s.parse::<Amount>().unwrap();
        let px = |s: &str| s.parse::<Price>().unwrap();
        let sym = SymbolKey::new(Market::CnA, "601899");
        let account: FullAccount = "A0010000004".parse().unwrap();
        let extremes = BTreeMap::from([(
            20261124,
            Extremes::from([(
                sym.clone(),
                DayRange {
                    low: px("23.05"),
                    high: px("24.76"),
                },
            )]),
        )]);
        let window = DrawdownWindow {
            since_day: 20261112,
            base: Amount::ZERO,
            peak: a("1566.58"),
            mdd: a("426235.04"),
        };
        let tracks = BTreeMap::from([(
            (PositionKey::new(account, sym, TradeClass::Cash), Ccy::CNY),
            DrawdownTrack {
                window: Some(window),
                ended: None,
            },
        )]);
        let nodes = NodeWindows::from([(
            (DrawdownNode::Account(account), Market::CnA, Ccy::CNY),
            DrawdownWindow {
                since_day: 20261105,
                base: a("595.86"),
                peak: a("1357.86"),
                mdd: a("700000"),
            },
        )]);
        let market = RebaseMarketDto::new(Market::CnA, 20261123, &extremes, &tracks, &nodes);
        let rec = DrawdownRebaseRec {
            basis: 1,
            markets: vec![market.clone()],
        };
        let w = WalRecord::DrawdownRebase(Box::new(rec.clone()));
        assert_eq!(w.cache_id(), kind::DRAWDOWN_REBASE);
        let json: serde_json::Value = serde_json::from_slice(&w.encode().unwrap()).unwrap();
        assert_eq!(json["basis"], 1);
        let m = &json["markets"][0];
        assert_eq!(
            (m["market"].as_str(), m["from_day"].as_u64()),
            (Some("cna"), Some(20261123))
        );
        assert_eq!(
            m["extremes"][0],
            serde_json::json!({ "day": 20261124, "ranges": [{ "symbol": "601899", "low": "23.05", "high": "24.76" }] })
        );
        assert_eq!(m["tracks"][0]["dd"]["window"]["mdd"], "426235.04");
        assert_eq!(m["nodes"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            WalRecord::decode(kind::DRAWDOWN_REBASE, &w.encode().unwrap()).unwrap(),
            Some(w)
        );
        assert_eq!(market.inputs().unwrap(), (extremes, tracks, nodes));
        // Without ranges of kept days the field is not written, and reads back as none.
        let plain = RebaseMarketDto {
            extremes: Vec::new(),
            ..market.clone()
        };
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("extremes").is_none(), "{json}");
        assert_eq!(serde_json::from_value::<RebaseMarketDto>(json).unwrap(), plain);
        // A range that is not one, a track without a symbol, a node of another market: refused.
        let mut bad = market.clone();
        bad.extremes[0].ranges[0].low = px("30");
        assert!(bad.inputs().unwrap_err().contains("range"));
        let mut bad = market.clone();
        bad.tracks[0].symbol.clear();
        assert!(bad.inputs().is_err());
        let mut bad = market;
        bad.nodes[0].market = Market::Fx;
        assert!(bad.inputs().is_err());
        assert!(WalRecord::decode(kind::DRAWDOWN_REBASE, b"{}").is_err());
    }
}
