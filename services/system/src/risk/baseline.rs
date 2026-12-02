//! The baseline of a risk day: the cash and positions every account starts the day from, as the
//! position service had them once it applied the funding of the day's first publication.
//!
//! ```text
//! account ─K7 0x01 {"action":"risk_baseline","day":D,"generation":G,"markets":[…]}─► here
//!   1. the day held already covers the markets            → the stored baseline
//!   2. a new day: wait until the position service applied a funding view of generation ≥ G
//!      (baseline_ack_timeout_ms)                          → otherwise not_ready
//!   3. K27 0x17 cash and symbol rows of every fund, at once → otherwise unavailable
//!   4. K28: risk_baseline rows (baseline_write_rows accounts per write set), one
//!      system.baseline risk_setting_event row per account and pool
//!                                                          → otherwise unavailable
//!   5. the stored baseline
//! ```
//!
//! The first baseline of a day stays: later requests of the day get it again, rows of accounts
//! already stored are not written again. A day's baseline is one write set up to
//! `baseline_write_rows` accounts; when a write set of a larger one fails, the next request reads
//! again and stores the accounts still missing. A request naming a market the stored day lacks adds that
//! market's positions as read then (each with its own `synced_us`); the cash stays the morning's.
//! A request for a day older than the one held is refused. The answer carries the positions of
//! the requested markets only, and every account the position service books cash or positions
//! for.
//!
//! Log events: `system.risk: baseline.stored|baseline.built|baseline.extended|baseline.not_ready|baseline.unavailable|baseline.refused`.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use kunlun_common::account_id::FullAccount;
use kunlun_common::directory::DirectoryView;
use kunlun_common::manager::model::{
    risk_baseline_key, RiskAdjustments, RiskLimitBase, RiskTargetKind, RISK_OP_BASELINE,
};
use kunlun_common::market::Market;
use kunlun_common::position::admin::{CashQuery, PnlQuery, PnlRow, PositionFilter};
use kunlun_common::position::{Amount, FundScope, PnlLevel, PositionAdminAnswer, PositionAdminQuery};
use kunlun_common::risk::{
    BaselineAccount, BaselineCash, BaselinePosition, RiskBaseline, RiskBaselineReply, RiskBaselineRequest, RiskDay,
    RiskMode,
};
use kunlun_common::system_store::{Row, TableRows};
use kunlun_risk::Validator;
use serde_json::{json, Value};
use tracing::{info, warn};

use super::events::{limit_state, EventRow, T_RISK_EVENT};
use super::projection::Projection;
use super::{basis_for, Risk};
use crate::position_link::PositionLink;
use crate::store::actor::now_us;
use crate::store::ulid::new_ulid;
use crate::store::{Audit, Caller, Change, Notice, PrepareFn, Prepared, State, WriteCtx};

/// Table of the baselines.
pub const T_RISK_BASELINE: &str = "risk_baseline";

/// How often a baseline request looks at the position service's acknowledgments while it waits.
const ACK_POLL: Duration = Duration::from_millis(50);

/// One `risk_baseline` row: one account on one risk day.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineRow {
    /// Risk day.
    pub day: RiskDay,
    /// The account's cash and positions (`fund_code` set).
    pub account: BaselineAccount,
    /// Markets whose positions the row holds.
    pub markets: Vec<Market>,
    /// The account service's mode of each market, as its request named them.
    pub modes: BTreeMap<Market, RiskMode>,
    /// The publication that started the day.
    pub generation: u64,
    /// The `funding` generation the position service had applied when the rows were read.
    pub funding_generation: u64,
    /// When the cash was read.
    pub synced_us: i64,
}

fn text<'a>(row: &'a Row, k: &str) -> Result<&'a str, String> {
    row.get(k)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{T_RISK_BASELINE}.{k} is missing"))
}

fn uint(row: &Row, k: &str) -> Result<u64, String> {
    row.get(k)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("{T_RISK_BASELINE}.{k} is missing"))
}

