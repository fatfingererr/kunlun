//! The drawdown windows measured again with the daily price ranges.
//!
//! The engine records its drawdown basis ([`Engine::drawdown_basis`]): [`BASIS_CLOSES`] for
//! windows measured at the closes only (every state written before the windows took the daily
//! ranges reads as it: a snapshot without the field), [`BASIS_RANGES`] once every close of the
//! windows comes after the adverse point of its day's range ([`super::drawdown`]). At startup,
//! after the drawdown backfill ([`Engine::backfill_drawdown`]) and before the startup
//! verification and snapshot, a state at basis 0 is measured again once:
//!
//! 1. [`Engine::rebase_plan`]: for every market with an end-of-day history (exports before its
//!    current day, kept days), what is read from kunlun-data: the symbols of the symbol lines of
//!    the exports before its oldest kept day `K0` (its current day when it keeps none) and of the
//!    books of its kept days, from the first day of the history to the last day rolled. Only
//!    A-shares have bars; a state without any history takes basis 1 at once.
//! 2. [`crate::bars::fetch_ranges`] reads the bars (K23, never on the engine task) and folds them
//!    into the ranges of each day.
//! 3. [`Engine::rebase_drawdown`]: the exports before `K0`, day by day with each day's adverse
//!    point, give what the tracks carry into `K0` and the node windows before its close
//!    ([`backfill::carry_with_extremes`]); every kept day takes its ranges (with those frozen for
//!    it by its rollover); the ledger takes the result through the kept days to the current day,
//!    every kept day with its own steps ([`Ledger::apply_drawdown_rebase`](super::book::Ledger::apply_drawdown_rebase));
//!    the inputs and the new basis go to the WAL as one `DrawdownRebase` record (0x0E), which a
//!    replay applies the same way (`Engine::apply_drawdown_rebase`); every track of the market,
//!    with its account, fund, and total, is due for the export.
//!
//! | State | Log | Basis after |
//! |---|---|---|
//! | basis 1 | `rebase.skipped basis=1` | 1 |
//! | no end-of-day history in any market | `rebase.skipped basis=1 rsn="no end-of-day history"` | 1 |
//! | history of a market without bars (FX) | `rebase.skipped market=fx` | unchanged by that market |
//! | `[bars] enabled = false` | `rebase.skipped market=cna rsn="[bars] enabled = false"` | 0 |
//! | an export that cannot be read, a kept day without closes, bars that cannot be read | `rebase.failed market=cna` (warning) | 0: measured again at the next start |
//! | measured | `rebase market=cna days=… symbols=… ranges=… tracks=… nodes=…` | 1 |
//!
//! The log's `days` are the exports read before `K0` and the kept days, `symbols` the symbols
//! whose bars were read, `ranges` the (symbol, day) ranges found, `tracks` and `nodes` the track
//! drawdowns and node windows carried into `K0`. Startup never fails for the rebase. The rebase
//! writes no end-of-day revision: the final rows of the ended days keep what their export
//! carried, and the live rows carry the windows measured again from the first flush.

use std::collections::{BTreeMap, BTreeSet};

use kunlun_common::market::Market;
use kunlun_common::position::SymbolKey;
use tracing::{info, warn};

use super::actor::Engine;
use super::backfill::{self, EodPoints};
use super::drawdown::Extremes;
use crate::store::eod;
use crate::store::wal::{DrawdownRebaseRec, RebaseMarketDto, WalRecord};

/// Drawdown basis of windows measured at the closes only.
pub const BASIS_CLOSES: u8 = 0;
/// Drawdown basis of windows that take each day's adverse point before its close.
pub const BASIS_RANGES: u8 = 1;

/// The price ranges read for the plan of one market, per trading day, or why they could not be.
pub type RebaseRead = (MarketRebase, Result<BTreeMap<u32, Extremes>, String>);

/// What the rebase of one market reads and measures again.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarketRebase {
    /// Market.
    pub market: Market,
    /// Oldest kept day (`K0`), or the current day when the market keeps none.
    pub from_day: u32,
    /// First day of the history.
    pub first_day: u32,
    /// Last day of the history (the last day rolled).
    pub last_day: u32,
    /// Symbols whose bars are read.
    pub symbols: BTreeSet<SymbolKey>,
    /// The end-of-day exports before `from_day`, ascending.
    pub history: Vec<EodPoints>,
    /// The kept days from `from_day` on, ascending.
    pub kept_days: Vec<u32>,
}

