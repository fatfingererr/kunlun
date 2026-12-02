//! A store without kunlun-data for the ledger tests: every prepared write becomes a write set
//! checked against the table catalog and applied to the state, and every inserted row is kept,
//! so the totals kunlun-data would recompute (`system_digest`) can be derived from them.

use std::collections::BTreeMap;

use kunlun_common::data_query::system::{DigestAnswer, DigestBalance, DigestLot, DigestTxnState, SystemQueryResult};
use kunlun_common::manager::model::{Asset, Bucket, Holder, Role, TransferState};
use kunlun_common::manager::ManagerError;
use kunlun_common::market::Market;
use kunlun_common::position::admin::{PnlFigures, PnlRow};
use kunlun_common::position::{Amount, Ccy, PnlLevel};
use kunlun_common::system_store::{Row, WriteSet};
use kunlun_system_schema::check_write_set;
use serde_json::{json, Value};

use crate::store::write::build_write_set;
use crate::store::{Caller, PrepareFn, State, WriteCtx};

/// The state, the head, and every row written so far.
pub struct World {
    /// The state.
    pub state: State,
    /// Store head.
    pub head: u64,
    /// Inserted rows in write order: table and row.
    pub rows: Vec<(String, Row)>,
    /// The write sets.
    pub sets: Vec<WriteSet>,
}

impl World {
    /// An empty store.
    pub fn new(state: State) -> Self {
        let head = state.head_seq();
        Self {
            state,
            head,
            rows: Vec::new(),
            sets: Vec::new(),
        }
    }

    /// Runs `prepare` at `now_us` by `caller` as one write set; answers its result.
    pub fn run(
        &mut self,
        now_us: i64,
        caller: &Caller,
        request_id: Option<&str>,
        prepare: PrepareFn,
    ) -> Result<Value, ManagerError> {
        let mut ctx = WriteCtx::new(now_us, self.head);
        let p = prepare(&self.state, &mut ctx)?;
        if p.is_unchanged() {
            return Ok(p.result);
        }
        let ws = build_write_set(1, self.head, ctx, &p, caller, request_id);
        ws.validate().unwrap_or_else(|e| panic!("write set: {e}"));
        check_write_set(&ws).unwrap_or_else(|e| panic!("table catalog: {e}"));
        self.state.apply(&p.changes, ws.seq_to);
        self.head = ws.seq_to;
        for (t, rows) in &ws.inserts {
            for r in rows {
                self.rows.push((t.clone(), r.clone()));
            }
        }
        self.sets.push(ws);
        Ok(p.result)
    }

    /// Rows of `table` written so far, in sequence order of their `*_seq` column when it has one.
    pub fn rows(&self, table: &str) -> Vec<&Row> {
        let mut v: Vec<&Row> = self.rows.iter().filter(|(t, _)| t == table).map(|(_, r)| r).collect();
        let seq = match table {
            "ledger_event" => Some("event_seq"),
            "ledger_posting" => Some("posting_seq"),
            "ledger_lot" => Some("lot_seq"),
            "ledger_txn" => Some("txn_seq"),
            _ => None,
        };
        if let Some(k) = seq {
            v.sort_by_key(|r| r[k].as_u64().unwrap_or(0));
        }
        v
    }

    /// Rows of `table` in the newest write set.
    pub fn last(&self, table: &str) -> Vec<Row> {
        self.sets
            .last()
            .and_then(|ws| ws.inserts.get(table))
            .cloned()
            .unwrap_or_default()
    }

    /// What kunlun-data's `system_digest` answers for the rows written.
    pub fn digest(&self) -> DigestAnswer {
        digest_of(&self.rows, self.head)
    }

    /// The `ledger_event` row of the event that applied `uid` (`applied` or `applied_partial`).
    pub fn applied_event(&self, uid: &str) -> Option<&Row> {
        self.rows("ledger_event").into_iter().find(|e| {
            e["txn_uid"] == json!(uid) && matches!(e["event_kind"].as_str(), Some("applied" | "applied_partial"))
        })
    }

    /// The lot movements under the bank's postings of the event that applied `uid`, in order.
    pub fn applied_bank_lots(&self, uid: &str) -> Vec<LotMove> {
        let Some(event) = self.applied_event(uid).and_then(|e| e["event_uid"].as_str()) else {
            return Vec::new();
        };
        let postings: Vec<&str> = self
            .rows("ledger_posting")
            .into_iter()
            .filter(|p| p["event_uid"] == json!(event) && s(p, "holder").starts_with("B:"))
            .filter_map(|p| p["posting_uid"].as_str())
            .collect();
        let amount = |r: &Row, k: &str| s(r, k).parse::<Amount>().unwrap();
        self.rows("ledger_lot")
            .into_iter()
            .filter(|l| postings.contains(&l["posting_uid"].as_str().unwrap_or("")))
            .map(|l| {
                (
                    s(l, "batch_id"),
                    l["qty"].as_i64().unwrap(),
                    amount(l, "px"),
                    amount(l, "fee"),
                    amount(l, "tax"),
                    l["origin_day"].as_u64().unwrap() as u32,
                )
            })
            .collect()
    }
}

/// One lot movement: batch, signed shares, price, fee, tax, origin day.
pub type LotMove = (String, i64, Amount, Amount, Amount, u32);

