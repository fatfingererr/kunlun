//! Trading days of each market, the rollover, and corrections of ended days.
//!
//! Every market has its own trading day, from the same rule order and account use
//! ([`MarketParams::trading_date`]: local time against the day cutoff, FX at 17:00 New York, A-shares
//! at midnight Shanghai). On the clock a market rolls `[rollover] grace_ms` after its cutoff
//! ([`effective_day`]); a fill or order event of a later day rolls it at once, before it is
//! booked.
//!
//! [`Engine::rollover`] of market `m` from day `D` to day `T`:
//!
//! 1. Freeze the closes: for every symbol of `m`, the manual override, else the official close a
//!    quote reported for `D`, else the current mark (fresh quote, last trade, or previous close,
//!    in that order) becomes its close. Freeze the price ranges of `D`: the range of the bars of
//!    `D` of every symbol of `m` that has some ([`crate::engine::mark::MarkBoard::day_ranges`]).
//! 2. Export the end of day `D` of `m` from the closes and ranges ([`crate::store::eod`]): every
//!    lot and the PnL of every node at every level, with a new export version (so the final
//!    figures replace every earlier figure of the day in the database), the total, fund, and
//!    account lines with the summary of the day (their accounts' cash, the day's fills matched and
//!    added up, and `session`: whether `D` is a trading day of `m` by the position calendar,
//!    [`Engine::session_of`]); the summary lists the closes, the ranges, and `session`; the
//!    exporter is told a file is ready.
//! 3. Apply: keep the books, orders, closes, ranges, and previous closes of `D` for late fills and
//!    corrections ([`EodDayState`], `[position] keep_fill_days`), take the ranges as the adverse
//!    point and the closes as the point of the drawdown window of every track of `m` and of every
//!    account, fund, and the total ([`crate::engine::drawdown`]), roll every book of `m`, make the
//!    closes the previous closes, forget the bars of `D`, move the orders of `D` into the kept
//!    orders (the last
//!    `[position] keep_order_days` trading days that had orders), let the symbols traded on `D`
//!    that nobody holds leave the poll list, and write the WAL `Rollover` record. Every node of the
//!    new day is due for the export. Then every client target of `m` whose day is before `T`
//!    ends: an `expire` record each ([`crate::targets`]), carrying the buy and sell totals of the
//!    target's day as the books held them before they rolled (0 when the target's day is not
//!    `D`: the service was down through it). Replaying the `Rollover` record ends no target; the
//!    `expire` records after it do.
//! 4. Verify the rollup, then snapshot; when `m` is `[position] wal_day_market` the WAL moves to
//!    the directory of `T`, which starts with that snapshot.
//!
//! A market that has no day yet (first start) is set to its day with a `Rollover` record only
//! (and the expiries of step 3): no closes, no export, no snapshot. While a pass over reply's FIX log runs, the clock rolls no
//! market that has a day ([`crate::reconcile`]).
//!
//! A kept ended day is corrected with a new end-of-day revision ([`Engine::revise_eod`]); the
//! files of earlier revisions stay as they were:
//!
//! | Correction | Days revised | Current day |
//! |---|---|---|
//! | late fill (a fill of a kept earlier day) | the fill's day and every kept day after it | rebuilt from the corrected lots |
//! | corrected close (re-mark: a quote's official close of a past day, or its previous close of the current day, differs from the close frozen at the rollover) | the corrected day, and every kept day after it (the next one's previous close; the drawdown windows of all of them) | when the corrected day is the last ended one, its previous close: PnL moves between the two days, their sum stays |
//!
//! Both take the drawdown windows from the changed day's close on again
//! ([`Ledger::correct_close`](super::book::Ledger::correct_close) for a corrected close), so the
//! kept days after it and the current day hold the windows of an on-time run with the right closes.
//! An end-of-day export (and every revision) carries the drawdown of each row as the rollover
//! leaves it: the day's adverse point (from the ranges frozen for the day) and close applied to
//! the windows kept from before it ([`crate::query::views::ViewCtx::at_close`]). A revision's cash
//! is that of the end of its day: the cash moved by the fills of the later kept days and of the
//! current day is taken out of the accounts' fill flows ([`ViewCtx::later_flows`]); the transfers
//! are those of the moment the revision is written.
//!
//! A corrected close is written to the WAL as an `Adjustment` record; a close that was a manual
//! mark at the rollover is never corrected from quotes. A late fill also writes a `revise` record
//! for the client target of its account and symbol that expired on a rebuilt day, when the day's
//! buy and sell totals changed (`Engine::revise_targets`); a corrected close changes no totals
//! and writes none.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use chrono::{DateTime, Datelike, NaiveDate, Utc};
use kunlun_common::market::{Market, MarketParams, Price};
use kunlun_common::position::{MarkKind, MarkPrice, SymbolKey};
use serde_json::{json, Value};
use tracing::{error, info};

