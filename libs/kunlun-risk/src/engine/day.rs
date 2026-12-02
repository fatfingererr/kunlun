//! Risk days, baselines and settings.
//!
//! - A risk day starts with its baseline ([`Engine::on_baseline`]): pools and books start over,
//!   the settings of that day (if any arrived already) are converted with the new baseline, other
//!   settings fall back to the defaults, and working orders cross into the day where their market
//!   carries them (their unfilled opening use counts on the new day) or are dropped.
//! - Markets whose fills may arrive while the baseline is read (FX) take the position when it was
//!   read; fills the engine applied just before that moment and that the position service had not
//!   booked yet (report sequence above the watermark) are added to the baseline, and fills of
//!   earlier orders arriving shortly after it that the position service had booked (at or below
//!   the watermark) do not move the position again.
//! - Settings ([`Engine::on_settings`]) apply when their `(day, version)` is newer than the one
//!   applied; settings of an earlier day are ignored, those of a later day are kept until that day
//!   starts. An account whose settings are all defaults is published without settings (`None`):
//!   when the engine holds settings for it, they are cleared back to the defaults.

use std::collections::{BTreeMap, BTreeSet};

use anyhow::anyhow;
use tracing::{info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::TradingEntry;
use kunlun_common::market::Market;
use kunlun_common::order_types::Side;
use kunlun_common::position::{Amount, Ccy};
use kunlun_common::risk::{BaselineAccount, RiskBaseline, RiskDay, RiskSettings};
use kunlun_common::risk_management::AccountKey;

use super::orders::{seq_after, RACE_WINDOW_US};
use super::Engine;
use crate::convert::{levels_of, pool_params};
use crate::record::*;
use crate::rules::BasePosition;
use crate::types::{AccountState, OpenOrder, SettingsKey};

/// What a baseline did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineOutcome {
    /// A new risk day started (`DayStarted` written, then a checkpoint).
    Started {
        /// The day.
        day: RiskDay,
        /// Markets whose positions it carried.
        markets: Vec<Market>,
    },
    /// Positions of tracked markets the current day lacked were added (`MarketBaselineAdded`).
    MarketsAdded(Vec<Market>),
    /// Nothing: an earlier day, or nothing missing.
    Ignored,
}

/// A baseline the engine still needs: the day and the markets to ask for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineNeed {
    /// Risk day.
    pub day: RiskDay,
    /// Markets (every tracked market for a new day; the missing ones otherwise).
    pub markets: Vec<Market>,
}

impl Engine {
    /// The risk day `day` is due (the first `scheduled` or `catch_up` publication of that
    /// Asia/Shanghai date was applied). Until its baseline arrives, tracked markets refuse new
    /// orders with 6000. Returns whether a baseline is needed. Not recorded: the caller derives it
    /// again from the last directory publication after a restart.
    pub fn expect_day(&mut self, day: RiskDay) -> bool {
        if self.store.day.is_some_and(|d| d >= day) {
            return false;
        }
        if self.pending_day.is_none_or(|p| p < day) {
            info!("account.risk: day.pending day={day}");
            self.pending_day = Some(day);
        }
        true
    }

    /// The baseline to request: a pending day with every tracked market, or the tracked markets
    /// the current day has no positions for.
    pub fn needs_baseline(&self) -> Option<BaselineNeed> {
        let tracked = self.config.tracked_markets();
        if tracked.is_empty() {
            return None;
        }
        if let Some(p) = self.pending_day.filter(|p| self.store.day.is_none_or(|d| d < *p)) {
            return Some(BaselineNeed {
                day: p,
                markets: tracked,
            });
        }
        let day = self.store.day?;
        let missing: Vec<Market> = tracked
            .into_iter()
            .filter(|m| !self.store.markets.contains(m))
            .collect();
        (!missing.is_empty()).then_some(BaselineNeed { day, markets: missing })
    }

