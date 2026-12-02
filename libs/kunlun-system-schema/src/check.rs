//! The table-catalog rules of a write set, checked by the data service before it commits one
//! (a broken rule is answered 9203) and available to kunlun-system before it sends one.
//!
//! | Rule | Meaning |
//! |---|---|
//! | Known table | every table is in [`TABLES`](crate::catalog::TABLES); the data service's own tables never are |
//! | Part | append-only tables only in `inserts`; upsert tables only in `upserts`, and in `deletes` when deletable |
//! | Row | [`Table::check_row`](crate::catalog::Table::check_row): known columns, types, formats, allowed values, required columns, exact keys for deletes |
//! | Quantity | a posting carries `delta_minor` for cash and `delta_qty` for stock, never both |
//! | Balance | the postings of one event and one asset add up to 0, and every posting belongs to an event of the same write set |
//! | Lots | every lot movement belongs to a stock posting of the same write set, and the movements of one posting add up to its `delta_qty` |
//!
//! The common message rules (epoch, ULID, sequence range, non-empty rows) are
//! [`WriteSet::validate`]; this module adds what needs the catalog.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::system_store::{Row, TableRows, WriteSet};
use serde_json::Value;

use crate::catalog::{table, RowOp, TableKind};

/// Check the table-catalog rules of `ws` (see the module table).
pub fn check_write_set(ws: &WriteSet) -> Result<(), String> {
    for (op, part) in [
        (RowOp::Insert, &ws.inserts),
        (RowOp::Upsert, &ws.upserts),
        (RowOp::Delete, &ws.deletes),
    ] {
        check_part(op, part)?;
    }
    check_ledger(ws)
}

fn check_part(op: RowOp, part: &TableRows) -> Result<(), String> {
    for (name, rows) in part {
        let Some(t) = table(name) else {
            return Err(format!("table {name} is not in the system store's catalog"));
        };
        let allowed = match op {
            RowOp::Insert => t.kind == TableKind::AppendOnly,
            RowOp::Upsert => t.kind == TableKind::Upsert,
            RowOp::Delete => t.kind == TableKind::Upsert && t.deletable,
        };
        if !allowed {
            return Err(format!(
                "{name} is {} and cannot appear in {}{}",
                t.kind.as_str(),
                op.part(),
                if op == RowOp::Delete && t.kind == TableKind::Upsert {
                    " (its rows are never deleted)"
                } else {
                    ""
                }
            ));
        }
        for (i, row) in rows.iter().enumerate() {
            t.check_row(op, row)
                .map_err(|e| format!("{}.{name}[{i}]: {e}", op.part()))?;
        }
    }
    Ok(())
}

fn text<'a>(row: &'a Row, k: &str) -> Option<&'a str> {
    row.get(k).and_then(Value::as_str)
}

fn int(row: &Row, k: &str) -> Option<i64> {
    row.get(k).and_then(Value::as_i64)
}

/// Identity of the asset of a posting: kind, currency, market, symbol.
type AssetId = (String, String, String, String);

fn asset_of(row: &Row) -> AssetId {
    let s = |k| text(row, k).unwrap_or_default().to_string();
    (s("asset_kind"), s("ccy"), s("market"), s("symbol"))
}

fn rows<'a>(part: &'a TableRows, name: &str) -> &'a [Row] {
    part.get(name).map(Vec::as_slice).unwrap_or_default()
}