impl Engine {
    /// What the drawdown windows are measured with: [`BASIS_CLOSES`] or [`BASIS_RANGES`].
    pub fn drawdown_basis(&self) -> u8 {
        self.drawdown_basis
    }

    /// The markets whose windows are measured again at this start, with what to read for them
    /// (see the module documentation); empty when there is nothing to read. Logs every market
    /// skipped and every one that cannot be measured; a state without any end-of-day history
    /// takes basis 1 here. `bars` is `[bars] enabled`.
    pub fn rebase_plan(&mut self, bars: bool) -> Vec<MarketRebase> {
        if self.drawdown_basis >= BASIS_RANGES {
            info!(
                "position.drawdown: rebase.skipped basis={} rsn=\"the windows already take the daily ranges\"",
                self.drawdown_basis
            );
            return Vec::new();
        }
        let dir = self.settings.data_dir.clone();
        let (mut plans, mut history, mut pending) = (Vec::new(), false, false);
        for market in Market::ALL {
            let current = self.ledger.day(market);
            let kept = self.ledger.kept_days(market);
            let exports: Vec<u32> = eod::days(&dir, market)
                .into_iter()
                .filter(|d| current.is_none_or(|c| *d < c))
                .collect();
            if kept.is_empty() && exports.is_empty() {
                continue;
            }
            history = true;
            if market != Market::CnA {
                info!(
                    "position.drawdown: rebase.skipped market={} rsn=\"kunlun-data keeps no bars of the market\"",
                    market.as_str()
                );
                continue;
            }
            if !bars {
                pending = true;
                info!(
                    "position.drawdown: rebase.skipped market={} basis={} rsn=\"[bars] enabled = false\" hint=\"the windows keep the closes only until a start with [bars] enabled\"",
                    market.as_str(),
                    self.drawdown_basis
                );
                continue;
            }
            match self.market_rebase(market, &kept, &exports) {
                Ok(plan) => plans.push(plan),
                Err(e) => {
                    pending = true;
                    warn!(
                        "position.drawdown: rebase.failed market={} err=\"{}\" hint=\"the windows keep the closes only; measured again at the next start\"",
                        market.as_str(),
                        e.replace('"', "'")
                    );
                }
            }
        }
        if !history {
            self.drawdown_basis = BASIS_RANGES;
            info!("position.drawdown: rebase.skipped basis={BASIS_RANGES} rsn=\"no end-of-day history\"");
        } else if plans.is_empty() && !pending {
            self.drawdown_basis = BASIS_RANGES;
            info!("position.drawdown: rebase.skipped basis={BASIS_RANGES} rsn=\"no history of a market with bars\"");
        }
        plans
    }

    /// What the rebase of `market` reads, from its kept days `kept` and its exports `exports`
    /// before its current day.
    fn market_rebase(&self, market: Market, kept: &[u32], exports: &[u32]) -> Result<MarketRebase, String> {
        let missing = self.ledger.days_without_closes(market);
        if !missing.is_empty() {
            return Err(format!("kept days without closes: {missing:?}"));
        }
        let current = self.ledger.day(market).ok_or("the market has no trading day")?;
        let from_day = kept.first().copied().unwrap_or(current);
        let dir = &self.settings.data_dir;
        let mut history = Vec::new();
        for d in exports.iter().copied().filter(|d| *d < from_day) {
            if let Some(x) = eod::read_day(dir, market, d)? {
                history.push(
                    EodPoints::parse(market, d, &x.rows)
                        .map_err(|e| format!("end of day {d} revision {}: {e}", x.revision))?,
                );
            }
        }
        let mut symbols: BTreeSet<SymbolKey> = history
            .iter()
            .flat_map(|h| h.tracks.iter().map(|t| t.key.sym.clone()))
            .collect();
        let kept_days: Vec<u32> = kept.iter().copied().filter(|d| *d >= from_day).collect();
        for d in &kept_days {
            if let Some(h) = self.ledger.kept_day(market, *d) {
                symbols.extend(h.positions.keys().map(|(_, s)| s.clone()));
            }
        }
        let days: Vec<u32> = history.iter().map(|h| h.day).chain(kept_days.iter().copied()).collect();
        let first_day = days.iter().min().copied().unwrap_or(from_day);
        let last_day = days.iter().max().copied().unwrap_or(from_day);
        Ok(MarketRebase {
            market,
            from_day,
            first_day,
            last_day,
            symbols,
            history,
            kept_days,
        })
    }

