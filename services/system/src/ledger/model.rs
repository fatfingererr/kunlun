//! The records of the fund banks and the ledger that kunlun-system keeps in memory, and their
//! rows.
//!
//! | Record | Table | Key | Kind |
//! |---|---|---|---|
//! | [`Txn`] (its request) | `ledger_txn` | `txn_uid` | append-only |
//! | [`Txn`] (its state) | `ledger_txn_state` | `txn_uid` | projection |
//! | [`Cash`] | `bank_cash` | `fund_code, ccy` | projection |
//! | [`Batch`] | `bank_lot` | `fund_code, batch_id` | projection |
//! | [`Funding`] | `account_funding` | `full_account, asset_key` | projection |
//!
//! Events, postings and lot movements (`ledger_event`, `ledger_posting`, `ledger_lot`) are written
//! by [`super::post::Post`] and never read back into memory: the projections carry their effect.
//! Decimal columns (cost price, fee, tax) are exact [`Amount`]s in memory and their shortest
//! decimal text in rows.

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::FundingLot;
use kunlun_common::manager::model::{
    Asset, AssetKind, BankCash, BankLot, LedgerTxnRow, TransferKind, TransferState, TransferView, TxnStateRow,
};
use kunlun_common::market::Market;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::system_store::Row;
use serde_json::{json, Value};

/// Transactions.
pub const T_TXN: &str = "ledger_txn";
/// Events.
pub const T_EVENT: &str = "ledger_event";
/// Postings.
pub const T_POSTING: &str = "ledger_posting";
/// Lot movements.
pub const T_LOT: &str = "ledger_lot";
/// Bank cash.
pub const T_CASH: &str = "bank_cash";
/// Bank batches.
pub const T_BATCH: &str = "bank_lot";
/// Net allocations of the accounts.
pub const T_FUNDING: &str = "account_funding";
/// Current state of every transaction.
pub const T_STATE: &str = "ledger_txn_state";

fn obj(v: Value) -> Row {
    match v {
        Value::Object(m) => m,
        _ => Row::new(),
    }
}

fn get<'a>(row: &'a Row, k: &str) -> Option<&'a Value> {
    row.get(k).filter(|v| !v.is_null())
}

fn text(table: &str, row: &Row, k: &str) -> Result<String, String> {
    get(row, k)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("{table}.{k} is missing or of the wrong type"))
}

fn int(table: &str, row: &Row, k: &str) -> Result<i64, String> {
    get(row, k)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("{table}.{k} is missing or of the wrong type"))
}

fn opt_int(row: &Row, k: &str) -> Option<i64> {
    get(row, k).and_then(Value::as_i64)
}

fn decimal(table: &str, row: &Row, k: &str) -> Result<Amount, String> {
    let s = text(table, row, k)?;
    s.parse::<Amount>().map_err(|e| format!("{table}.{k} {s:?}: {e}"))
}

fn ccy(table: &str, row: &Row, k: &str) -> Result<Ccy, String> {
    let s = text(table, row, k)?;
    Ccy::new(&s).map_err(|e| format!("{table}.{k}: {e}"))
}

fn day(table: &str, row: &Row, k: &str) -> Result<u32, String> {
    let v = int(table, row, k)?;
    u32::try_from(v).map_err(|_| format!("{table}.{k} {v} is not a day"))
}

/// The asset of a row: `asset_kind` with `ccy` or `market` and `symbol`.
fn asset_of(table: &str, row: &Row) -> Result<Asset, String> {
    match text(table, row, "asset_kind")?.as_str() {
        "cash" => Ok(Asset::cash(ccy(table, row, "ccy")?)),
        "stock" => {
            let market: Market = serde_json::from_value(Value::String(text(table, row, "market")?))
                .map_err(|e| format!("{table}.market: {e}"))?;
            Ok(Asset::Stock {
                market,
                symbol: text(table, row, "symbol")?,
            })
        }
        other => Err(format!("{table}.asset_kind {other:?} is not cash or stock")),
    }
}

