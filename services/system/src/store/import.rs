//! The one-time import of `clients.toml` into an empty store (`[bootstrap] import_clients`).
//!
//! After a load that finds no account at all, kunlun-system reads the file the way dispatch and
//! account read it (its `${...}` secrets come from the environment or `.env`) and writes one
//! write set per fund (at most [`IMPORT_CHUNK`] accounts each): the fund, created when
//! missing (named after its code, its next account number after the highest one imported), the
//! accounts with their status, markets, name, password hash and DMA settings, and one audit row
//! `bootstrap.import_clients`. Passwords of the file stay valid as they are. The accounts reach
//! the trading services with the next publication.
//!
//! A missing or empty file imports nothing; a file that cannot be read is logged and skipped. An
//! import cut short by kunlun-data continues where it stopped (accounts already stored are
//! skipped).

use std::collections::BTreeMap;
use std::path::Path;

use kunlun_common::customer::{AccountStatus, ClientRecord, ClientRepository, FileClientRepository};
use kunlun_common::manager::model::FundStatus;
use serde_json::json;

use super::model::{Account, Fund};
use super::state::Change;
use super::write::{Audit, PrepareFn, Prepared};

/// Most accounts in one write set.
pub const IMPORT_CHUNK: usize = 2_000;

/// The records of `path`, in account order; none when the file does not exist.
pub fn read_clients(path: &Path) -> Result<Vec<ClientRecord>, String> {
    let repo = FileClientRepository::load(path).map_err(|e| e.to_string())?;
    Ok(repo.all().iter().map(|r| (**r).clone()).collect())
}

/// The records grouped by fund, each group cut into write sets of at most [`IMPORT_CHUNK`].
pub fn plan(records: Vec<ClientRecord>) -> Vec<(String, Vec<ClientRecord>)> {
    let mut by_fund: BTreeMap<String, Vec<ClientRecord>> = BTreeMap::new();
    for r in records {
        by_fund
            .entry(r.full_account.fund_str().to_string())
            .or_default()
            .push(r);
    }
    let mut out = Vec::new();
    for (fund, mut recs) in by_fund {
        recs.sort_by_key(|r| r.full_account);
        for chunk in recs.chunks(IMPORT_CHUNK) {
            out.push((fund.clone(), chunk.to_vec()));
        }
    }
    out
}

/// The write of one group: the fund and the accounts not stored yet.
pub fn prepare(code: String, records: Vec<ClientRecord>, source: String) -> PrepareFn {
    Box::new(move |state, w| {
        let now = w.now_us;
        let mut fund = state.fund(&code).cloned().unwrap_or_else(|| Fund {
            code: code.clone(),
            name: code.clone(),
            status: FundStatus::Active,
            next_account_seq: 1,
            risk_defaults: None,
            created_us: now,
            created_by: None,
            updated_us: now,
            version: 1,
        });
        let highest = records
            .iter()
            .map(|r| r.full_account.account_number())
            .max()
            .unwrap_or(0);
        fund.next_account_seq = fund.next_account_seq.max(highest.saturating_add(1));
        let mut changes = vec![Change::Fund(fund)];
        let mut imported = Vec::new();
        for r in records.iter().filter(|r| state.account(&r.full_account).is_none()) {
            let mut markets = r.markets.clone();
            markets.sort();
            markets.dedup();
            imported.push(r.full_account.to_string());
            changes.push(Change::Account(Account {
                full_account: r.full_account,
                fund_code: code.clone(),
                seq: r.full_account.account_number(),
                name: r.name.clone().unwrap_or_default(),
                status: r.status,
                markets,
                password_hash: r.password_hash.clone(),
                must_change_password: false,
                dma: r.dma.as_ref().and_then(|d| serde_json::to_value(d).ok()),
                risk: None,
                created_us: now,
                created_by: None,
                updated_us: now,
                closed_us: (r.status == AccountStatus::Closed).then_some(now),
                version: 1,
            }));
        }
        let result = json!({ "fund": code, "accounts": imported.len() });
        if imported.is_empty() {
            return Ok(Prepared::unchanged(result));
        }
        let audit = Audit::new("bootstrap.import_clients", format!("fund:{code}"))
            .fund(&code)
            .after(json!({ "source": source, "accounts": imported }));
        Ok(Prepared::new(changes, audit, result))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::write::{build_write_set, Caller, WriteCtx};
    use crate::store::State;
    use kunlun_common::market::Market;

    const FILE: &str = r#"
[[client]]
full_account = "A0010000002"
status = "suspended"
markets = ["cna", "fx", "fx"]
name = "Two"
password_hash = "HASH"

[[client]]
full_account = "A0010000001"
markets = ["fx"]

[client.dma]
user_id = "dma01"
api_secret = "00ff"
allowed_ips = ["127.0.0.1"]

[[client]]
full_account = "B0020000007"
status = "closed"
"#;

    #[test]
    fn records_become_funds_and_accounts_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clients.toml");
        assert!(read_clients(&path).unwrap().is_empty(), "no file, nothing to import");
        let hash =
            kunlun_common::customer::hash_password_with("pw-of-two", argon2::Params::new(256, 1, 1, None).unwrap())
                .unwrap();
        std::fs::write(&path, FILE.replace("HASH", &hash)).unwrap();
        let records = read_clients(&path).unwrap();
        let groups = plan(records);
        assert_eq!(
            groups.iter().map(|(b, r)| (b.as_str(), r.len())).collect::<Vec<_>>(),
            [("A001", 2), ("B002", 1)]
        );
        let mut state = State::default();
        let (code, recs) = groups[0].clone();
        let mut ctx = WriteCtx::new(100, 0);
        let p = prepare(code.clone(), recs.clone(), "clients.toml".into())(&state, &mut ctx).unwrap();
        let ws = build_write_set(1, 0, ctx, &p, &Caller::system(), None);
        kunlun_system_schema::check_write_set(&ws).unwrap();
        assert_eq!(ws.upserts["sys_fund"][0]["next_account_seq"], json!(3));
        assert_eq!(ws.upserts["sys_account"].len(), 2);
        assert_eq!(ws.inserts["audit_log"][0]["op"], json!("bootstrap.import_clients"));
        state.apply(&p.changes, ws.seq_to);
        let one = state.account(&"A0010000001".parse().unwrap()).unwrap();
        assert!(one.dma.is_some() && one.password_hash.is_none() && !one.must_change_password);
        let two = state.account(&"A0010000002".parse().unwrap()).unwrap();
        assert_eq!(
            (two.status, two.markets.clone(), two.name.as_str()),
            (AccountStatus::Suspended, vec![Market::Fx, Market::CnA], "Two")
        );
        // Repeated (an import cut short): the stored accounts are skipped.
        let mut ctx = WriteCtx::new(200, ws.seq_to);
        let again = prepare(code, recs, "clients.toml".into())(&state, &mut ctx).unwrap();
        assert!(again.is_unchanged());
        // A closed account keeps its closing time.
        let (code, recs) = groups[1].clone();
        let p = prepare(code, recs, "clients.toml".into())(&state, &mut WriteCtx::new(300, 9)).unwrap();
        let Change::Account(closed) = &p.changes[1] else {
            panic!()
        };
        assert_eq!(closed.closed_us, Some(300));
        std::fs::write(
            &path,
            "[[client]]\nfull_account = \"A0010000001\"\npassword_hash = \"${KUNLUN_TEST_IMPORT_MISSING_VAR}\"\n",
        )
        .unwrap();
        assert!(read_clients(&path).is_err(), "a missing secret is an error");
    }
}