use super::actor::Engine;
use super::book::{ClassBook, Ledger, LedgerError, RollOutcome};
use super::calc::{MarkSource, SymMarks};
use super::drawdown::Extremes;
use crate::funding::cash_settled;
use crate::metrics::PositionMetrics;
use crate::query::views::{self, LaterFlows, PnlFilter, ViewCtx, NO_LATER_FLOWS};
use crate::store::dto::ranges_of;
use crate::store::eod::{self, EodWrite};
use crate::store::wal::{AdjustmentRec, CloseDto, RolloverRec, WalRecord};

/// Kind of the close correction in an `Adjustment` record.
pub const ADJUST_CLOSE: &str = "close";

/// `YYYYMMDD` key of a date.
pub fn date_key(d: NaiveDate) -> u32 {
    (d.year() as u32) * 10_000 + d.month() * 100 + d.day()
}

/// Date of a `YYYYMMDD` key.
pub fn key_date(day: u32) -> Option<NaiveDate> {
    NaiveDate::from_ymd_opt((day / 10_000) as i32, (day / 100) % 100, day % 100)
}

/// Calendar days from `from` to `to` (both `YYYYMMDD`).
pub fn days_between(from: u32, to: u32) -> Option<i64> {
    Some((key_date(to)? - key_date(from)?).num_days())
}

/// Trading day of a market at `now` once `grace` has passed after its cutoff.
pub fn effective_day(params: &MarketParams, now: DateTime<Utc>, grace: Duration) -> Option<u32> {
    let at = now - chrono::Duration::from_std(grace).ok()?;
    params.trading_date(at).ok().map(date_key)
}

/// The end-of-day marks and revision of one kept ended day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EodDayState {
    /// Closes frozen at the rollover, or corrected since.
    pub closes: BTreeMap<SymbolKey, Price>,
    /// Previous closes the day was measured against.
    pub prev_closes: BTreeMap<SymbolKey, Price>,
    /// Symbols whose close was a manual mark.
    pub manual: BTreeSet<SymbolKey>,
    /// Newest end-of-day revision written (0: the export of the rollover).
    pub revision: u32,
}

/// Whether two prices have the same value, whatever their decimal places.
pub fn same_price(a: &Price, b: &Price) -> bool {
    kunlun_common::position::Amount::per_unit(a) == kunlun_common::position::Amount::per_unit(b)
}

/// Marks of an end-of-day export: `M` is the close, `M_prev` the previous close (or the close
/// when there is none).
struct CloseMarks<'a> {
    closes: &'a BTreeMap<SymbolKey, Price>,
    prev: &'a BTreeMap<SymbolKey, Price>,
}

/// What one end-of-day export is made of.
struct EodInput<'a> {
    market: Market,
    day: u32,
    revision: u32,
    version: u64,
    now_us: i64,
    cause: &'a str,
    closes: &'a BTreeMap<SymbolKey, Price>,
    prev: &'a BTreeMap<SymbolKey, Price>,
    extremes: &'a Extremes,
    /// The cash moved by the fills booked after the day ([`ViewCtx::later_flows`]).
    later_flows: &'a LaterFlows,
}

/// The cash the fills of the book `b`'s day moved: sells minus buys, minus fee and tax (what
/// [`crate::funding::FundingBook::on_fill`] books for them).
fn day_flows(b: &ClassBook) -> kunlun_common::position::Amount {
    b.legs.sell_amt - b.legs.buy_amt - b.fee - b.tax
}

impl MarkSource for CloseMarks<'_> {
    fn marks(&self, sym: &SymbolKey) -> SymMarks {
        let m = self.closes.get(sym).copied();
        let prev = self.prev.get(sym).copied();
        match (m, prev) {
            (Some(m), Some(p)) => SymMarks::new(m, p),
            (Some(m), None) => SymMarks::new(m, m),
            (None, Some(p)) => SymMarks::new(p, p),
            (None, None) => SymMarks::new(Price::ZERO, Price::ZERO),
        }
    }
}

