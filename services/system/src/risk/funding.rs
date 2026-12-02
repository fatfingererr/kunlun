//! Intraday funding adjustments of the baseline cash.
//!
//! The baseline holds the cash the position service had once it applied the funding of the
//! day's first publication (`funding_generation`). Cash moved by a later publication changes
//! what an account may spend, so every account of the day's baseline carries, per currency, the
//! net of
//!
//! | Transfer | Counts |
//! |---|---|
//! | an allocation the position service applied with a publication after the baseline | plus the amount applied |
//! | a recall it applied (in full or in part) after the baseline | minus the amount applied |
//! | a recall a publication after the baseline carried and the position service has not answered | minus the amount requested at once (a zeroing recall: everything the pool has); a refusal takes it back with the next check |
//!
//! in the `funding_adj` of its settings (`generation`: the newest publication counted). The check
//! runs shortly after a transfer changes state or a publication is stored, and every
//! `funding_check_ms`; each account whose adjustments differ gets one write of kunlun-system
//! itself (`system.funding_adj`): the next settings version, one `risk_setting_event` row per
//! currency that changed (`base.adjustments.funding_adj` the new total) and a `risk`
//! publication.

use std::collections::BTreeMap;
use std::time::Duration;

use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{Asset, AssetKind, TransferKind, TransferState, RISK_OP_FUNDING_ADJ};
use kunlun_common::position::{ccy_minor_dp, Amount, Ccy};
use kunlun_common::risk::FundingAdj;
use kunlun_risk::AccountBasis;
use tracing::{debug, info, warn};

use super::events::margin_of;
use super::projection::Projection;
use super::{settings_prepare, AccountDay, Risk, SettingsWrite, Target};
use crate::ledger::model::Txn;
use crate::store::{Caller, PrepareFn, State};

/// Wait after a transfer changed state before the check, so that the answers of one
/// acknowledgment are counted together.
pub const SETTLE: Duration = Duration::from_millis(500);

/// The funding adjustments of `full` since the baseline of the day `ad` reads, the newest
/// publication `funding_generation` of the baseline excluded.
pub fn adjustments(
    state: &State,
    full: &FullAccount,
    ad: &AccountDay,
    validator: &kunlun_risk::Validator,
) -> Vec<FundingAdj> {
    adjustments_of(
        state.ledger().txns().filter(|t| t.account() == Some(*full)),
        ad,
        validator,
    )
}

/// The funding adjustments the transfers `txns` of one account make over the baseline `ad`
/// reads.
fn adjustments_of<'a>(
    txns: impl Iterator<Item = &'a Txn>,
    ad: &AccountDay,
    validator: &kunlun_risk::Validator,
) -> Vec<FundingAdj> {
    let Some(day) = &ad.day_baseline else {
        return Vec::new();
    };
    let since = day.funding_generation;
    let mut sums: BTreeMap<Ccy, (Amount, u64)> = BTreeMap::new();
    let mut zeroing: BTreeMap<Ccy, u64> = BTreeMap::new();
    for t in txns {
        let Asset::Cash { ccy } = t.row.asset else {
            continue;
        };
        let amount = |minor: Option<i64>| Amount::unit(ccy_minor_dp(ccy)).saturating_mul_qty(minor.unwrap_or(0));
        let decided = t.state.generation.filter(|g| *g > since);
        let (delta, generation) = match (t.kind(), t.state.state) {
            (TransferKind::Allocate, TransferState::Effective) => match decided {
                Some(g) => (amount(t.state.applied_amount_minor), g),
                None => continue,
            },
            (TransferKind::Recall, TransferState::Effective | TransferState::Partial) => match decided {
                Some(g) => (-amount(t.state.applied_amount_minor), g),
                None => continue,
            },
            (TransferKind::Recall, TransferState::Pending) => {
                match t.first_generation.or(t.state.generation).filter(|g| *g > since) {
                    Some(g) if t.row.zeroing => {
                        let e = zeroing.entry(ccy).or_insert(g);
                        *e = (*e).max(g);
                        continue;
                    }
                    Some(g) => (-amount(t.row.req_amount_minor), g),
                    None => continue,
                }
            }
            _ => continue,
        };
        let e = sums.entry(ccy).or_insert((Amount::ZERO, 0));
        e.0 += delta;
        e.1 = e.1.max(generation);
    }
    let basis = ad.basis(&[]);
    for (ccy, g) in zeroing {
        // A zeroing recall takes everything the account can give back: nothing of the pool is
        // left to spend.
        let e = sums.entry(ccy).or_insert((Amount::ZERO, 0));
        let base = ad
            .baseline
            .as_ref()
            .and_then(|b| b.cash_of(ccy))
            .map_or(Amount::ZERO, |c| c.cash)
            - margin_of(validator, &basis, ccy);
        let left = base + e.0;
        if left.is_positive() {
            e.0 -= left;
        }
        e.1 = e.1.max(g);
    }
    sums.into_iter()
        .filter(|(_, (a, _))| !a.is_zero())
        .map(|(ccy, (amount, generation))| FundingAdj {
            ccy,
            amount,
            generation,
        })
        .collect()
}