impl BaselineRow {
    /// The row of the table.
    pub fn to_row(&self) -> Row {
        let a = &self.account;
        let row = json!({
            "day": self.day.to_string(),
            "full_account": a.full_account.to_string(),
            "fund_code": a.fund_code.clone().unwrap_or_else(|| a.full_account.fund_str().to_string()),
            "cash_json": a.cash,
            "positions_json": a.positions,
            "markets": self.markets,
            "modes": (!self.modes.is_empty()).then_some(&self.modes),
            "reply_seq_hwm": a.reply_seq_hwm.and_then(|v| i64::try_from(v).ok()),
            "generation": self.generation,
            "funding_generation": self.funding_generation,
            "synced_us": self.synced_us,
        });
        match row {
            Value::Object(m) => m,
            _ => Row::new(),
        }
    }

    /// The record of a stored row.
    pub fn from_row(row: &Row) -> Result<Self, String> {
        let day: RiskDay = text(row, "day")?.parse()?;
        let full: FullAccount = text(row, "full_account")?
            .parse()
            .map_err(|e| format!("{T_RISK_BASELINE}.full_account: {e}"))?;
        let parse = |k: &str| -> Result<Value, String> { Ok(row.get(k).cloned().unwrap_or(Value::Null)) };
        let cash: Vec<BaselineCash> =
            serde_json::from_value(parse("cash_json")?).map_err(|e| format!("{T_RISK_BASELINE}.cash_json: {e}"))?;
        let positions: Vec<BaselinePosition> = serde_json::from_value(parse("positions_json")?)
            .map_err(|e| format!("{T_RISK_BASELINE}.positions_json: {e}"))?;
        let markets: Vec<Market> =
            serde_json::from_value(parse("markets")?).map_err(|e| format!("{T_RISK_BASELINE}.markets: {e}"))?;
        let modes: BTreeMap<Market, RiskMode> = match row.get("modes") {
            None | Some(Value::Null) => BTreeMap::new(),
            Some(v) => serde_json::from_value(v.clone()).map_err(|e| format!("{T_RISK_BASELINE}.modes: {e}"))?,
        };
        Ok(Self {
            day,
            account: BaselineAccount {
                full_account: full,
                fund_code: Some(text(row, "fund_code")?.to_string()),
                cash,
                positions,
                reply_seq_hwm: row.get("reply_seq_hwm").and_then(Value::as_u64),
            },
            markets,
            modes,
            generation: uint(row, "generation")?,
            funding_generation: uint(row, "funding_generation")?,
            synced_us: row
                .get("synced_us")
                .and_then(Value::as_i64)
                .ok_or_else(|| format!("{T_RISK_BASELINE}.synced_us is missing"))?,
        })
    }
}

/// Rows of one day written together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaselineWrite {
    /// Risk day.
    pub day: RiskDay,
    /// The rows, whole.
    pub rows: Vec<BaselineRow>,
}

/// The baseline of the newest risk day kunlun-system holds.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Baselines {
    day: Option<RiskDay>,
    rows: BTreeMap<FullAccount, BaselineRow>,
}

/// The baseline of one day as the checks and views read it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DayBaseline {
    /// Risk day.
    pub day: RiskDay,
    /// Markets whose positions every row holds.
    pub markets: Vec<Market>,
    /// The account service's modes.
    pub modes: BTreeMap<Market, RiskMode>,
    /// The publication that started the day.
    pub generation: u64,
    /// The `funding` generation the position service had applied.
    pub funding_generation: u64,
    /// When the rows were read.
    pub synced_us: i64,
}

impl Baselines {
    /// The baseline of stored rows (the newest day among them).
    pub fn from_rows(rows: Vec<BaselineRow>) -> Self {
        let mut b = Self::default();
        if let Some(day) = rows.iter().map(|r| r.day).max() {
            b.day = Some(day);
            b.rows = rows
                .into_iter()
                .filter(|r| r.day == day)
                .map(|r| (r.account.full_account, r))
                .collect();
        }
        b
    }

    /// Applies a confirmed write: rows of a newer day replace the day held, rows of the day held
    /// replace theirs, rows of an older day are ignored.
    pub fn apply(&mut self, w: &BaselineWrite) {
        match self.day {
            Some(d) if d > w.day => return,
            Some(d) if d == w.day => {}
            _ => {
                self.day = Some(w.day);
                self.rows.clear();
            }
        }
        for r in &w.rows {
            self.rows.insert(r.account.full_account, r.clone());
        }
    }

    /// The day held.
    pub fn day(&self) -> Option<RiskDay> {
        self.day
    }