    /// Applies a baseline answer (only this shard's accounts): a later day writes `DayStarted`
    /// and checkpoints; the current day adds the positions of tracked markets it lacks
    /// (`MarketBaselineAdded`); an earlier day is ignored.
    pub fn on_baseline(&mut self, baseline: &RiskBaseline) -> anyhow::Result<BaselineOutcome> {
        baseline.validate().map_err(|e| anyhow!("invalid baseline: {e}"))?;
        match self.store.day {
            Some(d) if baseline.day < d => Ok(BaselineOutcome::Ignored),
            Some(d) if baseline.day == d => {
                let mut added = Vec::new();
                for m in self.config.tracked_markets() {
                    if self.store.markets.contains(&m) || !baseline.markets.contains(&m) {
                        continue;
                    }
                    let rec = self.build_market(baseline, m)?;
                    self.write(WalRecord::MarketBaselineAdded(rec))
                        .map_err(|e| anyhow!("risk engine error: {e}"))?;
                    added.push(m);
                }
                if added.is_empty() {
                    return Ok(BaselineOutcome::Ignored);
                }
                info!("account.risk: baseline.market_added day={d} markets={added:?}");
                Ok(BaselineOutcome::MarketsAdded(added))
            }
            _ => {
                let rec = self.build_day(baseline)?;
                let markets = rec.markets.clone();
                self.write(WalRecord::DayStarted(rec))
                    .map_err(|e| anyhow!("risk engine error: {e}"))?;
                if self.pending_day.is_some_and(|p| p <= baseline.day) {
                    self.pending_day = None;
                }
                info!(
                    "account.risk: day.started day={} markets={markets:?} accounts={}",
                    baseline.day,
                    self.store.accounts.len()
                );
                if let Err(e) = self.checkpoint() {
                    warn!("account.risk: checkpoint.failed err=\"{e}\"");
                }
                Ok(BaselineOutcome::Started {
                    day: baseline.day,
                    markets,
                })
            }
        }
    }

    /// The deduction from the baseline cash of `ccy` that the tracked markets ask for (the
    /// largest one).
    fn margin_of(&self, row: Option<&BaselineAccount>, ccy: Ccy) -> Amount {
        let Some(cash) = row.and_then(|r| r.cash_of(ccy)) else {
            return Amount::ZERO;
        };
        self.config
            .tracked_markets()
            .into_iter()
            .filter_map(|m| self.rules_of(m))
            .map(|r| r.margin_deduction(cash))
            .max()
            .unwrap_or(Amount::ZERO)
    }

    /// Baseline of one symbol: the position row as the market reads it, plus (for a live
    /// baseline) the recent fills above the watermark that the position service had not booked.
    fn base_of(
        &self,
        state: Option<&AccountState>,
        row: Option<&BaselineAccount>,
        market: Market,
        symbol: &str,
        synced_us: i64,
        adjust_live: bool,
    ) -> BasePosition {
        let Some(rules) = self.rules_of(market) else {
            return BasePosition::default();
        };
        let mut base = row
            .and_then(|r| r.position(market, symbol))
            .map_or_else(BasePosition::default, |p| rules.baseline_position(p));
        if adjust_live && rules.live_baseline() {
            if let (Some(state), Some(hwm)) = (state, row.and_then(|r| r.reply_seq_hwm)) {
                let since = synced_us.saturating_sub(RACE_WINDOW_US);
                let unbooked: i64 = state
                    .day_fills
                    .iter()
                    .filter(|f| {
                        f.market == market
                            && f.symbol == symbol
                            && f.ts_us >= since
                            && seq_after(f.reply_seq, hwm) == Some(true)
                    })
                    .map(|f| f.qty)
                    .sum();
                base.base_qty = base.base_qty.saturating_add(unbooked);
            }
        }
        base
    }