/// Columns of an asset (`asset_kind`, `ccy`, `market`, `symbol`), the absent ones `null`.
pub fn asset_columns(a: &Asset) -> Row {
    match a {
        Asset::Cash { ccy } => {
            obj(json!({ "asset_kind": "cash", "ccy": ccy.as_str(), "market": null, "symbol": null }))
        }
        Asset::Stock { market, symbol } => {
            obj(json!({ "asset_kind": "stock", "ccy": null, "market": market.as_str(), "symbol": symbol }))
        }
    }
}

/// Key of an asset in `account_funding`: `cash:{ccy}` or `stock:{market}:{symbol}`.
pub fn asset_key(a: &Asset) -> String {
    match a {
        Asset::Cash { ccy } => kunlun_system_schema::catalog::asset_key("cash", Some(ccy.as_str()), None, None),
        Asset::Stock { market, symbol } => {
            kunlun_system_schema::catalog::asset_key("stock", None, Some(market.as_str()), Some(symbol))
        }
    }
}

/// Decimal text of an amount (its shortest form).
pub fn dec(a: Amount) -> String {
    a.to_string()
}

/// Cash of one currency in a fund bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cash {
    /// Fund.
    pub fund_code: String,
    /// Currency.
    pub ccy: Ccy,
    /// Free (minor units).
    pub free: i64,
    /// Reserved for pending allocations.
    pub reserved: i64,
    /// Requested back by pending recalls with an amount (not in the bank yet).
    pub recalling: i64,
    /// Last change.
    pub updated_us: i64,
}

impl Cash {
    /// No cash of `ccy` in the bank of `fund`.
    pub fn new(fund: &str, ccy: Ccy) -> Self {
        Self {
            fund_code: fund.to_string(),
            ccy,
            free: 0,
            reserved: 0,
            recalling: 0,
            updated_us: 0,
        }
    }

    /// The `bank_cash` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "fund_code": self.fund_code,
            "ccy": self.ccy.as_str(),
            "free_minor": self.free,
            "reserved_minor": self.reserved,
            "recalling_minor": self.recalling,
            "updated_us": self.updated_us,
        }))
    }

    /// The record of a `bank_cash` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        Ok(Self {
            fund_code: text(T_CASH, row, "fund_code")?,
            ccy: ccy(T_CASH, row, "ccy")?,
            free: int(T_CASH, row, "free_minor")?,
            reserved: int(T_CASH, row, "reserved_minor")?,
            recalling: int(T_CASH, row, "recalling_minor")?,
            updated_us: int(T_CASH, row, "updated_us")?,
        })
    }

    /// As `bank.get` shows it.
    pub fn view(&self) -> BankCash {
        BankCash {
            ccy: self.ccy,
            free_minor: self.free,
            reserved_minor: self.reserved,
            recalling_minor: self.recalling,
        }
    }
}

/// One cost batch of shares in a fund bank: `B-{txn_seq}` for funded shares, `ACQ-{txn_seq}-1`
/// for the shares a recall at a cost basis brought back (at that basis, without fee or tax), and
/// `ACQ-{txn_seq}-{n}` for shares a recall without a cost basis brought back that did not come
/// from the bank.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Batch {
    /// Fund.
    pub fund_code: String,
    /// Batch id.
    pub batch_id: String,
    /// Market (`cna`).
    pub market: Market,
    /// Symbol.
    pub symbol: String,
    /// Free shares.
    pub free: i64,
    /// Shares reserved for pending allocations.
    pub reserved: i64,
    /// Cost price per share.
    pub px: Amount,
    /// Fee of the shares in the batch (free and reserved).
    pub fee: Amount,
    /// Tax of the shares in the batch.
    pub tax: Amount,
    /// Acquisition day (`YYYYMMDD`).
    pub origin_day: u32,
    /// Last change.
    pub updated_us: i64,
}