impl Engine {
    /// Roll every market whose trading day moved on the clock; a market that has a day waits
    /// while a pass over reply's FIX log runs.
    pub fn check_days(&mut self) {
        let now = self.now();
        let reconciling = self.reconcile_running();
        for market in Market::ALL {
            let params = self.settings.params(market);
            let Some(target) = effective_day(&params, now, self.settings.grace) else {
                continue;
            };
            match self.ledger.day(market) {
                Some(d) if target > d && reconciling => PositionMetrics::inc(&self.metrics.rollovers_deferred),
                Some(d) if target <= d => {}
                _ => self.rollover(market, target, "clock"),
            }
        }
    }

    /// Previous closes of the symbols of `closes` and of the books of `market`.
    fn prev_closes_of(&self, market: Market, closes: &BTreeMap<SymbolKey, Price>) -> BTreeMap<SymbolKey, Price> {
        let mut syms: BTreeSet<SymbolKey> = closes.keys().cloned().collect();
        syms.extend(
            self.ledger
                .books()
                .filter(|(k, _, _)| k.market() == market)
                .map(|(k, _, _)| k.sym),
        );
        syms.into_iter()
            .filter_map(|s| self.marks.prev_close(&s).map(|p| (s, p)))
            .collect()
    }

    /// Move `market` to trading day `to_day` (see the module documentation); nothing happens
    /// when the market is already on or after it.
    pub fn rollover(&mut self, market: Market, to_day: u32, cause: &str) {
        let from = self.ledger.day(market);
        if from.is_some_and(|d| d >= to_day) {
            return;
        }
        let now_us = self.now_us();
        let (closes, extremes) = match from {
            Some(day) => {
                let held: Vec<SymbolKey> = self
                    .ledger
                    .books()
                    .filter(|(k, _, _)| k.market() == market)
                    .map(|(k, _, _)| k.sym)
                    .collect();
                (
                    self.marks.closes(market, day, held.iter(), now_us),
                    self.marks.day_ranges(market, day),
                )
            }
            None => (Vec::new(), Extremes::new()),
        };
        if let Some(day) = from {
            let version = self.next_pnl_version();
            let close_map: BTreeMap<SymbolKey, Price> = closes.iter().cloned().collect();
            let prev = self.prev_closes_of(market, &close_map);
            let input = EodInput {
                market,
                day,
                revision: 0,
                version,
                now_us,
                cause: "rollover",
                closes: &close_map,
                prev: &prev,
                extremes: &extremes,
                later_flows: &NO_LATER_FLOWS,
            };
            self.write_eod(&self.ledger, &input);
        }
        let rec = RolloverRec {
            market,
            from_day: from,
            to_day,
            closes: closes
                .iter()
                .map(|(s, px)| CloseDto {
                    symbol: s.symbol.to_string(),
                    close: *px,
                })
                .collect(),
            extremes: ranges_of(&extremes),
            ts_us: now_us,
        };
        // The day totals of the targets that end, before the books roll.
        let expiring = self.expiring_targets(market, to_day);
        match self.apply_rollover(&rec) {
            Ok(out) => {
                self.append(&WalRecord::Rollover(rec));
                if !expiring.is_empty() {
                    self.expire_targets(market, to_day, expiring);
                }
                if from.is_none() {
                    info!(
                        "position.day: start market={} day={to_day} cause={cause}",
                        market.as_str()
                    );
                    if market == self.settings.wal_day_market && to_day > self.wal.day() {
                        self.rotate_wal(to_day);
                    }
                    return;
                }
                PositionMetrics::inc(&self.metrics.rollovers);
                info!(
                    "position.day: rollover market={} from={} to={to_day} cause={cause} books={} orders.archived={} closes={}",
                    market.as_str(),
                    from.map_or_else(|| "-".to_string(), |d| d.to_string()),
                    out.books,
                    out.archived_orders.len(),
                    closes.len()
                );
            }
            Err(e) => {
                error!(
                    "position.day: rollover.failed market={} to={to_day} err=\"{e}\"",
                    market.as_str()
                );
                return;
            }
        }
        self.verify();
        if market == self.settings.wal_day_market && to_day > self.wal.day() {
            self.rotate_wal(to_day);
        } else {
            self.write_snapshot("rollover");
        }
    }