    fn build_day(&self, b: &RiskBaseline) -> anyhow::Result<DayStarted> {
        let day = b.day;
        let tracked = self.config.tracked_markets();
        let mut accounts: BTreeSet<FullAccount> = self.store.accounts.keys().copied().collect();
        accounts.extend(b.accounts.iter().map(|a| a.full_account));
        let mut out = Vec::new();
        for fa in accounts {
            let state = self.store.account(&fa);
            let row = b.account(&fa);
            let settings = state.and_then(|s| s.settings_for(day));
            let mut carried: Vec<(u64, &OpenOrder)> = Vec::new();
            let mut dropped = Vec::new();
            if let Some(s) = state {
                for (id, o) in &s.orders {
                    let keep = tracked.contains(&o.market) && self.rules_of(o.market).is_some_and(|r| r.carry_over(o));
                    if keep {
                        carried.push((*id, o))
                    } else {
                        dropped.push(*id)
                    }
                }
            }
            let keep_account = row.is_some() || !carried.is_empty() || state.is_some_and(|s| s.intent.is_some());
            if !keep_account {
                continue;
            }
            let mut ccys: BTreeSet<Ccy> = row.map(|r| r.cash.iter().map(|c| c.ccy).collect()).unwrap_or_default();
            if let Some(s) = settings {
                ccys.extend(s.limits.iter().map(|l| l.ccy));
                ccys.extend(s.funding_adj.iter().map(|f| f.ccy));
            }
            ccys.extend(carried.iter().map(|(_, o)| o.pool));
            let pools = ccys
                .into_iter()
                .map(|ccy| {
                    let base_cash = row.and_then(|r| r.cash_of(ccy)).map_or(Amount::ZERO, |c| c.cash);
                    let adj_margin = self.margin_of(row, ccy);
                    let p = pool_params(ccy, base_cash, adj_margin, settings);
                    let used = carried.iter().filter(|(_, o)| o.pool == ccy).map(|(_, o)| o.held).sum();
                    PoolInit {
                        ccy,
                        base_cash,
                        adj_margin,
                        adj_funding: p.adj_funding,
                        input: p.input,
                        source: p.source,
                        set_us: p.set_us,
                        limit: p.limit,
                        clamped: p.clamped,
                        used,
                    }
                })
                .collect();
            let mut symbols = Vec::new();
            for &m in &tracked {
                let Some(rules) = self.rules_of(m) else {
                    continue;
                };
                let with_positions = b.markets.contains(&m);
                let mut names: BTreeSet<String> = BTreeSet::new();
                if with_positions {
                    if let Some(r) = row {
                        names.extend(r.positions.iter().filter(|p| p.market == m).map(|p| p.symbol.clone()));
                    }
                }
                if let Some(s) = settings {
                    names.extend(s.levels_of(m).iter().map(|l| l.symbol.clone()));
                }
                names.extend(
                    carried
                        .iter()
                        .filter(|(_, o)| o.market == m)
                        .map(|(_, o)| o.symbol.clone()),
                );
                for name in names {
                    let base = if with_positions {
                        self.base_of(state, row, m, &name, b.synced_us, true)
                    } else {
                        BasePosition::default()
                    };
                    let setting = settings.and_then(|s| s.level(m, &name));
                    let (mut wb, mut ws) = (0i64, 0i64);
                    for (_, o) in carried.iter().filter(|(_, o)| o.market == m && o.symbol == name) {
                        match o.side {
                            Side::Buy => wb += o.leaves,
                            Side::Sell => ws += o.leaves,
                        }
                    }
                    if base.base_qty == 0
                        && base.sellable_base.is_none_or(|s| s == 0)
                        && setting.is_none()
                        && wb == 0
                        && ws == 0
                    {
                        continue;
                    }
                    let lv = levels_of(setting, base.base_qty, rules.allows_short());
                    symbols.push(SymbolInit {
                        market: m,
                        symbol: name.clone(),
                        base_qty: base.base_qty,
                        sellable_base: base.sellable_base,
                        bought: 0,
                        sold: 0,
                        wb,
                        ws,
                        lower: lv.lower,
                        upper: lv.upper,
                        lower_input: lv.lower_input,
                        upper_input: lv.upper_input,
                        source: lv.source,
                        set_us: lv.set_us,
                    });
                }
            }
            out.push(AccountDay {
                account: fa,
                reply_seq_hwm: row.and_then(|r| r.reply_seq_hwm),
                pools,
                symbols,
                carried: carried.iter().map(|(id, _)| *id).collect(),
                dropped,
            });
        }
        Ok(DayStarted {
            day,
            generation: b.generation,
            funding_generation: b.funding_generation,
            synced_us: b.synced_us,
            markets: b.markets.clone(),
            accounts: out,
        })
    }