impl Batch {
    /// The `bank_lot` row.
    pub fn to_row(&self) -> Row {
        obj(json!({
            "fund_code": self.fund_code,
            "batch_id": self.batch_id,
            "market": self.market.as_str(),
            "symbol": self.symbol,
            "free_qty": self.free,
            "reserved_qty": self.reserved,
            "px": dec(self.px),
            "fee": dec(self.fee),
            "tax": dec(self.tax),
            "origin_day": self.origin_day,
            "updated_us": self.updated_us,
        }))
    }

    /// The record of a `bank_lot` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let market: Market = serde_json::from_value(Value::String(text(T_BATCH, row, "market")?))
            .map_err(|e| format!("{T_BATCH}.market: {e}"))?;
        Ok(Self {
            fund_code: text(T_BATCH, row, "fund_code")?,
            batch_id: text(T_BATCH, row, "batch_id")?,
            market,
            symbol: text(T_BATCH, row, "symbol")?,
            free: int(T_BATCH, row, "free_qty")?,
            reserved: int(T_BATCH, row, "reserved_qty")?,
            px: decimal(T_BATCH, row, "px")?,
            fee: decimal(T_BATCH, row, "fee")?,
            tax: decimal(T_BATCH, row, "tax")?,
            origin_day: day(T_BATCH, row, "origin_day")?,
            updated_us: int(T_BATCH, row, "updated_us")?,
        })
    }

    /// The asset of the batch.
    pub fn asset(&self) -> Asset {
        Asset::Stock {
            market: self.market,
            symbol: self.symbol.clone(),
        }
    }

    /// Shares in the batch, free and reserved.
    pub fn total(&self) -> i64 {
        self.free + self.reserved
    }

    /// Order of the batches taken first-in first-out: acquisition day, then the transaction that
    /// created the batch and the lot number within it.
    pub fn fifo_key(&self) -> (u32, u64, u32, String) {
        let mut parts = self
            .batch_id
            .split('-')
            .skip(1)
            .map(|p| p.parse::<u64>().unwrap_or(u64::MAX));
        let seq = parts.next().unwrap_or(u64::MAX);
        let n = parts.next().map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
        (self.origin_day, seq, n, self.batch_id.clone())
    }

    /// As `bank.get` shows it.
    pub fn view(&self) -> BankLot {
        BankLot {
            batch_id: self.batch_id.clone(),
            market: self.market,
            symbol: self.symbol.clone(),
            free_qty: self.free,
            reserved_qty: self.reserved,
            px: dec(self.px),
            fee: dec(self.fee),
            tax: dec(self.tax),
            origin_day: self.origin_day,
        }
    }
}

/// Net amount of one asset allocated to an account (allocations applied minus recalls applied;
/// negative when recalls took back more than was allocated, e.g. a trading gain).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Funding {
    /// Account.
    pub full_account: FullAccount,
    /// Asset.
    pub asset: Asset,
    /// Net cash in minor units (cash).
    pub net_amount_minor: Option<i64>,
    /// Net shares (stock).
    pub net_qty: Option<i64>,
    /// Last change.
    pub updated_us: i64,
}

impl Funding {
    /// Nothing of `asset` allocated to `full`.
    pub fn new(full: FullAccount, asset: Asset) -> Self {
        let cash = asset.kind() == AssetKind::Cash;
        Self {
            full_account: full,
            asset,
            net_amount_minor: cash.then_some(0),
            net_qty: (!cash).then_some(0),
            updated_us: 0,
        }
    }

    /// `cash:{ccy}` or `stock:{market}:{symbol}`.
    pub fn asset_key(&self) -> String {
        asset_key(&self.asset)
    }

    /// The net amount in the asset's unit.
    pub fn net(&self) -> i64 {
        self.net_amount_minor.or(self.net_qty).unwrap_or(0)
    }

    /// Adds `delta` to the net amount.
    pub fn add(&mut self, delta: i64) {
        match self.asset.kind() {
            AssetKind::Cash => self.net_amount_minor = Some(self.net_amount_minor.unwrap_or(0) + delta),
            AssetKind::Stock => self.net_qty = Some(self.net_qty.unwrap_or(0) + delta),
        }
    }

