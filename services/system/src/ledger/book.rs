//! The ledger state in memory: every transaction with its state, the bank cash and batches of
//! every fund, the net allocations of every account, and the newest event number.
//!
//! The store actor changes it only with the [`LedgerDelta`] of a confirmed write set, so it
//! always equals what kunlun-data holds (`ledger_txn`, `ledger_txn_state`, `bank_cash`,
//! `bank_lot`, `account_funding`).

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{Asset, BankView, LedgerTxnRow, TxnStateRow};
use kunlun_common::position::Ccy;
use kunlun_common::system_store::TableRows;

use super::model::{asset_key, state_row, Batch, Cash, Funding, Txn, T_BATCH, T_CASH, T_FUNDING, T_STATE};

/// The projection changes of one write set, applied once it is confirmed. The new transactions'
/// `ledger_txn` rows and every event, posting and lot movement travel in the write set's inserts.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LedgerDelta {
    /// Transactions created or changed, whole.
    pub txns: Vec<Txn>,
    /// Bank cash changed.
    pub cash: Vec<Cash>,
    /// Bank batches changed.
    pub batches: Vec<Batch>,
    /// Net allocations changed.
    pub funding: Vec<Funding>,
    /// Newest event number written.
    pub hwm: u64,
}

impl LedgerDelta {
    /// Whether nothing changes.
    pub fn is_empty(&self) -> bool {
        self.txns.is_empty() && self.cash.is_empty() && self.batches.is_empty() && self.funding.is_empty()
    }

    /// Adds the projection rows (whole upserts) to `upserts`.
    pub fn add_rows(&self, upserts: &mut TableRows) {
        for t in &self.txns {
            upserts
                .entry(T_STATE.to_string())
                .or_default()
                .push(state_row(&t.state));
        }
        for c in &self.cash {
            upserts.entry(T_CASH.to_string()).or_default().push(c.to_row());
        }
        for b in &self.batches {
            upserts.entry(T_BATCH.to_string()).or_default().push(b.to_row());
        }
        for f in &self.funding {
            upserts.entry(T_FUNDING.to_string()).or_default().push(f.to_row());
        }
    }
}

/// The ledger state.
#[derive(Debug, Clone, Default)]
pub struct Ledger {
    txns: BTreeMap<String, Txn>,
    by_seq: BTreeMap<u64, String>,
    cash: BTreeMap<(String, Ccy), Cash>,
    batches: BTreeMap<(String, String), Batch>,
    funding: BTreeMap<(FullAccount, String), Funding>,
    hwm: u64,
}

impl Ledger {
    /// The state of loaded rows: the requests and states of the transactions (with what the
    /// pending ones need for a publication), the banks and the net allocations.
    pub fn from_parts(txns: Vec<Txn>, cash: Vec<Cash>, batches: Vec<Batch>, funding: Vec<Funding>) -> Self {
        let mut l = Self::default();
        for t in txns {
            l.put_txn(t);
        }
        for c in cash {
            l.cash.insert((c.fund_code.clone(), c.ccy), c);
        }
        for b in batches {
            l.batches.insert((b.fund_code.clone(), b.batch_id.clone()), b);
        }
        for f in funding {
            l.funding.insert((f.full_account, f.asset_key()), f);
        }
        l
    }

    /// Transactions of loaded `ledger_txn` and `ledger_txn_state` rows; a transaction a `reverse`
    /// corrected knows it.
    pub fn txns_of(rows: Vec<LedgerTxnRow>, states: Vec<TxnStateRow>) -> Result<Vec<Txn>, String> {
        let mut states: BTreeMap<String, TxnStateRow> = states.into_iter().map(|s| (s.txn_uid.clone(), s)).collect();
        let reversed: BTreeMap<String, String> = rows
            .iter()
            .filter_map(|r| r.reverses_txn_uid.clone().map(|o| (o, r.txn_uid.clone())))
            .collect();
        rows.into_iter()
            .map(|row| {
                let state = states
                    .remove(&row.txn_uid)
                    .ok_or_else(|| format!("transaction {} has no ledger_txn_state row", row.txn_uid))?;
                let reversed_by = reversed.get(&row.txn_uid).cloned();
                Ok(Txn {
                    row,
                    state,
                    reversed_by,
                    first_generation: None,
                    lots: Vec::new(),
                })
            })
            .collect()
    }

    fn put_txn(&mut self, t: Txn) {
        self.hwm = self.hwm.max(t.state.last_event_seq);
        self.by_seq.insert(t.row.txn_seq, t.row.txn_uid.clone());
        self.txns.insert(t.row.txn_uid.clone(), t);
    }