    /// The rows of the day held, by account.
    pub fn rows(&self) -> impl Iterator<Item = &BaselineRow> {
        self.rows.values()
    }

    /// The row of `account` on `day`.
    pub fn row(&self, day: RiskDay, account: &FullAccount) -> Option<&BaselineRow> {
        (self.day == Some(day)).then(|| self.rows.get(account)).flatten()
    }

    /// The baseline of `day`, when it is the day held and has rows.
    pub fn of(&self, day: RiskDay) -> Option<DayBaseline> {
        if self.day != Some(day) {
            return None;
        }
        let first = self.rows.values().next()?;
        let mut markets: BTreeSet<Market> = first.markets.iter().copied().collect();
        let mut modes = BTreeMap::new();
        for r in self.rows.values() {
            markets.retain(|m| r.markets.contains(m));
            modes.extend(r.modes.iter().map(|(m, x)| (*m, *x)));
        }
        Some(DayBaseline {
            day,
            markets: Market::ALL.into_iter().filter(|m| markets.contains(m)).collect(),
            modes,
            generation: first.generation,
            funding_generation: first.funding_generation,
            synced_us: first.synced_us,
        })
    }
}

/// What a baseline request gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaselineAnswer {
    /// An answer of the protocol.
    Reply(RiskBaselineReply),
    /// A refusal (`{"ok":false,"error":…}`): a request this kunlun-system cannot serve.
    Refused(String),
}

/// What the store holds for a request.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Held {
    /// Nothing of the day.
    Nothing,
    /// The day, without these of the requested markets.
    Missing(Vec<Market>),
    /// The day with every requested market.
    All,
    /// A newer day.
    Newer(RiskDay),
}

fn held(state: &State, req: &RiskBaselineRequest) -> Held {
    let b = state.baselines();
    match b.day() {
        Some(d) if d > req.day => Held::Newer(d),
        Some(d) if d == req.day => match b.of(d) {
            Some(day) => {
                let missing: Vec<Market> = req
                    .markets
                    .iter()
                    .copied()
                    .filter(|m| !day.markets.contains(m))
                    .collect();
                if missing.is_empty() {
                    Held::All
                } else {
                    Held::Missing(missing)
                }
            }
            None => Held::Nothing,
        },
        _ => Held::Nothing,
    }
}

/// The answer of `req` from the rows held; `fallback` is the day of a read without any account.
fn answer_of(state: &State, req: &RiskBaselineRequest, fallback: Option<&DayBaseline>) -> RiskBaselineReply {
    let b = state.baselines();
    let day = b.of(req.day).or_else(|| fallback.cloned());
    let accounts = if b.day() == Some(req.day) {
        b.rows()
            .map(|r| {
                let mut a = r.account.clone();
                a.positions.retain(|p| req.markets.contains(&p.market));
                a
            })
            .collect()
    } else {
        Vec::new()
    };
    let (generation, funding_generation, synced_us) = day.map_or((req.generation, 0, now_us()), |d| {
        (d.generation, d.funding_generation, d.synced_us)
    });
    let mut markets = req.markets.clone();
    markets.sort();
    RiskBaselineReply::Ok(RiskBaseline {
        day: req.day,
        generation,
        funding_generation,
        synced_us,
        markets,
        accounts,
    })
}

/// `trade_class` of a symbol row (0, the cash class, when absent).
fn trade_class(r: &PnlRow) -> u64 {
    r.extra.get("trade_class").and_then(Value::as_u64).unwrap_or(0)
}

/// The cash-class position of a symbol row of one of `markets`.
fn position_of(r: &PnlRow, markets: &[Market], synced_us: Option<i64>) -> Option<(FullAccount, BaselinePosition)> {
    let account = r.full_account?;
    if !markets.contains(&r.market) || trade_class(r) != 0 {
        return None;
    }
    let symbol = r.extra.get("symbol").and_then(Value::as_str)?.to_string();
    let qty = r.extra.get("qty").and_then(Value::as_i64).unwrap_or(0);
    let q_open = r.extra.get("q_open").and_then(Value::as_i64).unwrap_or(0);
    Some((
        account,
        BaselinePosition {
            market: r.market,
            symbol,
            qty,
            q_open,
            synced_us,
        },
    ))
}