    /// Whether the account still holds some of the asset through allocations.
    pub fn is_open(&self) -> bool {
        self.net() != 0
    }

    /// The `account_funding` row.
    pub fn to_row(&self) -> Row {
        let mut row = asset_columns(&self.asset);
        row.insert("full_account".into(), json!(self.full_account.to_string()));
        row.insert("asset_key".into(), json!(self.asset_key()));
        row.insert("fund_code".into(), json!(self.full_account.fund_str()));
        row.insert("net_amount_minor".into(), json!(self.net_amount_minor));
        row.insert("net_qty".into(), json!(self.net_qty));
        row.insert("updated_us".into(), json!(self.updated_us));
        row
    }

    /// The record of an `account_funding` row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let full: FullAccount = text(T_FUNDING, row, "full_account")?
            .parse()
            .map_err(|e| format!("{T_FUNDING}.full_account: {e}"))?;
        Ok(Self {
            full_account: full,
            asset: asset_of(T_FUNDING, row)?,
            net_amount_minor: opt_int(row, "net_amount_minor"),
            net_qty: opt_int(row, "net_qty"),
            updated_us: opt_int(row, "updated_us").unwrap_or(0),
        })
    }
}

/// One transaction: its request (`ledger_txn`), its current state (`ledger_txn_state`), and what
/// a publication of it needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Txn {
    /// The request, unchanged after it is written.
    pub row: LedgerTxnRow,
    /// Its state.
    pub state: TxnStateRow,
    /// The `reverse` transaction that corrected it.
    pub reversed_by: Option<String>,
    /// First publication that carried it.
    pub first_generation: Option<u64>,
    /// An allocation of shares: the batches reserved for it.
    pub lots: Vec<FundingLot>,
}

impl Txn {
    /// Transaction id.
    pub fn uid(&self) -> &str {
        &self.row.txn_uid
    }

    /// Kind.
    pub fn kind(&self) -> TransferKind {
        self.row.kind
    }

    /// Whether it waits for a publication to be applied.
    pub fn is_pending(&self) -> bool {
        self.state.state == TransferState::Pending
    }

    /// Whether a publication carried it.
    pub fn is_published(&self) -> bool {
        self.state.generation.is_some()
    }

    /// The account of an allocation or a recall.
    pub fn account(&self) -> Option<FullAccount> {
        use kunlun_common::manager::model::Holder;
        match (self.row.kind, self.row.from_holder, self.row.to_holder) {
            (TransferKind::Allocate, _, Holder::Account(a)) | (TransferKind::Recall, Holder::Account(a), _) => Some(a),
            _ => None,
        }
    }

    /// The requested quantity in the asset's unit (`None` for a zeroing request).
    pub fn requested(&self) -> Option<i64> {
        self.row.req_amount_minor.or(self.row.req_qty)
    }

    /// The cost basis of a transfer of shares (`basis_px`); `None` for cash and for a transfer
    /// of shares requested without one, which moves at the cost of its lots.
    pub fn basis(&self) -> Result<Option<Amount>, String> {
        if self.row.asset.kind() != AssetKind::Stock {
            return Ok(None);
        }
        self.row
            .basis_px
            .as_deref()
            .map(|s| s.parse::<Amount>().map_err(|e| format!("{T_TXN}.basis_px {s:?}: {e}")))
            .transpose()
    }

    /// The bank transfer PnL of the transaction once applied (`None` until a transfer of shares
    /// at a cost basis is applied, and for every other transaction).
    pub fn transfer_pnl(&self) -> Option<Amount> {
        self.state
            .transfer_pnl
            .as_deref()
            .and_then(|s| s.parse::<Amount>().ok())
    }

    /// As `transfer.list` and the transfer operations show it.
    pub fn view(&self) -> TransferView {
        TransferView {
            txn: self.row.clone(),
            state: self.state.clone(),
            pending_replay: false,
        }
    }
}

/// Booleans stored as integers (MySQL `SMALLINT`) read back as booleans.
fn bool_column(row: &mut Row, k: &str) {
    if let Some(n) = row.get(k).and_then(Value::as_i64) {
        row.insert(k.to_string(), Value::Bool(n != 0));
    }
}

