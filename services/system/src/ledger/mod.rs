//! The fund banks and their ledger.
//!
//! Every fund has one bank: cash in any currency and shares of A-share symbols, the shares in
//! cost batches taken first-in first-out. Every movement of cash or shares is a transaction of
//! the append-only ledger, written in the same write set as its projections:
//!
//! | Table | Kind | Content |
//! |---|---|---|
//! | `ledger_txn` | append-only | one request: kind, holders, asset, quantity, cost of injected shares, cost basis of a transfer of shares (`basis_px`), actor, `request_id` |
//! | `ledger_event` | append-only | every state transition of a transaction; the one that applies a transfer of shares at a cost basis carries the bank transfer PnL (`transfer_pnl`) |
//! | `ledger_posting` | append-only | signed amounts per holder and bucket; the postings of one event and one asset add up to 0 |
//! | `ledger_lot` | append-only | signed share movements per batch under a share posting |
//! | `bank_cash`, `bank_lot`, `account_funding`, `ledger_txn_state` | projections | the balances, batches, net allocations and states, kept in memory and written whole with every change |
//!
//! Holders and buckets: `EXT` (`ext`, outside), `B:{fund}` (`free`, `reserved` for pending
//! allocations), `A:{account}` (`net_funded`, what was allocated minus what was recalled; the
//! account's actual cash and shares are position's).
//!
//! | Kind | Who | Effect |
//! |---|---|---|
//! | `fund` | admin | outside → free bank, at once; shares form a batch at the admin's cost price |
//! | `defund` | admin | free bank → outside, at once; `zeroing` takes everything free |
//! | `allocate` | admin or the fund's manager | bank → account, reserved now, applied when position applies the publication that carries it; shares enter the account at their cost basis, and the difference to the cost of the batches that left is the bank transfer PnL |
//! | `recall` | admin or the fund's manager | account → bank; position decides at the publication how much can be taken back, and a shortfall is recorded, never turned into a new request; shares come back as a batch at their cost basis |
//! | `reverse` | admin | the opposite postings of a `fund` or `defund`; a ledger row is never changed |
//!
//! When transfers reach the accounts: cash with the next full publication (scheduled, catch-up,
//! or an admin's immediate one); shares only with a publication made before
//! `[directory] stock_transfer_cutoff` local time (before the A-share market opens). A pending
//! transfer can be cancelled until a publication has carried it.
//!
//! | Module | Contents |
//! |---|---|
//! | [`model`] | records and rows |
//! | [`book`] | the ledger state in memory and the changes of a write set |
//! | [`post`] | the rows of one write and the invariant checks |
//! | [`ops`] | what every transaction kind and transition writes |
//! | [`reconcile`] | the comparison with kunlun-data's recomputed totals |

// `ManagerError` is the error JSON of the manager protocol (about 180 bytes). It is built only
// when a request fails and is moved into the answer, so functions return it by value.
#![allow(clippy::result_large_err)]

pub mod book;
pub mod model;
pub mod ops;
pub mod post;
pub mod reconcile;

#[cfg(test)]
mod golden;
#[cfg(test)]
mod props;
#[cfg(test)]
pub(crate) mod testkit;

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveTime, Timelike};
use chrono_tz::Tz;
use kunlun_common::account_id::FullAccount;
use kunlun_common::manager::model::{Asset, TransferKind, TransferState};
use kunlun_common::market::{Market, MarketParams};
use kunlun_common::position::{ccy_minor_dp, Amount, Ccy};

pub use book::{Ledger, LedgerDelta};
pub use post::{Post, Posted};

use crate::config::{parse_hhmm, SystemConfig};

/// When share transfers may go out and which day funded shares are acquired on.
#[derive(Debug, Clone)]
pub struct LedgerSettings {
    /// Time zone of the cutoff (`[directory] timezone`).
    pub timezone: Tz,
    /// Publications at or after this local time carry no share transfer.
    pub stock_cutoff: NaiveTime,
    /// Parameters of the A-share market (trading days).
    pub cna: MarketParams,
}

impl Default for LedgerSettings {
    fn default() -> Self {
        Self {
            timezone: chrono_tz::Asia::Shanghai,
            stock_cutoff: NaiveTime::from_hms_opt(9, 0, 0).unwrap_or(NaiveTime::MIN),
            cna: MarketParams::default_for(Market::CnA),
        }
    }
}

impl LedgerSettings {
    /// The settings of `[directory]` and `[markets.cna]`.
    pub fn from_config(cfg: &SystemConfig) -> Result<Self, String> {
        let d = &cfg.directory;
        Ok(Self {
            timezone: d
                .timezone
                .parse::<Tz>()
                .map_err(|_| format!("[directory] timezone {:?} is not an IANA time zone", d.timezone))?,
            stock_cutoff: parse_hhmm("[directory] stock_transfer_cutoff", &d.stock_transfer_cutoff)?,
            cna: cfg.markets.get(Market::CnA).to_params(Market::CnA)?,
        })
    }

