//! Cash and transfers of the accounts: what kunlun-system's fund banks allocated to each
//! account and took back, and the cash the account's trades moved.
//!
//! | Part | Content |
//! |---|---|
//! | cash per (account, currency) | `transfers` (cash allocated minus cash recalled) and `flows` (A-share fills: sells minus buys, fee and tax; full settlement) |
//! | answers | the result of every funding transfer applied, by `txn_uid`: a transfer is decided once, and every later publication carrying it gets the same answer |
//! | transferred lots | the batch of the fund bank each lot `XFER-{txn_uid}-{n}` came from, so a recall of those shares names it |
//!
//! Cash of an account in a currency is `transfers + flows + realized` where `realized` is the
//! realized PnL (net of charges) of its FX books in that currency: A-shares settle in full, FX is
//! traded on margin (MVP) and only realized PnL moves the cash. What can be recalled:
//!
//! | Asset | Recallable |
//! |---|---|
//! | cash | `max(0, cash − open A-share buys × limit price − max(0, −unrealized FX PnL))` |
//! | shares | `max(0, long position of the cash class − open sell orders)` |
//!
//! The book is part of the engine's state: its changes are WAL records (`Transfer`, and the fills
//! themselves) and it is in every snapshot.

use std::collections::BTreeMap;

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::TxnResult;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use serde::{Deserialize, Serialize};

use crate::engine::Fill;

/// Cash of one account in one currency.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashEntry {
    /// Cash allocated minus cash recalled.
    pub transfers: Amount,
    /// Cash moved by A-share fills (sells minus buys, minus fee and tax).
    pub flows: Amount,
}

/// One account's cash in a snapshot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CashDto {
    /// Account.
    pub account: FullAccount,
    /// Currency.
    pub ccy: Ccy,
    /// Cash allocated minus cash recalled.
    pub transfers: Amount,
    /// Cash moved by A-share fills.
    pub flows: Amount,
}

/// The funding book in a snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FundingDto {
    /// Cash.
    #[serde(default)]
    pub cash: Vec<CashDto>,
    /// Answers by transaction.
    #[serde(default)]
    pub results: Vec<TxnResult>,
    /// Batch of each transferred lot: (`XFER-…` ExecID, batch id).
    #[serde(default)]
    pub xfer: Vec<(String, String)>,
}

/// The funding book.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FundingBook {
    cash: BTreeMap<(FullAccount, Ccy), CashEntry>,
    results: BTreeMap<String, TxnResult>,
    xfer: BTreeMap<String, String>,
}

/// Whether fills of `market` settle in cash at once (A-shares) rather than on margin (FX).
pub const fn cash_settled(market: Market) -> bool {
    matches!(market, Market::CnA)
}

impl FundingBook {
    /// The book of a snapshot.
    pub fn restore(d: FundingDto) -> Self {
        Self {
            cash: d
                .cash
                .into_iter()
                .map(|c| {
                    (
                        (c.account, c.ccy),
                        CashEntry {
                            transfers: c.transfers,
                            flows: c.flows,
                        },
                    )
                })
                .collect(),
            results: d.results.into_iter().map(|r| (r.txn_uid.clone(), r)).collect(),
            xfer: d.xfer.into_iter().collect(),
        }
    }

    /// The book for a snapshot.
    pub fn dto(&self) -> FundingDto {
        FundingDto {
            cash: self
                .cash
                .iter()
                .map(|((a, c), e)| CashDto {
                    account: *a,
                    ccy: *c,
                    transfers: e.transfers,
                    flows: e.flows,
                })
                .collect(),
            results: self.results.values().cloned().collect(),
            xfer: self.xfer.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
        }
    }

    /// Books the cash of a fill of a cash-settled market.
    pub fn on_fill(&mut self, fill: &Fill) {
        if !cash_settled(fill.key.market()) {
            return;
        }
        let gross = match fill.side {
            Side::Buy => -fill.amount,
            Side::Sell => fill.amount,
        };
        self.cash.entry((fill.key.account, fill.ccy)).or_default().flows += gross - fill.ch.fee - fill.ch.tax;
    }

    /// Adds `amount` (negative for a recall) to the transferred cash of `account` in `ccy`.
    pub fn add_transfer(&mut self, account: FullAccount, ccy: Ccy, amount: Amount) {
        self.cash.entry((account, ccy)).or_default().transfers += amount;
    }

    /// Cash of `account` in `ccy` from transfers and cash-settled fills.
    pub fn entry(&self, account: &FullAccount, ccy: Ccy) -> CashEntry {
        self.cash.get(&(*account, ccy)).copied().unwrap_or_default()
    }

    /// Every account and currency with cash.
    pub fn entries(&self) -> impl Iterator<Item = (&(FullAccount, Ccy), &CashEntry)> {
        self.cash.iter()
    }

    /// Net cash allocations (`transfers`) of `account` in `ccy`: the account's deposits, the
    /// denominator of its max drawdown percentage; `None` without a cash record.
    pub fn transfers(&self, account: &FullAccount, ccy: Ccy) -> Option<Amount> {
        self.cash.get(&(*account, ccy)).map(|e| e.transfers)
    }

    /// Sum of the net cash allocations in `ccy` of the accounts `accept` selects (the deposits of a
    /// fund or of the whole book); `None` when none of them has a cash record in `ccy`.
    pub fn transfers_of(&self, accept: impl Fn(&FullAccount) -> bool, ccy: Ccy) -> Option<Amount> {
        self.sum_of(accept, ccy).map(|e| e.transfers)
    }