/// The `ledger_txn` row of `r` (every column; absent optional ones `null`).
pub fn txn_row(r: &LedgerTxnRow) -> Row {
    let mut row = obj(serde_json::to_value(r).unwrap_or(Value::Null));
    for (k, v) in asset_columns(&r.asset) {
        row.insert(k, v);
    }
    row
}

/// The request of a `ledger_txn` row.
pub fn parse_txn(row: &Row) -> Result<LedgerTxnRow, String> {
    let mut row = row.clone();
    bool_column(&mut row, "zeroing");
    row.retain(|_, v| !v.is_null());
    serde_json::from_value(Value::Object(row)).map_err(|e| format!("{T_TXN}: {e}"))
}

/// The `ledger_txn_state` row of `s`.
pub fn state_row(s: &TxnStateRow) -> Row {
    obj(serde_json::to_value(s).unwrap_or(Value::Null))
}

/// The state of a `ledger_txn_state` row.
pub fn parse_state(row: &Row) -> Result<TxnStateRow, String> {
    let mut row = row.clone();
    row.retain(|_, v| !v.is_null());
    serde_json::from_value(Value::Object(row)).map_err(|e| format!("{T_STATE}: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::manager::model::{Holder, PartialPolicy, Role};
    use kunlun_system_schema::{table, RowOp};

    fn txn() -> LedgerTxnRow {
        LedgerTxnRow {
            txn_uid: "01JD0000000000000000000T03".into(),
            txn_seq: 3,
            kind: TransferKind::Fund,
            zeroing: false,
            fund_code: "B001".into(),
            from_holder: Holder::Ext,
            to_holder: Holder::bank("B001").unwrap(),
            asset: Asset::stock("600519"),
            req_amount_minor: None,
            req_qty: Some(3_000_000),
            cost_px: Some("1500".into()),
            cost_fee: Some("0".into()),
            cost_tax: Some("0".into()),
            partial_policy: Some(PartialPolicy::Allow),
            actor_user_id: 1,
            actor_username: "admin".into(),
            actor_role: Role::Admin,
            request_id: "r-1#3".into(),
            reason: "initial bank".into(),
            peer_ip: None,
            session_id: Some(4),
            client_version: None,
            reverses_txn_uid: None,
            write_set_uid: "01JD0000000000000000000W01".into(),
            created_us: 10,
            basis_px: None,
        }
    }

    #[test]
    fn rows_round_trip_and_pass_the_catalog() {
        let t = txn();
        let row = txn_row(&t);
        table(T_TXN).unwrap().check_row(RowOp::Insert, &row).unwrap();
        assert_eq!(parse_txn(&row).unwrap(), t);
        let mut stored = row.clone();
        stored.insert("zeroing".into(), json!(0));
        assert_eq!(parse_txn(&stored).unwrap(), t, "a boolean stored as an integer");
        assert_eq!(
            row["basis_px"],
            Value::Null,
            "every column, the cost basis NULL for a fund"
        );
        let shares = LedgerTxnRow {
            kind: TransferKind::Allocate,
            to_holder: Holder::Account("B0010000001".parse().unwrap()),
            cost_px: None,
            cost_fee: None,
            cost_tax: None,
            basis_px: Some("1499.9975".into()),
            ..txn()
        };
        let row = txn_row(&shares);
        table(T_TXN).unwrap().check_row(RowOp::Insert, &row).unwrap();
        assert_eq!(row["basis_px"], json!("1499.9975"));
        assert_eq!(parse_txn(&row).unwrap(), shares);
        let mut stored = row.clone();
        stored.remove("basis_px");
        assert_eq!(parse_txn(&stored).unwrap().basis_px, None, "a row without the column");
        let s = TxnStateRow {
            txn_uid: t.txn_uid.clone(),
            state: TransferState::Effective,
            applied_amount_minor: None,
            applied_qty: Some(3_000_000),
            cut_amount_minor: None,
            cut_qty: None,
            generation: None,
            last_event_seq: 4,
            updated_us: 10,
            transfer_pnl: None,
        };
        table(T_STATE)
            .unwrap()
            .check_row(RowOp::Upsert, &state_row(&s))
            .unwrap();
        assert_eq!(parse_state(&state_row(&s)).unwrap(), s);
        assert_eq!(state_row(&s)["transfer_pnl"], Value::Null, "every column");
        // The state of an applied transfer of shares at a cost basis keeps its transfer PnL.
        let applied = TxnStateRow {
            transfer_pnl: Some("-355.84".into()),
            ..s.clone()
        };
        table(T_STATE)
            .unwrap()
            .check_row(RowOp::Upsert, &state_row(&applied))
            .unwrap();
        assert_eq!(parse_state(&state_row(&applied)).unwrap(), applied);
        let mut stored = state_row(&applied);
        stored.insert("transfer_pnl".into(), json!("-355.8400000000"));
        let back = Txn {
            row: shares.clone(),
            state: parse_state(&stored).unwrap(),
            reversed_by: None,
            first_generation: None,
            lots: vec![],
        };
        assert_eq!(
            (back.transfer_pnl(), back.basis()),
            (Some("-355.84".parse().unwrap()), Ok(Some("1499.9975".parse().unwrap()))),
            "MySQL's ten places read back"
        );
        let mut stored = state_row(&applied);
        stored.remove("transfer_pnl");
        assert_eq!(
            parse_state(&stored).unwrap().transfer_pnl,
            None,
            "a row without the column"
        );
        let cash = Txn {
            row: LedgerTxnRow {
                asset: Asset::cash(Ccy::CNY),
                basis_px: None,
                ..shares.clone()
            },
            state: s.clone(),
            reversed_by: None,
            first_generation: None,
            lots: vec![],
        };
        assert_eq!((cash.basis(), cash.transfer_pnl()), (Ok(None), None));
        let c = Cash {
            fund_code: "B001".into(),
            ccy: Ccy::CNY,
            free: 800_000_000,
            reserved: 200_000_000,
            recalling: 0,
            updated_us: 3,
        };
        table(T_CASH).unwrap().check_row(RowOp::Upsert, &c.to_row()).unwrap();
        assert_eq!(Cash::from_row(&c.to_row()).unwrap(), c);
        let b = Batch {
            fund_code: "B001".into(),
            batch_id: "ACQ-7-2".into(),
            market: Market::CnA,
            symbol: "600519".into(),
            free: 1_000,
            reserved: 0,
            px: "1520".parse().unwrap(),
            fee: "1520".parse().unwrap(),
            tax: Amount::ZERO,
            origin_day: 20261103,
            updated_us: 9,
        };
        table(T_BATCH).unwrap().check_row(RowOp::Upsert, &b.to_row()).unwrap();
        assert_eq!(Batch::from_row(&b.to_row()).unwrap(), b);
        assert_eq!(b.fifo_key(), (20261103, 7, 2, "ACQ-7-2".to_string()));
        let mut stored = b.to_row();
        stored.insert("px".into(), json!("1520.0000000000"));
        assert_eq!(
            Batch::from_row(&stored).unwrap().px,
            b.px,
            "MySQL's ten decimal places read back"
        );
        let mut f = Funding::new("B0010000001".parse().unwrap(), Asset::cash(Ccy::CNY));
        f.add(200_000_000);
        table(T_FUNDING).unwrap().check_row(RowOp::Upsert, &f.to_row()).unwrap();
        assert_eq!(Funding::from_row(&f.to_row()).unwrap(), f);
        assert_eq!(
            (f.asset_key(), f.net(), f.is_open()),
            ("cash:CNY".to_string(), 200_000_000, true)
        );
        let s = Funding::new("B0010000001".parse().unwrap(), Asset::stock("600519"));
        assert_eq!(
            (s.asset_key(), s.net_qty, s.net_amount_minor),
            ("stock:cna:600519".to_string(), Some(0), None)
        );
    }
}