    /// Whether a publication at `now_us` may carry share transfers (local time before the
    /// cutoff).
    pub fn shares_allowed(&self, now_us: i64) -> bool {
        let Some(t) = chrono::DateTime::from_timestamp_micros(now_us) else {
            return false;
        };
        let local = t.with_timezone(&self.timezone).time();
        (local.hour(), local.minute(), local.second())
            < (
                self.stock_cutoff.hour(),
                self.stock_cutoff.minute(),
                self.stock_cutoff.second(),
            )
    }

    fn trading_date(&self, now_us: i64) -> chrono::NaiveDate {
        chrono::DateTime::from_timestamp_micros(now_us)
            .and_then(|t| self.cna.trading_date(t).ok())
            .unwrap_or_default()
    }

    /// The A-share trading day at `now_us` (`YYYYMMDD`), the day a publication made then names
    /// in its `effective_days`: the day a transfer applied at that time takes effect, the
    /// acquisition day of the batch a recall at a cost basis brings back, and the day its bank
    /// transfer PnL counts for.
    pub fn trading_day(&self, now_us: i64) -> u32 {
        day_key(self.trading_date(now_us))
    }

    /// The default acquisition day of shares funded at `now_us`: the A-share trading day before
    /// the current one (`YYYYMMDD`).
    pub fn origin_day(&self, now_us: i64) -> u32 {
        let date = self.trading_date(now_us);
        let mut d = date.pred_opt().unwrap_or(date);
        for _ in 0..7 {
            if self.cna.is_trading_weekday(d) {
                break;
            }
            d = d.pred_opt().unwrap_or(d);
        }
        day_key(d)
    }
}

/// The cash transfers applied to the accounts of `fund` in `ccy`, per account: for each allocation
/// (positive) and recall (negative) that took effect, the A-share trading day of the event that
/// applied it ([`LedgerSettings::trading_day`] of its state's `updated_us`: an applied transfer takes
/// no later event) and the amount applied, in ledger order. Their running sum is the account's
/// `transfers` as kunlun-position books them.
pub fn applied_cash_transfers(
    ledger: &Ledger,
    settings: &LedgerSettings,
    fund: &str,
    ccy: Ccy,
) -> BTreeMap<FullAccount, Vec<(u32, Amount)>> {
    let mut out: BTreeMap<FullAccount, Vec<(u32, Amount)>> = BTreeMap::new();
    let unit = Amount::unit(ccy_minor_dp(ccy));
    for t in ledger
        .txns()
        .filter(|t| t.row.fund_code == fund && t.row.asset == (Asset::Cash { ccy }))
    {
        let sign = match t.kind() {
            TransferKind::Allocate => 1,
            TransferKind::Recall => -1,
            _ => {
                continue;
            }
        };
        let (Some(account), Some(minor)) = (t.account(), t.state.applied_amount_minor) else {
            continue;
        };
        if !matches!(t.state.state, TransferState::Effective | TransferState::Partial) {
            continue;
        }
        out.entry(account).or_default().push((
            settings.trading_day(t.state.updated_us),
            unit.saturating_mul_qty(sign * minor),
        ));
    }
    out
}

/// `YYYYMMDD` of `d`.
fn day_key(d: chrono::NaiveDate) -> u32 {
    u32::try_from(d.year()).unwrap_or(0) * 10_000 + d.month() * 100 + d.day()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-11-02 (Monday) 10:00 Asia/Shanghai.
    const MON_10: i64 = 1_793_584_800_000_000;

    #[test]
    fn share_transfers_wait_for_the_morning_and_funded_shares_date_back_one_trading_day() {
        let s = LedgerSettings::default();
        assert_eq!(s.origin_day(MON_10), 20261030, "Monday's batch is acquired on Friday");
        assert_eq!(s.origin_day(MON_10 + 86_400_000_000), 20261102, "Tuesday's on Monday");
        assert_eq!(
            (s.trading_day(MON_10), s.trading_day(MON_10 - 10 * 3_600_000_000)),
            (20261102, 20261102),
            "Monday from midnight on"
        );
        assert_eq!(s.trading_day(MON_10 - 10 * 3_600_000_000 - 1), 20261101);
        let eight = MON_10 + 86_400_000_000 - 2 * 3_600_000_000;
        assert!(s.shares_allowed(eight), "08:00 is before the 09:00 cutoff");
        assert!(!s.shares_allowed(eight + 3_600_000_000), "09:00 is not");
        assert!(!s.shares_allowed(MON_10));
    }
}