/// The rows of a new day from the position service's cash and symbol answers.
fn rows_of(
    req: &RiskBaselineRequest,
    cash: &PositionAdminAnswer,
    syms: &PositionAdminAnswer,
    funding_generation: u64,
    synced_us: i64,
) -> Vec<BaselineRow> {
    let mut accounts: BTreeMap<FullAccount, BaselineAccount> = BTreeMap::new();
    for c in &cash.cash {
        let a = accounts
            .entry(c.full_account)
            .or_insert_with(|| empty_account(c.full_account, Some(&c.fund)));
        if a.cash_of(c.ccy).is_none() {
            a.cash.push(BaselineCash {
                ccy: c.ccy,
                cash: c.cash,
                margin: c.margin,
            });
        }
    }
    for r in &syms.rows {
        if let Some((full, p)) = position_of(r, &req.markets, None) {
            let a = accounts
                .entry(full)
                .or_insert_with(|| empty_account(full, r.fund.as_deref()));
            if a.position(p.market, &p.symbol).is_none() {
                a.positions.push(p);
            }
        }
    }
    accounts
        .into_values()
        .map(|mut a| {
            a.reply_seq_hwm = syms
                .reply_seq_hwm(&a.full_account)
                .or_else(|| cash.reply_seq_hwm(&a.full_account));
            a.positions
                .sort_by(|x, y| (x.market, &x.symbol).cmp(&(y.market, &y.symbol)));
            BaselineRow {
                day: req.day,
                account: a,
                markets: sorted(&req.markets),
                modes: req.modes.clone(),
                generation: req.generation,
                funding_generation,
                synced_us,
            }
        })
        .collect()
}

/// An account without cash or positions, of `fund` (the account's own fund code when absent).
fn empty_account(full: FullAccount, fund: Option<&str>) -> BaselineAccount {
    BaselineAccount {
        full_account: full,
        fund_code: Some(fund.map_or_else(|| full.fund_str().to_string(), str::to_string)),
        cash: Vec::new(),
        positions: Vec::new(),
        reply_seq_hwm: None,
    }
}

fn sorted(markets: &[Market]) -> Vec<Market> {
    Market::ALL.into_iter().filter(|m| markets.contains(m)).collect()
}

/// The `system.baseline` event rows of a new row: one per pool of its cash.
fn baseline_events(
    state: &State,
    validator: &Validator,
    row: &BaselineRow,
    request_id: &str,
    w: &mut WriteCtx,
) -> Vec<Row> {
    let full = row.account.full_account;
    let (markets, projection) = state.account(&full).map_or((Vec::new(), Projection::default()), |a| {
        (a.markets.clone(), Projection::of(a))
    });
    let settings = projection.for_day(row.day);
    let basis = kunlun_risk::AccountBasis {
        markets: &markets,
        baseline: Some(&row.account),
        baseline_markets: &row.markets,
        funding_adj: &settings.funding_adj,
    };
    row.account
        .cash
        .iter()
        .map(|c| {
            let after = limit_state(validator, &basis, c.ccy, settings.limit(c.ccy));
            let margin = markets
                .iter()
                .filter_map(|m| validator.rules().get(*m))
                .map(|r| r.margin_deduction(c))
                .max()
                .unwrap_or(Amount::ZERO);
            let base = RiskLimitBase {
                base_cash: c.cash,
                adjustments: RiskAdjustments {
                    margin,
                    funding_adj: settings.funding_adj(c.ccy),
                },
            };
            EventRow {
                event_id: w.seq(),
                day: row.day,
                full_account: full,
                fund_code: row
                    .account
                    .fund_code
                    .clone()
                    .unwrap_or_else(|| full.fund_str().to_string()),
                version: projection.version(),
                op: RISK_OP_BASELINE.to_string(),
                target_kind: RiskTargetKind::Limit,
                ccy: Some(c.ccy),
                market: None,
                symbol: None,
                target_key: risk_baseline_key(row.day, c.ccy),
                before: None,
                after: serde_json::to_value(after).unwrap_or(Value::Null),
                base: serde_json::to_value(base).ok(),
                reason: None,
                caller: Caller::system(),
                request_id: request_id.to_string(),
                created_us: w.now_us,
            }
            .to_row()
        })
        .collect()
}