    /// Applies the projection changes of a confirmed write set.
    pub fn apply(&mut self, d: &LedgerDelta) {
        for t in &d.txns {
            self.put_txn(t.clone());
        }
        for c in &d.cash {
            self.cash.insert((c.fund_code.clone(), c.ccy), c.clone());
        }
        for b in &d.batches {
            self.batches
                .insert((b.fund_code.clone(), b.batch_id.clone()), b.clone());
        }
        for f in &d.funding {
            self.funding.insert((f.full_account, f.asset_key()), f.clone());
        }
        self.hwm = self.hwm.max(d.hwm);
    }

    /// Newest event number (`ledger_hwm` of a publication).
    pub fn hwm(&self) -> u64 {
        self.hwm
    }

    /// The number the next transaction gets (consecutive, from 1).
    pub fn next_txn_seq(&self) -> u64 {
        self.by_seq.keys().next_back().map_or(1, |s| s + 1)
    }

    /// Transaction by id.
    pub fn txn(&self, uid: &str) -> Option<&Txn> {
        self.txns.get(uid)
    }

    /// Every transaction, by number.
    pub fn txns(&self) -> impl DoubleEndedIterator<Item = &Txn> {
        self.by_seq.values().filter_map(|u| self.txns.get(u))
    }

    /// Transactions waiting for a publication to be applied, by number.
    pub fn pending(&self) -> impl Iterator<Item = &Txn> {
        self.txns().filter(|t| t.is_pending())
    }

    /// Cash of `ccy` in the bank of `fund`.
    pub fn cash(&self, fund: &str, ccy: Ccy) -> Option<&Cash> {
        self.cash.get(&(fund.to_string(), ccy))
    }

    /// Every bank's cash, by fund and currency.
    pub fn all_cash(&self) -> impl Iterator<Item = &Cash> {
        self.cash.values()
    }

    /// Batch `batch_id` of the bank of `fund`.
    pub fn batch(&self, fund: &str, batch_id: &str) -> Option<&Batch> {
        self.batches.get(&(fund.to_string(), batch_id.to_string()))
    }

    /// Every bank's batches, by fund and batch id.
    pub fn all_batches(&self) -> impl Iterator<Item = &Batch> {
        self.batches.values()
    }

    /// Batches of `symbol` in the bank of `fund`, first-in first-out.
    pub fn batches_fifo(&self, fund: &str, symbol: &str) -> Vec<&Batch> {
        let mut v: Vec<&Batch> = self
            .batches
            .range((fund.to_string(), String::new())..)
            .take_while(|((b, _), _)| b == fund)
            .map(|(_, x)| x)
            .filter(|x| x.symbol == symbol)
            .collect();
        v.sort_by_key(|b| b.fifo_key());
        v
    }

    /// Net allocation of `asset` to `full`.
    pub fn funding(&self, full: &FullAccount, asset: &Asset) -> Option<&Funding> {
        self.funding.get(&(*full, asset_key(asset)))
    }

    /// Every net allocation, by account and asset.
    pub fn all_funding(&self) -> impl Iterator<Item = &Funding> {
        self.funding.values()
    }

    /// Net allocations of `full`.
    pub fn funding_of(&self, full: &FullAccount) -> Vec<&Funding> {
        self.funding
            .range((*full, String::new())..)
            .take_while(|((a, _), _)| a == full)
            .map(|(_, f)| f)
            .collect()
    }

    /// The bank of `fund` as `bank.get` shows it: cash per currency, batches with shares
    /// first-in first-out per symbol.
    pub fn bank_view(&self, fund: &str, head_seq: u64) -> BankView {
        let cash = self
            .cash
            .range((fund.to_string(), Ccy([0; 3]))..)
            .take_while(|((b, _), _)| b == fund)
            .map(|(_, c)| c.view())
            .collect();
        let mut lots: Vec<&Batch> = self
            .batches
            .range((fund.to_string(), String::new())..)
            .take_while(|((b, _), _)| b == fund)
            .map(|(_, x)| x)
            .filter(|x| x.total() != 0)
            .collect();
        lots.sort_by(|a, b| a.symbol.cmp(&b.symbol).then_with(|| a.fifo_key().cmp(&b.fifo_key())));
        BankView {
            fund_code: fund.to_string(),
            cash,
            lots: lots.into_iter().map(Batch::view).collect(),
            head_seq,
        }
    }
}