    /// Apply a rollover record: books, drawdown windows (the record's ranges are their adverse
    /// points, its closes their close points), rollup, kept days, marks and the bars of the ended
    /// day, and kept orders (never the client targets: their expiries are records of their own).
    pub(crate) fn apply_rollover(&mut self, rec: &RolloverRec) -> Result<RollOutcome, LedgerError> {
        let closes: Vec<(SymbolKey, Price)> = rec
            .closes
            .iter()
            .map(|c| (SymbolKey::new(rec.market, &c.symbol), c.close))
            .collect();
        let close_map: BTreeMap<SymbolKey, Price> = closes.iter().cloned().collect();
        let out = self.ledger.roll(rec.market, rec.to_day, &close_map, &rec.extremes())?;
        if let Some(from) = rec.from_day {
            let prev_closes = self.prev_closes_of(rec.market, &close_map);
            let manual = close_map
                .keys()
                .filter(|s| self.marks.manual().contains_key(*s))
                .cloned()
                .collect();
            if self.ledger.kept_day(rec.market, from).is_some() {
                self.eod_days.insert(
                    (rec.market, from),
                    EodDayState {
                        closes: close_map,
                        prev_closes,
                        manual,
                        revision: 0,
                    },
                );
            }
            let ledger = &self.ledger;
            self.eod_days
                .retain(|(m, d), _| *m != rec.market || ledger.kept_day(*m, *d).is_some());
            self.marks.roll(rec.market, &closes, rec.ts_us);
            self.marks.drop_bars(rec.market, from);
            self.quote_fresh.retain(|s| s.market != rec.market);
        }
        self.poll.on_rollover(rec.market);
        if let Some(d) = self.dirty() {
            d.on_everything();
        }
        if let (Some(day), false) = (out.from_day, out.archived_orders.is_empty()) {
            let days = self.archive.entry(rec.market).or_default();
            days.entry(day).or_default().extend(out.archived_orders.iter().cloned());
            while days.len() > self.settings.keep_order_days.max(1) {
                days.pop_first();
            }
        }
        Ok(out)
    }

    /// Write the end-of-day export `input` describes from the books of `ledger`: the final figures
    /// of the day at the closes (the drawdown with the day's ranges), with its revision and export
    /// version. Returns whether a file was written (an existing revision is kept).
    fn write_eod(&self, ledger: &Ledger, input: &EodInput<'_>) -> bool {
        let (market, day, now_us) = (input.market, input.day, input.now_us);
        let marks = CloseMarks {
            closes: input.closes,
            prev: input.prev,
        };
        let mark_of = |s: &SymbolKey| {
            input.closes.get(s).map(|p| MarkPrice {
                price: *p,
                kind: MarkKind::Close,
                ts_us: now_us,
                stale: false,
            })
        };
        let scale_of = |s: &SymbolKey| self.settings.price_scale(s);
        let session_of = |m: Market, d: u32| self.session_of(m, d);
        let ctx = ViewCtx {
            ledger,
            marks: &marks,
            mark_of: &mark_of,
            scale_of: &scale_of,
            funding: &self.funding,
            ranges: input.extremes,
            at_close: true,
            session_of: &session_of,
            later_flows: input.later_flows,
        };
        let filter = PnlFilter {
            market: Some(market),
            ..PnlFilter::default()
        };
        let mut rows: Vec<Value> = views::lot_rows(&ctx, &filter, Some(day));
        for level in kunlun_common::position::PnlLevel::ALL {
            rows.extend(views::pnl_rows(&ctx, level, &filter).into_iter().map(|mut r| {
                if let Value::Object(m) = &mut r {
                    m.insert("kind".into(), Value::from("pnl"));
                }
                r
            }));
        }
        let totals = views::pnl_rows(&ctx, kunlun_common::position::PnlLevel::Total, &filter);
        let lots = rows
            .iter()
            .filter(|r| r.get("kind").and_then(Value::as_str) == Some("lot"))
            .count();
        let summary = json!({
            "market": market.as_str(),
            "trading_day": day,
            "revision": input.revision,
            "version": input.version,
            "cause": input.cause,
            "created_us": now_us,
            "closes": input.closes
                .iter()
                .map(|(s, p)| json!({ "symbol": s.symbol.as_ref(), "close": p.to_string(), "prev_close": crate::engine::actor::price_json(input.prev.get(s).copied()) }))
                .collect::<Vec<_>>(),
            "extremes": input.extremes
                .iter()
                .map(|(s, r)| json!({ "symbol": s.symbol.as_ref(), "low": r.low.to_string(), "high": r.high.to_string() }))
                .collect::<Vec<_>>(),
            "session": self.session_of(market, day),
            "totals": totals,
            "rows": rows.len(),
            "lots": lots,
        });
        let revision = input.revision;
        match eod::write_revision(&self.settings.data_dir, market, day, revision, &rows, &summary) {
            Ok(EodWrite::Written(p)) => {
                info!(
                    "position.eod: written market={} day={day} revision={revision} cause={} rows={} path=\"{}\"",
                    market.as_str(),
                    input.cause,
                    rows.len(),
                    p.display()
                );
                if let Some(x) = &self.export {
                    x.shared.eod_written();
                }
                true
            }
            Ok(EodWrite::Exists(p)) => {
                info!(
                    "position.eod: kept market={} day={day} revision={revision} path=\"{}\"",
                    market.as_str(),
                    p.display()
                );
                false
            }
            Err(e) => {
                error!(
                    "position.eod: failed market={} day={day} revision={revision} err=\"{e}\"",
                    market.as_str()
                );
                false
            }
        }
    }

