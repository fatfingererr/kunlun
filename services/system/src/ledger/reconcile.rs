//! The business reconciliation: the projections in memory against the totals kunlun-data
//! recomputes from the append-only ledger tables (K12 `system_digest`).
//!
//! | Digest | Expected from memory |
//! |---|---|
//! | posting sum of `B:{fund}` `free` / `reserved`, cash | `bank_cash.free_minor` / `reserved_minor` |
//! | posting sum of `B:{fund}` `free` / `reserved`, shares of a symbol | the batches' `free_qty` / `reserved_qty` of that symbol |
//! | posting sum of `A:{account}` `net_funded` | `account_funding` |
//! | posting sum of `EXT` `ext` | minus the sum of every bank and account of the asset (the postings of every event balance) |
//! | lot sum of a batch at `B:{fund}` `free` / `reserved` | the batch's `free_qty` / `reserved_qty` |
//! | last state of a transaction | `ledger_txn_state.state` |
//!
//! Lot sums at accounts (the batches an account received, as the ledger saw them) have no
//! projection and are not compared. A sum missing on one side counts as zero.

use std::collections::BTreeMap;

use kunlun_common::data_query::system::DigestAnswer;
use kunlun_common::manager::model::{Asset, Bucket, Holder, TransferState};

use super::book::Ledger;
use super::model::asset_key;

/// Differences between `digest` and `ledger`, at most `limit` of them described.
pub fn compare(digest: &DigestAnswer, ledger: &Ledger, limit: usize) -> Vec<String> {
    let mut expected: BTreeMap<(String, &'static str, String), i64> = BTreeMap::new();
    let mut ext: BTreeMap<String, i64> = BTreeMap::new();
    let mut add = |holder: Holder, bucket: Bucket, asset: &Asset, v: i64, ext: &mut BTreeMap<String, i64>| {
        let k = asset_key(asset);
        *expected
            .entry((holder.to_string(), bname(bucket), k.clone()))
            .or_default() += v;
        *ext.entry(k).or_default() -= v;
    };
    for c in ledger.all_cash() {
        let Ok(w) = Holder::bank(&c.fund_code) else { continue };
        let a = Asset::cash(c.ccy);
        add(w, Bucket::Free, &a, c.free, &mut ext);
        add(w, Bucket::Reserved, &a, c.reserved, &mut ext);
    }
    let mut lots: BTreeMap<(String, String, &'static str), i64> = BTreeMap::new();
    for b in ledger.all_batches() {
        let Ok(w) = Holder::bank(&b.fund_code) else { continue };
        let a = b.asset();
        add(w, Bucket::Free, &a, b.free, &mut ext);
        add(w, Bucket::Reserved, &a, b.reserved, &mut ext);
        lots.insert((b.batch_id.clone(), w.to_string(), bname(Bucket::Free)), b.free);
        lots.insert((b.batch_id.clone(), w.to_string(), bname(Bucket::Reserved)), b.reserved);
    }
    for f in ledger.all_funding() {
        add(
            Holder::Account(f.full_account),
            Bucket::NetFunded,
            &f.asset,
            f.net(),
            &mut ext,
        );
    }
    for (k, v) in ext {
        *expected
            .entry((Holder::Ext.to_string(), bname(Bucket::Ext), k))
            .or_default() += v;
    }

    let mut got: BTreeMap<(String, &'static str, String), i64> = BTreeMap::new();
    for b in &digest.balances {
        let v = b.sum_minor.or(b.sum_qty).unwrap_or(0);
        *got.entry((b.holder.to_string(), bname(b.bucket), asset_key(&b.asset)))
            .or_default() += v;
    }
    let mut out = Vec::new();
    let mut note = |s: String| {
        if out.len() < limit {
            out.push(s);
        }
    };
    let keys: std::collections::BTreeSet<_> = expected.keys().chain(got.keys()).cloned().collect();
    for k in keys {
        let (e, g) = (
            expected.get(&k).copied().unwrap_or(0),
            got.get(&k).copied().unwrap_or(0),
        );
        if e != g {
            note(format!("{} {} {}: kunlun-data {g}, memory {e}", k.0, k.1, k.2));
        }
    }
    let mut got_lots: BTreeMap<(String, String, &'static str), i64> = BTreeMap::new();
    for l in digest.lots.iter().filter(|l| matches!(l.holder, Holder::Bank(_))) {
        *got_lots
            .entry((l.batch_id.clone(), l.holder.to_string(), bname(l.bucket)))
            .or_default() += l.qty;
    }
    let lot_keys: std::collections::BTreeSet<_> = lots.keys().chain(got_lots.keys()).cloned().collect();
    for k in lot_keys {
        let (e, g) = (
            lots.get(&k).copied().unwrap_or(0),
            got_lots.get(&k).copied().unwrap_or(0),
        );
        if e != g {
            note(format!("batch {} at {} {}: kunlun-data {g}, memory {e}", k.0, k.1, k.2));
        }
    }
    let states: BTreeMap<&str, TransferState> = digest
        .txn_states
        .iter()
        .map(|s| (s.txn_uid.as_str(), s.state))
        .collect();
    for t in ledger.txns() {
        match states.get(t.uid()) {
            Some(s) if *s == t.state.state => {}
            Some(s) => note(format!(
                "transaction {}: kunlun-data {s:?}, memory {:?}",
                t.uid(),
                t.state.state
            )),
            None => note(format!(
                "transaction {}: no event at kunlun-data, memory {:?}",
                t.uid(),
                t.state.state
            )),
        }
    }
    for s in &digest.txn_states {
        if ledger.txn(&s.txn_uid).is_none() {
            note(format!(
                "transaction {}: {:?} at kunlun-data, unknown in memory",
                s.txn_uid, s.state
            ));
        }
    }
    out
}

/// Wire name of a bucket.
fn bname(b: Bucket) -> &'static str {
    match b {
        Bucket::Ext => "ext",
        Bucket::Free => "free",
        Bucket::Reserved => "reserved",
        Bucket::NetFunded => "net_funded",
    }
}