/// The cost of the shares of `moves` leaving the bank (`out`) or entering it: price × shares
/// plus fee and tax.
pub fn cost_of(moves: &[LotMove], out: bool) -> Amount {
    moves
        .iter()
        .filter(|m| (m.1 < 0) == out)
        .map(|(_, q, px, fee, tax, _)| px.saturating_mul_qty(q.abs()) + *fee + *tax)
        .sum()
}

fn s(r: &Row, k: &str) -> String {
    r.get(k).and_then(Value::as_str).unwrap_or_default().to_string()
}

fn asset_of(r: &Row) -> Asset {
    if s(r, "asset_kind") == "cash" {
        Asset::cash(Ccy::new(&s(r, "ccy")).unwrap())
    } else {
        Asset::Stock {
            market: Market::CnA,
            symbol: s(r, "symbol"),
        }
    }
}

/// Holder, bucket, asset kind and currency or symbol of a posting sum.
type SumKey = (String, String, String, String);

/// The totals of `rows` as kunlun-data computes them: postings per holder, bucket and asset;
/// lot movements per batch, holder and bucket; the state after the newest event of every
/// transaction.
pub fn digest_of(rows: &[(String, Row)], max_seq: u64) -> DigestAnswer {
    let mut balances: BTreeMap<SumKey, (Asset, i64, bool)> = BTreeMap::new();
    let mut postings: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (_, p) in rows.iter().filter(|(t, _)| t == "ledger_posting") {
        let asset = asset_of(p);
        let cash = matches!(asset, Asset::Cash { .. });
        let v = if cash {
            p["delta_minor"].as_i64().unwrap()
        } else {
            p["delta_qty"].as_i64().unwrap()
        };
        let key = (
            s(p, "holder"),
            s(p, "bucket"),
            s(p, "asset_kind"),
            format!("{}{}", s(p, "ccy"), s(p, "symbol")),
        );
        balances.entry(key).or_insert((asset, 0, cash)).1 += v;
        postings.insert(s(p, "posting_uid"), (s(p, "holder"), s(p, "bucket")));
    }
    let mut lots: BTreeMap<(String, String, String), i64> = BTreeMap::new();
    for (_, l) in rows.iter().filter(|(t, _)| t == "ledger_lot") {
        let (h, b) = postings[&s(l, "posting_uid")].clone();
        *lots.entry((s(l, "batch_id"), h, b)).or_default() += l["qty"].as_i64().unwrap();
    }
    let mut states: BTreeMap<String, (u64, String)> = BTreeMap::new();
    for (_, e) in rows.iter().filter(|(t, _)| t == "ledger_event") {
        let seq = e["event_seq"].as_u64().unwrap();
        let entry = states.entry(s(e, "txn_uid")).or_insert((0, String::new()));
        if seq > entry.0 {
            *entry = (seq, s(e, "state_to"));
        }
    }
    let bucket = |b: &str| serde_json::from_value::<Bucket>(json!(b)).unwrap();
    DigestAnswer {
        request_id: 1,
        result: SystemQueryResult::Ok,
        max_seq,
        partial: false,
        balances: balances
            .into_iter()
            .map(|((h, b, _, _), (asset, v, cash))| DigestBalance {
                holder: h.parse::<Holder>().unwrap(),
                bucket: bucket(&b),
                asset,
                sum_minor: cash.then_some(v),
                sum_qty: (!cash).then_some(v),
            })
            .collect(),
        lots: lots
            .into_iter()
            .map(|((batch, h, b), qty)| DigestLot {
                batch_id: batch,
                holder: h.parse().unwrap(),
                bucket: bucket(&b),
                qty,
            })
            .collect(),
        txn_states: states
            .into_iter()
            .map(|(uid, (_, st))| DigestTxnState {
                txn_uid: uid,
                state: serde_json::from_value::<TransferState>(json!(st)).unwrap(),
            })
            .collect(),
        detail: String::new(),
    }
}

/// A `pnl.fund` row of `fund` for (`market`, `ccy`) on trading day `day`, without figures.
pub fn fund_row(fund: &str, market: Market, ccy: Ccy, day: u32) -> PnlRow {
    PnlRow {
        level: PnlLevel::Fund,
        node_key: format!("F|{fund}"),
        fund: Some(fund.into()),
        full_account: None,
        market,
        ccy,
        trading_day: Some(day),
        accounts: Some(1),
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
        extra: serde_json::Map::new(),
    }
}

/// A manager-app user acting.
pub fn caller(id: u64, name: &str, role: Role) -> Caller {
    Caller {
        user_id: Some(id),
        username: name.into(),
        role: Some(role),
        peer_ip: Some("127.0.0.1".into()),
        session_id: Some(id),
        client_version: None,
    }
}

/// The `directory_ack` row of a `funding` acknowledgment of `generation`.
pub fn ack_row(generation: u64, ts_us: i64) -> Row {
    match json!({
        "ack_uid": crate::store::ulid::new_ulid(),
        "generation": generation,
        "consumer": "kunlun-position",
        "view": "funding",
        "status": "applied",
        "digest": "sha256:00",
        "detail": null,
        "ts_us": ts_us,
    }) {
        Value::Object(m) => m,
        _ => Row::new(),
    }
}