    /// Measure the windows of every planned market again with the ranges read for it, or log why
    /// it cannot be (see the module documentation); returns the markets measured. The basis
    /// becomes 1 when every plan was measured.
    pub fn rebase_drawdown(&mut self, read: Vec<RebaseRead>) -> usize {
        let mut markets = Vec::new();
        let mut lines = Vec::new();
        let mut failed = false;
        for (plan, ranges) in read {
            let by_day = match ranges {
                Ok(r) => r,
                Err(e) => {
                    failed = true;
                    warn!(
                        "position.drawdown: rebase.failed market={} err=\"{}\" hint=\"the windows keep the closes only; measured again at the next start\"",
                        plan.market.as_str(),
                        e.replace('"', "'")
                    );
                    continue;
                }
            };
            let carried = backfill::carry_with_extremes(plan.market, &plan.history, &by_day);
            let mut kept_ranges: BTreeMap<u32, Extremes> = BTreeMap::new();
            for d in &plan.kept_days {
                let mut e = self.ledger.kept_extremes(plan.market, *d);
                for (s, r) in by_day.get(d).into_iter().flatten() {
                    e.entry(s.clone()).and_modify(|x| *x = x.union(*r)).or_insert(*r);
                }
                if !e.is_empty() {
                    kept_ranges.insert(*d, e);
                }
            }
            lines.push(format!(
                "market={} days={} symbols={} ranges={} tracks={} nodes={}",
                plan.market.as_str(),
                plan.history.len() + plan.kept_days.len(),
                plan.symbols.len(),
                by_day.values().map(Extremes::len).sum::<usize>(),
                carried.tracks.len(),
                carried.nodes.len()
            ));
            markets.push(RebaseMarketDto::new(
                plan.market,
                plan.from_day,
                &kept_ranges,
                &carried.tracks,
                &carried.nodes,
            ));
        }
        if markets.is_empty() {
            return 0;
        }
        let rec = DrawdownRebaseRec {
            basis: if failed { self.drawdown_basis } else { BASIS_RANGES },
            markets,
        };
        match self.apply_drawdown_rebase(&rec) {
            Ok(n) => {
                self.append(&WalRecord::DrawdownRebase(Box::new(rec)));
                for l in lines {
                    info!("position.drawdown: rebase {l}");
                }
                n
            }
            Err(e) => {
                warn!(
                    "position.drawdown: rebase.failed err=\"{}\" hint=\"the windows keep the closes only; measured again at the next start\"",
                    e.replace('"', "'")
                );
                0
            }
        }
    }

    /// Apply a drawdown rebase record: every market of it takes its kept days' ranges, the
    /// drawdown its tracks carry into its `from_day`, and the node windows before that day's close
    /// ([`Ledger::apply_drawdown_rebase`](super::book::Ledger::apply_drawdown_rebase)), and is due
    /// for the export; then the record's basis is the engine's. An input that does not decode
    /// changes nothing. Returns the markets applied.
    pub(crate) fn apply_drawdown_rebase(&mut self, rec: &DrawdownRebaseRec) -> Result<usize, String> {
        let inputs = rec
            .markets
            .iter()
            .map(|m| m.inputs().map(|i| (m.market, m.from_day, i)))
            .collect::<Result<Vec<_>, String>>()?;
        for (market, from_day, (extremes, tracks, nodes)) in &inputs {
            self.ledger
                .apply_drawdown_rebase(*market, *from_day, extremes, tracks, nodes);
            if let Some(x) = self.export.as_mut() {
                x.dirty.on_market(&self.ledger, *market);
            }
        }
        self.drawdown_basis = rec.basis;
        Ok(inputs.len())
    }
}