    /// Write the next end-of-day revision of the kept day `day` of `market` from its books, marks,
    /// and frozen price ranges as they are now; nothing when the day is not kept, or the
    /// revision's file exists (written before a restart).
    pub(crate) fn revise_eod(&mut self, market: Market, day: u32, cause: &str) {
        let Some(ledger) = self.ledger.day_ledger(market, day) else {
            return;
        };
        let extremes = self.ledger.kept_extremes(market, day);
        let Some(state) = self.eod_days.get_mut(&(market, day)) else {
            return;
        };
        state.revision = state.revision.saturating_add(1);
        let (revision, closes, prev) = (state.revision, state.closes.clone(), state.prev_closes.clone());
        if eod::revision_rows_path(&self.settings.data_dir, market, day, revision).exists() {
            return;
        }
        let version = self.next_pnl_version();
        let later_flows = self.flows_after(market, day);
        let input = EodInput {
            market,
            day,
            revision,
            version,
            now_us: self.now_us(),
            cause,
            closes: &closes,
            prev: &prev,
            extremes: &extremes,
            later_flows: &later_flows,
        };
        if self.write_eod(&ledger, &input) {
            PositionMetrics::inc(&self.metrics.eod_revisions);
        }
    }

    /// The cash the fills of `market` booked after its kept day `day` moved, per (account,
    /// currency): those of the books of its later kept days and of its current day; none for a
    /// market whose fills move no cash (FX, on margin).
    pub(crate) fn flows_after(&self, market: Market, day: u32) -> LaterFlows {
        let mut out = LaterFlows::new();
        if !cash_settled(market) {
            return out;
        }
        for d in self.ledger.kept_days(market).into_iter().filter(|d| *d > day) {
            for p in self
                .ledger
                .kept_day(market, d)
                .into_iter()
                .flat_map(|h| h.positions.values())
            {
                for b in p.classes.values() {
                    *out.entry((p.account, p.ccy)).or_default() += day_flows(b);
                }
            }
        }
        for (k, ccy, b) in self
            .ledger
            .books()
            .filter(|(k, _, b)| k.market() == market && b.day > day)
        {
            *out.entry((k.account, ccy)).or_default() += day_flows(b);
        }
        out
    }

    /// Apply an adjustment record: a corrected close of a kept day becomes its close (in the
    /// ledger too, whose drawdown windows take every close from that day on again), the previous
    /// close of the next kept day (or of the current day when there is none), and new end-of-day
    /// revisions of the days it changed: the corrected day and every kept day after it.
    pub(crate) fn apply_adjustment(&mut self, rec: &AdjustmentRec) -> Result<(), String> {
        if rec.kind != ADJUST_CLOSE {
            return Err(format!("unknown adjustment {:?}", rec.kind));
        }
        let sym = SymbolKey::new(rec.market, &rec.symbol);
        let Some(state) = self.eod_days.get_mut(&(rec.market, rec.day)) else {
            return Err(format!("{} day {} is not kept", rec.market, rec.day));
        };
        state.closes.insert(sym.clone(), rec.close);
        self.ledger.correct_close(&sym, rec.day, rec.close);
        let later: Vec<u32> = self
            .eod_days
            .range((rec.market, rec.day.saturating_add(1))..=(rec.market, u32::MAX))
            .map(|(k, _)| k.1)
            .collect();
        match later.first().and_then(|d| self.eod_days.get_mut(&(rec.market, *d))) {
            Some(next) => {
                next.prev_closes.insert(sym.clone(), rec.close);
            }
            None => self.marks.correct_prev_close(&sym, rec.close, rec.ts_us),
        }
        self.revise_eod(rec.market, rec.day, "remark");
        for d in later {
            self.revise_eod(rec.market, d, "remark");
        }
        if let Some(d) = self.dirty() {
            d.on_mark(&sym);
        }
        Ok(())
    }