impl Risk {
    /// Answers a `risk_baseline` request (see the module documentation).
    pub async fn serve_baseline(&self, req: &RiskBaselineRequest) -> BaselineAnswer {
        let answer = self.baseline_answer(req).await;
        let label = match &answer {
            BaselineAnswer::Reply(RiskBaselineReply::Ok(_)) => None,
            BaselineAnswer::Reply(RiskBaselineReply::NotReady { .. }) => Some("not_ready"),
            BaselineAnswer::Reply(RiskBaselineReply::Unavailable { .. }) => Some("unavailable"),
            BaselineAnswer::Refused(_) => Some("refused"),
        };
        if let Some(l) = label {
            self.metrics().risk_baselines.inc(l);
        }
        if let BaselineAnswer::Refused(why) = &answer {
            warn!(
                "system.risk: baseline.refused day={} gen={} svc={} err=\"{why}\"",
                req.day, req.generation, req.service
            );
        }
        answer
    }

    async fn baseline_answer(&self, req: &RiskBaselineRequest) -> BaselineAnswer {
        if let Err(e) = req.validate() {
            return BaselineAnswer::Refused(format!("invalid risk_baseline request: {e}"));
        }
        let Some(link) = self.position().cloned() else {
            return BaselineAnswer::Refused(
                "kunlun-system does not read kunlun-position ([position_query] enabled = false)".into(),
            );
        };
        if self.directory().is_none() {
            return BaselineAnswer::Refused(
                "kunlun-system does not publish the directory ([directory] enabled = false)".into(),
            );
        }
        let retry_after_ms = self.options().retry_after_ms;
        let unavailable = || BaselineAnswer::Reply(RiskBaselineReply::Unavailable { retry_after_ms });
        let first = self.held(req);
        match first {
            Held::Newer(d) => {
                return BaselineAnswer::Refused(format!(
                    "risk day {} is older than the risk day {d} kunlun-system holds",
                    req.day
                ));
            }
            Held::All => {
                self.metrics().risk_baselines.inc("stored");
                info!(
                    "system.risk: baseline.stored day={} markets={:?} svc={}",
                    req.day, req.markets, req.service
                );
                return BaselineAnswer::Reply(answer_of(&self.store().read(), req, None));
            }
            Held::Nothing if !self.wait_funding(req.generation).await => {
                info!(
                    "system.risk: baseline.not_ready day={} gen={} waited.ms={}",
                    req.day,
                    req.generation,
                    self.options().ack_timeout.as_millis()
                );
                return BaselineAnswer::Reply(RiskBaselineReply::NotReady { retry_after_ms });
            }
            _ => {}
        }
        if !self.store_writable() {
            info!(
                "system.risk: baseline.unavailable day={} cause=store mode={:?}",
                req.day,
                self.store().mode().mode
            );
            return unavailable();
        }
        let _build = self.lock_build().await;
        let now = self.held(req);
        let fallback = match now {
            Held::Newer(d) => {
                return BaselineAnswer::Refused(format!(
                    "risk day {} is older than the risk day {d} kunlun-system holds",
                    req.day
                ));
            }
            Held::All => None,
            Held::Nothing => match self.build_day(&link, req).await {
                Ok(day) => day,
                Err(why) => {
                    warn!("system.risk: baseline.unavailable day={} cause=\"{why}\"", req.day);
                    return unavailable();
                }
            },
            Held::Missing(markets) => match self.add_markets(&link, req, &markets).await {
                Ok(()) => None,
                Err(why) => {
                    warn!(
                        "system.risk: baseline.unavailable day={} markets={markets:?} cause=\"{why}\"",
                        req.day
                    );
                    return unavailable();
                }
            },
        };
        let state = self.store().read();
        match held(&state, req) {
            Held::All => BaselineAnswer::Reply(answer_of(&state, req, None)),
            Held::Nothing if fallback.is_some() => BaselineAnswer::Reply(answer_of(&state, req, fallback.as_ref())),
            _ => unavailable(),
        }
    }

    /// What the store holds for `req`; a day not stored whole counts as nothing held.
    fn held(&self, req: &RiskBaselineRequest) -> Held {
        let h = held(&self.store().read(), req);
        if *self.partial() == Some(req.day) && matches!(h, Held::All | Held::Missing(_)) {
            return Held::Nothing;
        }
        h
    }