    fn build_market(&self, b: &RiskBaseline, m: Market) -> anyhow::Result<MarketBaselineAdded> {
        let rules = self.rules_of(m).ok_or_else(|| anyhow!("no rules for market {m}"))?;
        let day = b.day;
        let mut accounts: BTreeSet<FullAccount> = self.store.accounts.keys().copied().collect();
        accounts.extend(b.accounts.iter().map(|a| a.full_account));
        let mut out = Vec::new();
        for fa in accounts {
            let state = self.store.account(&fa);
            let row = b.account(&fa);
            let settings = state.and_then(|s| s.settings_for(day));
            let book = state.and_then(|s| s.books.get(&m));
            let mut names: BTreeSet<String> = book.map(|bk| bk.keys().cloned().collect()).unwrap_or_default();
            if let Some(r) = row {
                names.extend(r.positions.iter().filter(|p| p.market == m).map(|p| p.symbol.clone()));
            }
            if let Some(s) = settings {
                names.extend(s.levels_of(m).iter().map(|l| l.symbol.clone()));
            }
            if names.is_empty() {
                continue;
            }
            let mut symbols = Vec::new();
            for name in names {
                let base = self.base_of(state, row, m, &name, b.synced_us, false);
                let current = book.and_then(|bk| bk.get(&name));
                let setting = settings.and_then(|s| s.level(m, &name));
                let lv = levels_of(setting, base.base_qty, rules.allows_short());
                let (bought, sold) = match current {
                    Some(c) if !rules.live_baseline() => (c.bought, c.sold),
                    _ => (0, 0),
                };
                symbols.push(SymbolInit {
                    market: m,
                    symbol: name.clone(),
                    base_qty: base.base_qty,
                    sellable_base: base.sellable_base,
                    bought,
                    sold,
                    wb: current.map_or(0, |c| c.wb),
                    ws: current.map_or(0, |c| c.ws),
                    lower: lv.lower,
                    upper: lv.upper,
                    lower_input: lv.lower_input,
                    upper_input: lv.upper_input,
                    source: lv.source,
                    set_us: lv.set_us,
                });
            }
            out.push(AccountMarket { account: fa, symbols });
        }
        Ok(MarketBaselineAdded {
            day,
            market: m,
            synced_us: b.synced_us,
            accounts: out,
        })
    }