/// The quantity, balance and lot rules of the ledger rows of `ws`.
fn check_ledger(ws: &WriteSet) -> Result<(), String> {
    let events: BTreeSet<&str> = rows(&ws.inserts, "ledger_event")
        .iter()
        .filter_map(|r| text(r, "event_uid"))
        .collect();
    let postings = rows(&ws.inserts, "ledger_posting");
    let mut sums: BTreeMap<(&str, AssetId), (i128, i128)> = BTreeMap::new();
    let mut stock_postings: BTreeMap<&str, i64> = BTreeMap::new();
    for (i, p) in postings.iter().enumerate() {
        let uid = text(p, "posting_uid").unwrap_or_default();
        let event = text(p, "event_uid").unwrap_or_default();
        if !events.contains(event) {
            return Err(format!(
                "inserts.ledger_posting[{i}]: event {event} is not in the write set"
            ));
        }
        let (minor, qty) = (int(p, "delta_minor"), int(p, "delta_qty"));
        let asset = asset_of(p);
        match (asset.0.as_str(), minor, qty) {
            ("cash", Some(_), None) => {}
            ("stock", None, Some(q)) => {
                stock_postings.insert(uid, q);
            }
            (kind, _, _) => {
                return Err(format!(
                    "inserts.ledger_posting[{i}]: a {kind} posting carries exactly {}",
                    if kind == "cash" { "delta_minor" } else { "delta_qty" }
                ));
            }
        }
        let e = sums.entry((event, asset)).or_default();
        e.0 += i128::from(minor.unwrap_or(0));
        e.1 += i128::from(qty.unwrap_or(0));
    }
    if let Some(((event, asset), (m, q))) = sums.iter().find(|(_, (m, q))| *m != 0 || *q != 0) {
        return Err(format!(
            "postings of event {event} for {} {}{} do not balance (cash {m}, shares {q})",
            asset.0, asset.1, asset.3
        ));
    }
    let mut lot_sums: BTreeMap<&str, i128> = BTreeMap::new();
    for (i, l) in rows(&ws.inserts, "ledger_lot").iter().enumerate() {
        let posting = text(l, "posting_uid").unwrap_or_default();
        if !stock_postings.contains_key(posting) {
            return Err(format!(
                "inserts.ledger_lot[{i}]: posting {posting} is not a stock posting of the write set"
            ));
        }
        *lot_sums.entry(posting).or_default() += i128::from(int(l, "qty").unwrap_or(0));
    }
    for (posting, sum) in lot_sums {
        let want = stock_postings[posting];
        if sum != i128::from(want) {
            return Err(format!(
                "lot movements of posting {posting} add up to {sum}, its delta_qty is {want}"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::json;

    use super::*;

    fn row(v: Value) -> Row {
        v.as_object().unwrap().clone()
    }

    fn uid(tag: &str) -> String {
        format!("01JD{:0>22}", tag)
    }

    fn event(e: &str, txn: &str) -> Row {
        row(
            json!({"event_uid": uid(e), "event_seq": 1, "txn_uid": uid(txn), "state_from": "requested", "state_to": "pending",
                   "event_kind": "reserved", "source": "manager_app", "write_set_uid": uid("W"), "ts_us": 1}),
        )
    }

    fn posting(
        p: &str,
        e: &str,
        holder: &str,
        bucket: &str,
        asset: Value,
        minor: Option<i64>,
        qty: Option<i64>,
    ) -> Row {
        let mut r = row(
            json!({"posting_uid": uid(p), "posting_seq": 1, "event_uid": uid(e), "txn_uid": uid("T"), "holder": holder,
                   "bucket": bucket, "fund_code": "B001", "ts_us": 1, "delta_minor": minor, "delta_qty": qty}),
        );
        r.extend(asset.as_object().unwrap().clone());
        r
    }

    fn lot(l: &str, p: &str, qty: i64) -> Row {
        row(
            json!({"lot_move_uid": uid(l), "lot_seq": 1, "posting_uid": uid(p), "batch_id": "B-3", "qty": qty, "px": "1500.00",
                   "fee": "0", "tax": "0", "origin_day": 20261030, "ts_us": 1}),
        )
    }

    fn ws(inserts: Vec<(&str, Vec<Row>)>) -> WriteSet {
        WriteSet {
            epoch: 1,
            write_set_uid: uid("W"),
            prev_seq: 0,
            seq_from: 1,
            seq_to: 5,
            inserts: inserts.into_iter().map(|(t, r)| (t.to_string(), r)).collect(),
            upserts: BTreeMap::new(),
            deletes: BTreeMap::new(),
        }
    }

    fn cash() -> Value {
        json!({"asset_kind": "cash", "ccy": "CNY"})
    }

    fn stock() -> Value {
        json!({"asset_kind": "stock", "market": "cna", "symbol": "600519"})
    }

    #[test]
    fn balanced_postings_and_lots_pass() {
        // W3 of the worked example: 500,000 shares reserved, the batch moves free → reserved.
        let w = ws(vec![
            ("ledger_event", vec![event("E5", "T5")]),
            (
                "ledger_posting",
                vec![
                    posting("P9", "E5", "B:B001", "free", stock(), None, Some(-500_000)),
                    posting("P10", "E5", "B:B001", "reserved", stock(), None, Some(500_000)),
                ],
            ),
            ("ledger_lot", vec![lot("M2", "P9", -500_000), lot("M3", "P10", 500_000)]),
        ]);
        check_write_set(&w).unwrap();
        // Cash with two assets in one event, each balanced.
        let usd = json!({"asset_kind": "cash", "ccy": "USD"});
        let w = ws(vec![
            ("ledger_event", vec![event("E1", "T1")]),
            (
                "ledger_posting",
                vec![
                    posting("P1", "E1", "EXT", "ext", cash(), Some(-100), None),
                    posting("P2", "E1", "B:B001", "free", cash(), Some(100), None),
                    posting("P3", "E1", "EXT", "ext", usd.clone(), Some(-7), None),
                    posting("P4", "E1", "B:B001", "free", usd, Some(7), None),
                ],
            ),
        ]);
        check_write_set(&w).unwrap();
    }

    #[test]
    fn broken_ledger_rules_are_refused() {
        let unbalanced = ws(vec![
            ("ledger_event", vec![event("E1", "T1")]),
            (
                "ledger_posting",
                vec![
                    posting("P1", "E1", "EXT", "ext", cash(), Some(-100), None),
                    posting("P2", "E1", "B:B001", "free", cash(), Some(99), None),
                ],
            ),
        ]);
        assert!(check_write_set(&unbalanced).unwrap_err().contains("do not balance"));
        let orphan = ws(vec![(
            "ledger_posting",
            vec![posting("P1", "E9", "EXT", "ext", cash(), Some(0), None)],
        )]);
        assert!(check_write_set(&orphan).unwrap_err().contains("not in the write set"));
        let both = ws(vec![
            ("ledger_event", vec![event("E1", "T1")]),
            (
                "ledger_posting",
                vec![posting("P1", "E1", "EXT", "ext", cash(), Some(0), Some(0))],
            ),
        ]);
        assert!(check_write_set(&both).unwrap_err().contains("exactly delta_minor"));
        let lots_off = ws(vec![
            ("ledger_event", vec![event("E5", "T5")]),
            (
                "ledger_posting",
                vec![
                    posting("P9", "E5", "B:B001", "free", stock(), None, Some(-10)),
                    posting("P10", "E5", "B:B001", "reserved", stock(), None, Some(10)),
                ],
            ),
            ("ledger_lot", vec![lot("M2", "P9", -9)]),
        ]);
        assert!(check_write_set(&lots_off).unwrap_err().contains("add up to -9"));
        let lot_orphan = ws(vec![("ledger_lot", vec![lot("M2", "P9", 1)])]);
        assert!(check_write_set(&lot_orphan)
            .unwrap_err()
            .contains("not a stock posting"));
    }

    #[test]
    fn parts_follow_the_table_kinds() {
        let mut w = ws(vec![]);
        w.upserts.insert(
            "sys_user_fund".into(),
            vec![row(json!({"user_id": 2, "fund_code": "B001", "granted_us": 1}))],
        );
        w.deletes
            .insert("manager_session".into(), vec![row(json!({"token_hash": "ab"}))]);
        check_write_set(&w).unwrap();
        let cases: Vec<(&str, RowOp, Row, &str)> = vec![
            (
                "ledger_txn",
                RowOp::Upsert,
                row(json!({"txn_uid": uid("T")})),
                "append-only and cannot appear in upserts",
            ),
            (
                "sys_account",
                RowOp::Insert,
                row(json!({"full_account": "B0010000001"})),
                "upsert and cannot appear in inserts",
            ),
            (
                "sys_account",
                RowOp::Delete,
                row(json!({"full_account": "B0010000001"})),
                "never deleted",
            ),
            (
                "audit_log",
                RowOp::Delete,
                row(json!({"audit_uid": uid("A")})),
                "append-only",
            ),
            (
                "system_store_head",
                RowOp::Upsert,
                row(json!({"id": 1})),
                "not in the system store's catalog",
            ),
            (
                "sys_widget",
                RowOp::Insert,
                row(json!({"id": 1})),
                "not in the system store's catalog",
            ),
            (
                "sys_fund",
                RowOp::Upsert,
                row(json!({"code": "B001"})),
                "upserts.sys_fund[0]: sys_fund.name is required",
            ),
        ];
        for (t, op, r, want) in cases {
            let mut w = ws(vec![]);
            let part = match op {
                RowOp::Insert => &mut w.inserts,
                RowOp::Upsert => &mut w.upserts,
                RowOp::Delete => &mut w.deletes,
            };
            part.insert(t.into(), vec![r]);
            let err = check_write_set(&w).unwrap_err();
            assert!(err.contains(want), "{t}: {err}");
        }
    }
}