/// Whether two sets of adjustments move the same amounts.
fn same(a: &[FundingAdj], b: &[FundingAdj]) -> bool {
    let amounts = |x: &[FundingAdj]| {
        x.iter()
            .filter(|f| !f.amount.is_zero())
            .map(|f| (f.ccy, f.amount))
            .collect::<BTreeMap<_, _>>()
    };
    amounts(a) == amounts(b)
}

/// The accounts of the current risk day whose stored adjustments differ from the ledger's.
fn due(state: &State, validator: &kunlun_risk::Validator) -> Vec<FullAccount> {
    let Some(day) = state.risk_day() else {
        return Vec::new();
    };
    if state.baselines().of(day).is_none() {
        return Vec::new();
    }
    let mut by_account: BTreeMap<FullAccount, Vec<&Txn>> = BTreeMap::new();
    for t in state.ledger().txns().filter(|t| t.row.asset.kind() == AssetKind::Cash) {
        if let Some(a) = t.account() {
            by_account.entry(a).or_default().push(t);
        }
    }
    state
        .accounts()
        .filter(|a| {
            let stored = Projection::of(a).for_day(day).funding_adj;
            let txns = by_account.get(&a.full_account).map_or(&[][..], Vec::as_slice);
            if stored.is_empty() && txns.is_empty() {
                return false;
            }
            let ad = AccountDay::of(state, a, day);
            !same(&stored, &adjustments_of(txns.iter().copied(), &ad, validator))
        })
        .map(|a| a.full_account)
        .collect()
}

impl Risk {
    /// Writes the adjustments of every account of the day whose stored ones differ; returns how
    /// many accounts were written.
    pub async fn sync_funding(&self) -> usize {
        if !self.store_writable() {
            return 0;
        }
        let todo = due(&self.store().read(), self.validator());
        let mut written = 0;
        for full in todo {
            match self
                .store()
                .write(Caller::system(), None, RISK_OP_FUNDING_ADJ, self.funding_prepare(full))
                .await
            {
                Ok(done) if !done.result.is_null() => {
                    written += 1;
                    self.metrics().risk_funding.inc("written");
                    info!(
                        "system.risk: funding_adj.written acct={full} version={}",
                        done.result["version"]
                    );
                }
                Ok(_) => {}
                Err(e) => {
                    self.metrics().risk_funding.inc("failed");
                    warn!("system.risk: funding_adj.failed acct={full} err=\"{e}\"");
                    break;
                }
            }
        }
        if written > 0 {
            debug!("system.risk: funding_adj.checked written={written}");
        }
        written
    }

    fn funding_prepare(&self, full: FullAccount) -> PrepareFn {
        let validator = self.validator().clone();
        Box::new(move |state, w| {
            let caller = Caller::system();
            let x = SettingsWrite {
                op: RISK_OP_FUNDING_ADJ,
                full_account: full,
                version: None,
                caller: &caller,
                request_id: None,
                reason: "",
            };
            let Some(day) = state.risk_day() else {
                return Ok(crate::store::Prepared::unchanged(serde_json::Value::Null));
            };
            let Some(a) = state.account(&full) else {
                return Ok(crate::store::Prepared::unchanged(serde_json::Value::Null));
            };
            let desired = adjustments(state, &full, &AccountDay::of(state, a, day), &validator);
            let mut p = settings_prepare(state, w, &validator, &x, |next, _basis: &AccountBasis<'_>, _now| {
                if same(&next.funding_adj, &desired) {
                    return Ok(Vec::new());
                }
                let mut ccys: Vec<Ccy> = next.funding_adj.iter().chain(desired.iter()).map(|f| f.ccy).collect();
                ccys.sort();
                ccys.dedup();
                let old = std::mem::replace(&mut next.funding_adj, desired.clone());
                let amount =
                    |x: &[FundingAdj], c: Ccy| x.iter().find(|f| f.ccy == c).map_or(Amount::ZERO, |f| f.amount);
                Ok(ccys
                    .into_iter()
                    .filter(|c| amount(&old, *c) != amount(&desired, *c))
                    .map(Target::Limit)
                    .collect())
            })?;
            if p.is_unchanged() {
                p.result = serde_json::Value::Null;
            }
            Ok(p)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adjustments_compare_by_amount() {
        let f = |c: Ccy, a: &str, g: u64| FundingAdj {
            ccy: c,
            amount: a.parse().unwrap(),
            generation: g,
        };
        assert!(
            same(&[f(Ccy::CNY, "100", 3)], &[f(Ccy::CNY, "100", 4)]),
            "the generation alone is no change"
        );
        assert!(same(&[f(Ccy::CNY, "0", 3)], &[]));
        assert!(!same(&[f(Ccy::CNY, "100", 3)], &[f(Ccy::CNY, "-100", 3)]));
        assert!(!same(
            &[f(Ccy::CNY, "100", 3)],
            &[f(Ccy::CNY, "100", 3), f(Ccy::USD, "1", 3)]
        ));
    }
}