    /// Every pool and every symbol of the account's tracked markets under `settings`, as numbers.
    fn convert(&self, fa: &FullAccount, settings: Option<&RiskSettings>) -> (Vec<PoolSet>, Vec<SymbolSet>) {
        let state = self.store.account(fa);
        let mut ccys: BTreeSet<Ccy> = state.map(|s| s.pools.keys().copied().collect()).unwrap_or_default();
        if let Some(s) = settings {
            ccys.extend(s.limits.iter().map(|l| l.ccy));
            ccys.extend(s.funding_adj.iter().map(|f| f.ccy));
        }
        let pools = ccys
            .into_iter()
            .map(|ccy| {
                let pool = state.and_then(|s| s.pool(ccy));
                let (base_cash, adj_margin) =
                    pool.map_or((Amount::ZERO, Amount::ZERO), |p| (p.base_cash, p.adj_margin));
                let p = pool_params(ccy, base_cash, adj_margin, settings);
                PoolSet {
                    ccy,
                    adj_funding: p.adj_funding,
                    input: p.input,
                    source: p.source,
                    set_us: p.set_us,
                    limit: p.limit,
                    clamped: p.clamped,
                }
            })
            .collect();
        let mut symbols = Vec::new();
        for m in self.config.tracked_markets() {
            let Some(rules) = self.rules_of(m) else {
                continue;
            };
            let book = state.and_then(|s| s.books.get(&m));
            let mut names: BTreeMap<String, i64> = book
                .map(|bk| bk.iter().map(|(k, v)| (k.clone(), v.base_qty)).collect())
                .unwrap_or_default();
            if let Some(s) = settings {
                for l in s.levels_of(m) {
                    names.entry(l.symbol.clone()).or_insert(0);
                }
            }
            for (name, base) in names {
                let lv = levels_of(settings.and_then(|s| s.level(m, &name)), base, rules.allows_short());
                symbols.push(SymbolSet {
                    market: m,
                    symbol: name,
                    lower: lv.lower,
                    upper: lv.upper,
                    lower_input: lv.lower_input,
                    upper_input: lv.upper_input,
                    source: lv.source,
                    set_us: lv.set_us,
                });
            }
        }
        (pools, symbols)
    }

    /// Applies one account's settings from the `trading` directory view; returns whether
    /// `SettingsApplied` was written. Settings that fail [`RiskSettings::validate`] are ignored
    /// (logged), keeping the ones applied.
    pub fn on_settings(&mut self, account: &AccountKey, settings: Option<&RiskSettings>) -> anyhow::Result<bool> {
        let fa = FullAccount::try_from(account).map_err(|e| anyhow!("account {account}: {e}"))?;
        let state = self.store.account(&fa);
        let rec = match settings {
            None => {
                if state.is_none_or(|s| s.intent.is_none()) {
                    return Ok(false);
                }
                let (pools, symbols) = if self.store.day.is_some() {
                    self.convert(&fa, None)
                } else {
                    (Vec::new(), Vec::new())
                };
                SettingsApplied {
                    account: fa,
                    key: None,
                    intent: None,
                    pools,
                    symbols,
                }
            }
            Some(s) => {
                if let Err(e) = s.validate() {
                    warn!(
                        "account.risk: settings.invalid acct={fa} version={} err=\"{e}\"",
                        s.version
                    );
                    return Ok(false);
                }
                let key = SettingsKey {
                    day: s.day,
                    version: s.version,
                };
                if state.and_then(|st| st.applied).is_some_and(|k| k >= key) {
                    return Ok(false);
                }
                if self.store.day.is_some_and(|d| s.day < d) {
                    return Ok(false);
                }
                let (pools, symbols) = if self.store.day == Some(s.day) {
                    self.convert(&fa, Some(s))
                } else {
                    (Vec::new(), Vec::new())
                };
                SettingsApplied {
                    account: fa,
                    key: Some(key),
                    intent: Some(s.clone()),
                    pools,
                    symbols,
                }
            }
        };
        self.write(WalRecord::SettingsApplied(rec))
            .map_err(|e| anyhow!("risk engine error: {e}"))?;
        Ok(true)
    }

    /// Applies the settings of the entries of a `trading` view for which `owns` is true (this
    /// shard's accounts); returns how many records were written.
    pub fn on_directory(
        &mut self,
        entries: &[TradingEntry],
        owns: &dyn Fn(&FullAccount) -> bool,
    ) -> anyhow::Result<usize> {
        let mut written = 0;
        for e in entries.iter().filter(|e| owns(&e.full_account)) {
            if self.on_settings(&AccountKey::from(&e.full_account), e.risk.as_ref())? {
                written += 1;
            }
        }
        Ok(written)
    }
}