    /// Waits until the position service applied a `funding` view of at least `generation`.
    async fn wait_funding(&self, generation: u64) -> bool {
        let Some(dir) = self.directory() else {
            return false;
        };
        let deadline = Instant::now() + self.options().ack_timeout;
        loop {
            if dir
                .subscribers()
                .applied_generation(DirectoryView::Funding)
                .is_some_and(|g| g >= generation)
            {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(ACK_POLL.min(deadline.saturating_duration_since(Instant::now()))).await;
        }
    }

    fn applied_funding(&self) -> u64 {
        self.directory()
            .and_then(|d| d.subscribers().applied_generation(DirectoryView::Funding))
            .unwrap_or(0)
    }

    /// Reads and stores a new day; `Some(day)` when the position service books nothing (no row
    /// is stored, the answer is empty).
    async fn build_day(&self, link: &PositionLink, req: &RiskBaselineRequest) -> Result<Option<DayBaseline>, String> {
        let mut tries = 0;
        let (cash, syms, funding_generation) = loop {
            let before = self.applied_funding();
            let cash_q = PositionAdminQuery::Cash(CashQuery {
                request_id: link.query_id(),
                funds: FundScope::All,
                account: None,
                ccy: None,
            });
            let sym_q = PositionAdminQuery::Pnl(PnlQuery {
                request_id: link.query_id(),
                level: PnlLevel::Symbol,
                funds: FundScope::All,
                filter: PositionFilter::default(),
            });
            let (cash, syms) = tokio::join!(link.ask(&cash_q), link.ask(&sym_q));
            let (cash, syms) = (cash.map_err(|e| e.to_string())?, syms.map_err(|e| e.to_string())?);
            let after = self.applied_funding();
            tries += 1;
            // A funding view applied while the rows were read leaves it unclear which of its
            // transfers they hold: read again.
            if before == after || tries >= 3 {
                break (cash, syms, after.max(req.generation));
            }
        };
        let synced_us = if cash.as_of_us > 0 { cash.as_of_us } else { now_us() };
        let rows = rows_of(req, &cash, &syms, funding_generation, synced_us);
        let n = rows.len();
        self.write_rows(req.day, rows, true).await?;
        self.metrics().risk_baselines.inc("built");
        info!(
            "system.risk: baseline.built day={} gen={} funding_gen={funding_generation} accounts={n} markets={:?} synced_us={synced_us} svc={}",
            req.day,
            req.generation,
            req.markets,
            req.service
        );
        let empty = DayBaseline {
            day: req.day,
            markets: sorted(&req.markets),
            modes: req.modes.clone(),
            generation: req.generation,
            funding_generation,
            synced_us,
        };
        Ok((n == 0).then_some(empty))
    }

    /// Adds the positions of `markets` to the day held, read now.
    async fn add_markets(
        &self,
        link: &PositionLink,
        req: &RiskBaselineRequest,
        markets: &[Market],
    ) -> Result<(), String> {
        let q = PositionAdminQuery::Pnl(PnlQuery {
            request_id: link.query_id(),
            level: PnlLevel::Symbol,
            funds: FundScope::All,
            filter: PositionFilter::default(),
        });
        let syms = link.ask(&q).await.map_err(|e| e.to_string())?;
        let read_us = if syms.as_of_us > 0 { syms.as_of_us } else { now_us() };
        let mut found: BTreeMap<FullAccount, (Option<String>, Vec<BaselinePosition>)> = BTreeMap::new();
        for r in &syms.rows {
            if let Some((full, p)) = position_of(r, markets, Some(read_us)) {
                let e = found.entry(full).or_insert_with(|| (r.fund.clone(), Vec::new()));
                if !e.1.iter().any(|x| x.market == p.market && x.symbol == p.symbol) {
                    e.1.push(p);
                }
            }
        }
        let rows: Vec<BaselineRow> = {
            let state = self.store().read();
            let b = state.baselines();
            let Some(day) = b.of(req.day) else {
                return Err("the day's baseline is gone".into());
            };
            let mut rows: Vec<BaselineRow> = b
                .rows()
                .filter(|r| markets.iter().any(|m| !r.markets.contains(m)))
                .map(|r| {
                    let mut r = r.clone();
                    let add: Vec<Market> = markets.iter().copied().filter(|m| !r.markets.contains(m)).collect();
                    if let Some((_, ps)) = found.get(&r.account.full_account) {
                        r.account
                            .positions
                            .extend(ps.iter().filter(|p| add.contains(&p.market)).cloned());
                    }
                    r.markets = sorted(&[r.markets.clone(), add].concat());
                    r.modes.extend(req.modes.iter().map(|(m, x)| (*m, *x)));
                    r
                })
                .collect();
            for (full, (fund, positions)) in found {
                if b.row(req.day, &full).is_none() {
                    rows.push(BaselineRow {
                        day: req.day,
                        account: BaselineAccount {
                            full_account: full,
                            fund_code: fund.or_else(|| Some(full.fund_str().to_string())),
                            cash: Vec::new(),
                            positions,
                            reply_seq_hwm: syms.reply_seq_hwm(&full),
                        },
                        markets: sorted(&[day.markets.clone(), markets.to_vec()].concat()),
                        modes: req.modes.clone(),
                        generation: day.generation,
                        funding_generation: day.funding_generation,
                        synced_us: day.synced_us,
                    });
                }
            }
            rows
        };
        let n = rows.len();
        self.write_rows(req.day, rows, false).await?;
        self.metrics().risk_baselines.inc("extended");
        info!(
            "system.risk: baseline.extended day={} markets={markets:?} rows={n} read_us={read_us} svc={}",
            req.day, req.service
        );
        Ok(())
    }

    /// Writes `rows` in write sets of `baseline_write_rows` accounts. A new day's rows (`first`)
    /// skip accounts already stored for the day and carry their `system.baseline` events; the
    /// rows of an added market replace the stored ones.
    async fn write_rows(&self, day: RiskDay, rows: Vec<BaselineRow>, first: bool) -> Result<(), String> {
        let per = self.options().write_rows.max(1);
        let mut rest = rows;
        while !rest.is_empty() {
            let tail = rest.split_off(per.min(rest.len()));
            let chunk = std::mem::replace(&mut rest, tail);
            let prepare = self.baseline_prepare(day, chunk, first);
            if let Err(e) = self
                .store()
                .write(Caller::system(), None, RISK_OP_BASELINE, prepare)
                .await
            {
                if first {
                    *self.partial() = Some(day);
                }
                return Err(e.to_string());
            }
        }
        if first {
            *self.partial() = None;
        }
        Ok(())
    }

    fn baseline_prepare(&self, day: RiskDay, chunk: Vec<BaselineRow>, first: bool) -> PrepareFn {
        let validator = self.validator().clone();
        Box::new(move |state, w| {
            let held = state.baselines();
            let rows: Vec<BaselineRow> = if first {
                chunk
                    .into_iter()
                    .filter(|r| held.row(day, &r.account.full_account).is_none())
                    .collect()
            } else {
                chunk
            };
            if rows.is_empty() || held.day().is_some_and(|d| d > day) {
                return Ok(Prepared::unchanged(json!({ "rows": 0 })));
            }
            let request_id = new_ulid();
            let mut inserts = TableRows::new();
            if first {
                let events: Vec<Row> = rows
                    .iter()
                    .flat_map(|r| baseline_events(state, &validator, r, &request_id, w))
                    .collect();
                if !events.is_empty() {
                    inserts.insert(T_RISK_EVENT.to_string(), events);
                }
            }
            let markets: BTreeSet<Market> = rows.iter().flat_map(|r| r.markets.iter().copied()).collect();
            let summary = json!({
                "day": day.to_string(),
                "accounts": rows.len(),
                "markets": markets,
                "generation": rows[0].generation,
                "funding_generation": rows[0].funding_generation,
                "synced_us": rows[0].synced_us,
                "added": !first,
            });
            let audit = Audit::new(RISK_OP_BASELINE, format!("risk:{day}"))
                .after(&summary)
                .detail("request_id", &request_id);
            let mut p = Prepared::new(
                vec![Change::RiskBaseline(Box::new(BaselineWrite { day, rows }))],
                audit,
                summary,
            );
            p.inserts = inserts;
            Ok(p.notifying(Notice::RiskBaseline))
        })
    }
}

/// The basis of `full` on `day` from the state (its markets, baseline row and funding
/// adjustments), owned.
pub struct OwnedBasis {
    /// Markets of the account.
    pub markets: Vec<Market>,
    /// Baseline row (an empty one for an account the day's baseline does not name).
    pub baseline: Option<BaselineAccount>,
    /// Markets of the day's baseline.
    pub baseline_markets: Vec<Market>,
    /// Funding adjustments of the day.
    pub funding_adj: Vec<kunlun_common::risk::FundingAdj>,
}

impl OwnedBasis {
    /// The basis the risk crate reads.
    pub fn basis(&self) -> kunlun_risk::AccountBasis<'_> {
        basis_for(
            &self.markets,
            self.baseline.as_ref(),
            &self.baseline_markets,
            &self.funding_adj,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kunlun_common::position::Ccy;

    fn row(day: &str, full: &str, markets: &[Market]) -> BaselineRow {
        let full: FullAccount = full.parse().unwrap();
        BaselineRow {
            day: day.parse().unwrap(),
            account: BaselineAccount {
                full_account: full,
                fund_code: Some(full.fund_str().to_string()),
                cash: vec![BaselineCash {
                    ccy: Ccy::CNY,
                    cash: "1200000".parse().unwrap(),
                    margin: Amount::ZERO,
                }],
                positions: vec![BaselinePosition {
                    market: Market::CnA,
                    symbol: "600519".into(),
                    qty: 2000,
                    q_open: 2000,
                    synced_us: None,
                }],
                reply_seq_hwm: Some((7 << 32) + 5),
            },
            markets: markets.to_vec(),
            modes: BTreeMap::from([(Market::CnA, RiskMode::Shadow)]),
            generation: 41,
            funding_generation: 41,
            synced_us: 9,
        }
    }

    #[test]
    fn rows_round_trip_and_pass_the_catalog() {
        let r = row("2026-11-10", "B0010000001", &[Market::CnA]);
        let stored = r.to_row();
        kunlun_system_schema::table(T_RISK_BASELINE)
            .unwrap()
            .check_row(kunlun_system_schema::RowOp::Upsert, &stored)
            .unwrap();
        assert_eq!(
            stored["cash_json"],
            json!([{"ccy": "CNY", "cash": "1200000", "margin": "0"}])
        );
        assert_eq!(stored["reply_seq_hwm"], json!((7u64 << 32) + 5));
        assert_eq!(BaselineRow::from_row(&stored).unwrap(), r);
        let mut bare = r.clone();
        bare.modes.clear();
        bare.account.reply_seq_hwm = None;
        let stored = bare.to_row();
        assert!(stored["modes"].is_null() && stored["reply_seq_hwm"].is_null());
        assert_eq!(BaselineRow::from_row(&stored).unwrap(), bare);
    }

    #[test]
    fn a_newer_day_replaces_the_held_one_and_markets_are_the_common_ones() {
        let d1: RiskDay = "2026-11-10".parse().unwrap();
        let d2: RiskDay = "2026-11-11".parse().unwrap();
        let mut b = Baselines::from_rows(vec![
            row("2026-11-09", "B0010000001", &[Market::CnA]),
            row("2026-11-10", "B0010000001", &[Market::CnA]),
        ]);
        assert_eq!((b.day(), b.rows().count()), (Some(d1), 1));
        b.apply(&BaselineWrite {
            day: d1,
            rows: vec![row("2026-11-10", "B0010000002", &[Market::Fx, Market::CnA])],
        });
        let day = b.of(d1).unwrap();
        assert_eq!(
            (day.markets.clone(), day.generation, b.rows().count()),
            (vec![Market::CnA], 41, 2),
            "fx is not in every row"
        );
        assert!(
            b.row(d1, &"B0010000002".parse().unwrap()).is_some()
                && b.row(d2, &"B0010000002".parse().unwrap()).is_none()
        );
        b.apply(&BaselineWrite {
            day: "2026-11-09".parse().unwrap(),
            rows: vec![row("2026-11-09", "B0010000003", &[Market::CnA])],
        });
        assert_eq!(b.rows().count(), 2, "an older day is ignored");
        b.apply(&BaselineWrite {
            day: d2,
            rows: vec![row("2026-11-11", "B0010000003", &[Market::CnA, Market::Fx])],
        });
        assert_eq!(
            (b.day(), b.rows().count(), b.of(d2).unwrap().markets),
            (Some(d2), 1, vec![Market::Fx, Market::CnA])
        );
        assert!(b.of(d1).is_none());
    }
}