    /// Correct the close of `sym` on the kept day `day` to `px` when it differs from the close
    /// frozen at the rollover, the close was not a manual mark, and some book held the symbol on
    /// that day; returns whether it was corrected.
    pub(crate) fn remark(&mut self, sym: &SymbolKey, day: u32, px: Price) -> bool {
        let Some(state) = self.eod_days.get(&(sym.market, day)) else {
            return false;
        };
        if state.manual.contains(sym) || state.closes.get(sym).is_some_and(|c| same_price(c, &px)) {
            return false;
        }
        let held = self
            .ledger
            .kept_day(sym.market, day)
            .is_some_and(|h| h.positions.keys().any(|(_, s)| s == sym));
        if !held {
            return false;
        }
        let rec = AdjustmentRec {
            kind: ADJUST_CLOSE.to_string(),
            market: sym.market,
            symbol: sym.symbol.to_string(),
            day,
            close: px,
            ts_us: self.now_us(),
        };
        let was = state.closes.get(sym).copied();
        match self.apply_adjustment(&rec) {
            Ok(()) => {
                self.append(&WalRecord::Adjustment(rec));
                PositionMetrics::inc(&self.metrics.remarks);
                info!(
                    "position.day: remark market={} day={day} symbol={} close={px} was={}",
                    sym.market.as_str(),
                    sym.symbol,
                    was.map_or_else(|| "-".to_string(), |p| p.to_string())
                );
                true
            }
            Err(e) => {
                error!(
                    "position.day: remark.failed market={} day={day} symbol={} err=\"{e}\"",
                    sym.market.as_str(),
                    sym.symbol
                );
                false
            }
        }
    }

    /// The kept order lists of the days of `market` in `days` take the orders of the ledger's
    /// kept days (after those days were rebuilt).
    pub(crate) fn sync_archive(&mut self, market: Market, days: &[u32]) {
        let ledger = &self.ledger;
        let Some(kept) = self.archive.get_mut(&market) else {
            return;
        };
        for d in days {
            if let (Some(orders), Some(h)) = (kept.get_mut(d), ledger.kept_day(market, *d)) {
                *orders = h.orders.values().cloned().collect();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn date_keys() {
        let d = NaiveDate::from_ymd_opt(2026, 10, 30).unwrap();
        assert_eq!(date_key(d), 20261030);
        assert_eq!(key_date(20261030), Some(d));
        assert_eq!(key_date(20261340), None);
        assert_eq!(days_between(20261029, 20261102), Some(4));
        assert_eq!(days_between(20261030, 20261030), Some(0));
    }

    #[test]
    fn effective_day_waits_for_the_grace_period() {
        let fx = MarketParams::fx_default();
        // 2026-10-30 17:02 New York (EDT, UTC-4) = 21:02 UTC: past the cutoff, inside a 5-minute grace.
        let at = DateTime::parse_from_rfc3339("2026-10-30T21:02:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(effective_day(&fx, at, Duration::from_secs(300)), Some(20261030));
        assert_eq!(effective_day(&fx, at, Duration::ZERO), Some(20261031));
        let later = at + chrono::Duration::minutes(4);
        assert_eq!(effective_day(&fx, later, Duration::from_secs(300)), Some(20261031));
        let cna = MarketParams::cna_default();
        // 2026-10-30 16:01 UTC = 00:01 Shanghai on the 31st.
        let at = DateTime::parse_from_rfc3339("2026-10-30T16:01:00Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(effective_day(&cna, at, Duration::ZERO), Some(20261031));
        assert_eq!(effective_day(&cna, at, Duration::from_secs(300)), Some(20261030));
    }
}