    /// Sums of the cash records in `ccy` of the accounts `accept` selects: their `transfers` and
    /// their `flows`; `None` when none of them has a cash record in `ccy`.
    pub fn sum_of(&self, accept: impl Fn(&FullAccount) -> bool, ccy: Ccy) -> Option<CashEntry> {
        self.cash
            .iter()
            .filter(|((a, c), _)| *c == ccy && accept(a))
            .map(|(_, e)| *e)
            .reduce(|x, y| CashEntry {
                transfers: x.transfers + y.transfers,
                flows: x.flows + y.flows,
            })
    }

    /// The answer about `txn_uid`, if it was decided.
    pub fn result(&self, txn_uid: &str) -> Option<&TxnResult> {
        self.results.get(txn_uid)
    }

    /// Records the answer about a transaction.
    pub fn record(&mut self, r: TxnResult) {
        self.results.insert(r.txn_uid.clone(), r);
    }

    /// Transactions answered.
    pub fn answered(&self) -> usize {
        self.results.len()
    }

    /// Notes the bank batch of a transferred lot.
    pub fn note_xfer(&mut self, exec_id: String, batch_id: String) {
        self.xfer.insert(exec_id, batch_id);
    }

    /// The bank batch a lot came from, when it was transferred in.
    pub fn batch_of(&self, exec_id: &str) -> Option<&String> {
        self.xfer.get(exec_id)
    }
}

/// `amount` minor units of a currency with `dp` decimal places.
pub fn from_minor(minor: i64, dp: u8) -> Amount {
    Amount::unit(dp).saturating_mul_qty(minor)
}

/// Whole minor units (rounded down) of `amount` in a currency with `dp` decimal places; 0 for
/// a negative amount.
pub fn to_minor(amount: Amount, dp: u8) -> i64 {
    if !amount.is_positive() {
        return 0;
    }
    let unit = Amount::unit(dp).0;
    i64::try_from(amount.floor_to(dp).0 / unit).unwrap_or(i64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minor_units_convert_both_ways() {
        assert_eq!(from_minor(200_000_000, 2), Amount::from_units(2_000_000));
        assert_eq!(to_minor(Amount::from_units(2_026_155), 2), 202_615_500);
        assert_eq!(to_minor("0.019".parse().unwrap(), 2), 1);
        assert_eq!(to_minor(Amount::from_units(-1), 2), 0);
        let mut b = FundingBook::default();
        let a: FullAccount = "B0010000001".parse().unwrap();
        b.add_transfer(a, Ccy::CNY, from_minor(200_000_000, 2));
        b.record(TxnResult {
            txn_uid: "01JD00000000000000000000T4".into(),
            outcome: kunlun_common::directory::TxnOutcome::Applied,
            applied_amount_minor: Some(1),
            applied_qty: None,
            cut_amount_minor: None,
            cut_qty: None,
            reason_code: None,
            lots: vec![],
        });
        b.note_xfer("XFER-1-1".into(), "B-3".into());
        let again = FundingBook::restore(serde_json::from_str(&serde_json::to_string(&b.dto()).unwrap()).unwrap());
        assert_eq!(again, b);
    }

    #[test]
    fn deposits_of_accounts_funds_and_the_book() {
        let mut b = FundingBook::default();
        let (a1, a2, other): (FullAccount, FullAccount, FullAccount) = (
            "B0010000001".parse().unwrap(),
            "B0010000002".parse().unwrap(),
            "C0020000001".parse().unwrap(),
        );
        assert_eq!(b.transfers(&a1, Ccy::CNY), None, "no cash record");
        b.add_transfer(a1, Ccy::CNY, Amount::from_units(1_000_000));
        b.add_transfer(a1, Ccy::CNY, Amount::from_units(-200_000));
        b.add_transfer(other, Ccy::CNY, Amount::from_units(500_000));
        b.add_transfer(a1, Ccy::USD, Amount::from_units(7));
        assert_eq!(b.transfers(&a1, Ccy::CNY), Some(Amount::from_units(800_000)));
        assert_eq!(b.transfers(&a2, Ccy::CNY), None);
        let fund = |a: &FullAccount| a.fund == *b"B001";
        assert_eq!(b.transfers_of(fund, Ccy::CNY), Some(Amount::from_units(800_000)));
        assert_eq!(b.transfers_of(|_| true, Ccy::CNY), Some(Amount::from_units(1_300_000)));
        assert_eq!(b.transfers_of(|_| true, Ccy::JPY), None);
        // A cash-settled fill makes a cash record without deposits.
        b.cash.entry((a2, Ccy::CNY)).or_default().flows = Amount::from_units(-10);
        assert_eq!(b.transfers(&a2, Ccy::CNY), Some(Amount::ZERO));
        assert_eq!(b.transfers_of(fund, Ccy::CNY), Some(Amount::from_units(800_000)));
        // The cash records of a set of accounts add up per currency.
        b.cash.entry((a1, Ccy::CNY)).or_default().flows = Amount::from_units(-300_000);
        let fund_cash = CashEntry {
            transfers: Amount::from_units(800_000),
            flows: Amount::from_units(-300_010),
        };
        assert_eq!(b.sum_of(fund, Ccy::CNY), Some(fund_cash));
        assert_eq!(
            b.sum_of(|a| *a == a2, Ccy::CNY),
            Some(CashEntry {
                transfers: Amount::ZERO,
                flows: Amount::from_units(-10)
            })
        );
        assert_eq!(
            b.sum_of(|_| true, Ccy::USD),
            Some(CashEntry {
                transfers: Amount::from_units(7),
                flows: Amount::ZERO
            })
        );
        assert_eq!(b.sum_of(fund, Ccy::JPY), None);
    }
}
