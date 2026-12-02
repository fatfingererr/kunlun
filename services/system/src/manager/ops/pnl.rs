//! `pnl.fund`, `pnl.accounts`, `pnl.account_detail`, `pnl.fund_board`: PnL of the funds the user
//! reaches, read from kunlun-position over K27 ([`crate::position_link`]); `pnl.fund_days` and
//! `pnl.account_days`: the ended days of a fund or of one account, read from kunlun-data over K12;
//! and the holdings check of `account.close`.
//!
//! | Operation | Queries | Fund scope of the queries |
//! |---|---|---|
//! | `pnl.fund` | K27 `pnl` at the fund level | the given fund (E2300 unless the user reaches it), else every fund the user reaches |
//! | `pnl.accounts` | K27 `pnl` at the account level | same |
//! | `pnl.account_detail` | K27 `pnl` at the account and symbol levels, `lots`, `cash` of the account, in parallel | the account's fund (E2300 unless the user reaches it) |
//! | `pnl.fund_board` | K27 `pnl` at the fund level, `pnl` at the symbol level (`active_only` unless `all_symbols`), `cash`, in parallel | the given fund (E2300 unless the user reaches it) |
//! | `pnl.fund_days` | K12 `position_fund_days`, every page; K27 `cash` of the fund when a day is derived | same |
//! | `pnl.account_days` | K12 `position_fund_days` with `full_account`, every page; K27 `cash` of the account when a day is derived | the account's fund (E2300 unless the user reaches it) |
//!
//! Rows are per (market, currency) and never converted between currencies; kunlun-system does not
//! recompute them (their drawdown fields included: the node's window and its denominator), and
//! the K27 reads do not depend on kunlun-data. A manager's scope is its assigned
//! funds, an admin's every fund; kunlun-position computes rows only inside the scope and the
//! link drops anything outside it again. `pnl.account_detail` reads four times; its `as_of_us`
//! is the oldest of the four reads, and its cash rows follow the currency filter only.
//!
//! `pnl.fund` and `pnl.fund_board` add the fund's bank transfer PnL from the ledger in memory to
//! the fund's row of the A-share market in CNY (`transfer_pnl`: `day`, `cum`;
//! [`with_transfer_pnl`]). `pnl.fund_board` adds up the cash rows per currency
//! ([`FundCashRow::sums`]) and tells whether today is a trading day of the market: the fund row's
//! `session`, else Monday to Friday without the A-share holidays kunlun-quote named
//! ([`TaskCalendar::is_trading_day`], known with `[tasks] enabled`).
//!
//! `pnl.fund_days` ([`fund_days`]) reads at most [`MAX_FUND_DAYS_PAGES`] pages and drops a page of
//! another fund, market or currency (and the reading with it). A day without a day summary
//! (`session` `null` from kunlun-data) takes its `session` from Monday to Friday and its
//! `transfers` from the ledger ([`applied_cash_transfers`] up to the day), its `cash` is
//! `transfers + flows`; before those are used, every account's flows of all its fills (kunlun-data's
//! `account_flows`) and its ledger transfers are compared with kunlun-position's `cash` rows of
//! today ([`FundDaysCheck`]). Flows that differ leave `cash.flows` and `cash.cash` `null`
//! (`cash_mismatch`), transfers that differ `cash.transfers` and `cash.cash` (`transfers_mismatch`);
//! no answer from kunlun-position counts as both. A comparison that matched is kept in memory until
//! the next A-share trading day ([`CashChecks`]); one that did not is made again on the next call.
//! Every day of the A-share market in CNY carries the fund's bank transfer PnL of that day and up to
//! it, a day that is not a trading day included.
//!
//! `pnl.account_days` ([`account_days`]) is the same reading of one account ([`DaysNode`]): its own
//! rows, a day without a day summary completed from its own symbol rows and fills and from the
//! ledger's transfers to it, compared with kunlun-position's `cash` rows of that account alone and
//! kept apart from the fund's comparison; its days carry no bank transfer PnL (it belongs to the
//! fund). A page that does not name the account (a kunlun-data that reads the fund's days only)
//! answers E4004 `not_available`.
//!
//! | kunlun-data's answer (`pnl.fund_days`, `pnl.account_days`) | Operation's answer |
//! |---|---|
//! | `ok` | [`PnlFundDaysAnswer`] |
//! | `unavailable` | E4004 `not_available` with kunlun-data's reason |
//! | `invalid` | E4005 |
//! | no answer (link down, timeout, error reply, unreadable answer) | E6100 (retriable) |
//!
//! Without `[position_query] enabled` the K27 operations answer E4004 (`not_available`); without an
//! answer from kunlun-position, E6102 (`position_unavailable`, retriable).

use kunlun_common::account_id::FullAccount;
use kunlun_common::data_query::position::{
    AccountFlows, Derived, FundDayRecord, FundDaysPage, FundDaysQuery, FundDaysResult,
};
use kunlun_common::data_query::DataQuery;
use kunlun_common::manager::ops::{
    fund_days_floor, AccountCashCheck, FundCashRow, FundDayView, FundDaysCheck, PnlAccountDays, PnlAccountDetail,
    PnlAccountDetailAnswer, PnlAccounts, PnlAnswer, PnlFilter, PnlFund, PnlFundBoard, PnlFundBoardAnswer, PnlFundDays,
    PnlFundDaysAnswer, SessionSource,
};
use kunlun_common::manager::ManagerError;
use kunlun_common::market::Market;
use kunlun_common::position::admin::{CashQuery, LotsQuery, PnlQuery, PnlRow, PositionFilter, TransferPnl};
use kunlun_common::position::{
    ccy_minor_dp, Amount, Ccy, FundScope, PnlLevel, PositionAdminAnswer, PositionAdminQuery,
};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, Mutex};
use tracing::{debug, warn};

use super::{invalid, not_available, read, Principal};
use crate::ledger::{applied_cash_transfers, Ledger, LedgerSettings};
use crate::manager::ManagerContext;
use crate::position_link::PositionLink;
use crate::store::actor::now_us;
use crate::store::{Done, LinkError};
use crate::tasks::TaskCalendar;

fn link<'a>(ctx: &'a ManagerContext, op: &str) -> Result<&'a Arc<PositionLink>, ManagerError> {
    ctx.position.as_ref().ok_or_else(|| not_available(op))
}

/// The scope of a request for `fund`, or for every fund `p` reaches.
fn scope_of(p: &Principal, fund: &Option<String>) -> Result<FundScope, ManagerError> {
    match fund {
        Some(b) => {
            p.require_fund(b)?;
            Ok(FundScope::Only(vec![b.clone()]))
        }
        None => Ok(p.scope()),
    }
}

fn filter(f: &PnlFilter, account: Option<FullAccount>) -> PositionFilter {
    PositionFilter {
        account,
        symbol: None,
        market: f.market,
        ccy: f.ccy,
        active_only: false,
    }
}

async fn ask(link: &PositionLink, q: PositionAdminQuery) -> Result<PositionAdminAnswer, ManagerError> {
    link.ask(&q).await.map_err(|e| link.error(&e))
}

async fn rows(
    ctx: &ManagerContext,
    op: &str,
    p: &Principal,
    level: PnlLevel,
    fund: &Option<String>,
    f: &PnlFilter,
) -> Result<PnlAnswer, ManagerError> {
    let link = link(ctx, op)?;
    let funds = scope_of(p, fund)?;
    let a = ask(
        link,
        PositionAdminQuery::Pnl(PnlQuery {
            request_id: link.query_id(),
            level,
            funds,
            filter: filter(f, None),
        }),
    )
    .await?;
    Ok(PnlAnswer {
        as_of_us: a.as_of_us,
        trading_days: a.trading_days,
        rows: a.rows,
    })
}

/// Puts the bank transfer PnL of each fund on its fund rows of the A-share market in CNY (the
/// cost currency of the bank's shares): the `transfer_pnl` of its transfers applied on the row's
/// trading day (`day`; `today` for a row without one) and of all of them (`cum`), zero when it
/// has none. A transfer counts for the A-share trading day of the event that applied it
/// ([`LedgerSettings::trading_day`] of its state's `updated_us`: an applied transfer takes no
/// later event).
pub fn with_transfer_pnl(rows: &mut [PnlRow], ledger: &Ledger, settings: &LedgerSettings, today: u32) {
    let mut by_fund: BTreeMap<&str, Vec<(u32, Amount)>> = BTreeMap::new();
    for t in ledger.txns() {
        if let Some(pnl) = t.transfer_pnl() {
            by_fund
                .entry(t.row.fund_code.as_str())
                .or_default()
                .push((settings.trading_day(t.state.updated_us), pnl));
        }
    }
    for r in rows
        .iter_mut()
        .filter(|r| r.level == PnlLevel::Fund && r.market == Market::CnA && r.ccy == Ccy::CNY)
    {
        let day = r.trading_day.unwrap_or(today);
        let of: &[(u32, Amount)] = r
            .fund
            .as_deref()
            .and_then(|f| by_fund.get(f))
            .map_or(&[], Vec::as_slice);
        r.transfer_pnl = Some(TransferPnl {
            day: of.iter().filter(|(d, _)| *d == day).map(|(_, p)| *p).sum(),
            cum: of.iter().map(|(_, p)| *p).sum(),
        });
    }
}

/// `pnl.fund`: one row per fund and (market, currency); the row of the A-share market in CNY with
/// the fund's bank transfer PnL ([`with_transfer_pnl`]).
pub async fn fund(ctx: &ManagerContext, p: &Principal, x: &PnlFund) -> Result<Done, ManagerError> {
    let mut a = rows(ctx, "pnl.fund", p, PnlLevel::Fund, &x.fund, &x.filter).await?;
    let today = a
        .trading_days
        .get(Market::CnA.as_str())
        .copied()
        .flatten()
        .unwrap_or_else(|| ctx.ledger.trading_day(now_us()));
    {
        let state = ctx.store.read();
        with_transfer_pnl(&mut a.rows, state.ledger(), &ctx.ledger, today);
    }
    read(a)
}

/// `pnl.accounts`: one row per account and (market, currency).
pub async fn accounts(ctx: &ManagerContext, p: &Principal, x: &PnlAccounts) -> Result<Done, ManagerError> {
    read(rows(ctx, "pnl.accounts", p, PnlLevel::Account, &x.fund, &x.filter).await?)
}

/// `pnl.account_detail`: the account's rows, its symbol rows, its lots and its cash.
pub async fn account_detail(ctx: &ManagerContext, p: &Principal, x: &PnlAccountDetail) -> Result<Done, ManagerError> {
    let link = link(ctx, "pnl.account_detail")?;
    p.require_fund(x.full_account.fund_str())?;
    let scope = FundScope::Only(vec![x.full_account.fund_str().to_string()]);
    let f = filter(&x.filter, Some(x.full_account));
    let level = |level| {
        PositionAdminQuery::Pnl(PnlQuery {
            request_id: link.query_id(),
            level,
            funds: scope.clone(),
            filter: f.clone(),
        })
    };
    let lots = PositionAdminQuery::Lots(LotsQuery {
        request_id: link.query_id(),
        funds: scope.clone(),
        filter: f.clone(),
    });
    let cash = PositionAdminQuery::Cash(CashQuery {
        request_id: link.query_id(),
        funds: scope.clone(),
        account: Some(x.full_account),
        ccy: x.filter.ccy,
    });
    let (account, symbols, lots, cash) = tokio::try_join!(
        ask(link, level(PnlLevel::Account)),
        ask(link, level(PnlLevel::Symbol)),
        ask(link, lots),
        ask(link, cash)
    )?;
    let as_of_us = [account.as_of_us, symbols.as_of_us, lots.as_of_us, cash.as_of_us]
        .into_iter()
        .min()
        .unwrap_or(0);
    let mut trading_days: BTreeMap<String, Option<u32>> = cash.trading_days.clone();
    trading_days.extend(account.trading_days.clone());
    read(PnlAccountDetailAnswer {
        as_of_us,
        trading_days,
        account: account.rows,
        symbols: symbols.rows,
        lots: lots.lots,
        cash: cash.cash,
    })
}

/// Whether `day` (`YYYYMMDD`) is Monday to Friday; `false` for a number that is not a date.
pub fn weekday(day: u32) -> bool {
    use chrono::Datelike;
    kunlun_common::instrument::day_of_number(day).is_some_and(|d| d.weekday().number_from_monday() <= 5)
}

/// Whether today (`day` of `market`) is a trading day: the `session` of the first of `rows` that has
/// one, else Monday to Friday without the A-share holidays `calendar` knows.
pub fn today_session(rows: &[PnlRow], market: Market, day: u32, calendar: Option<&TaskCalendar>) -> bool {
    if let Some(s) = rows.iter().find_map(|r| r.session) {
        return s;
    }
    match (calendar, kunlun_common::instrument::day_of_number(day)) {
        (Some(c), Some(d)) => c.is_trading_day(market, d),
        _ => weekday(day),
    }
}

/// `pnl.fund_board`: the fund's rows of the market, the cash of its accounts per currency and its
/// symbol rows (the active tracks unless `all_symbols`), read in parallel within the fund.
pub async fn fund_board(ctx: &ManagerContext, p: &Principal, x: &PnlFundBoard) -> Result<Done, ManagerError> {
    let link = link(ctx, "pnl.fund_board")?;
    p.require_fund(&x.fund)?;
    let scope = FundScope::Only(vec![x.fund.clone()]);
    let f = PositionFilter {
        account: None,
        symbol: None,
        market: Some(x.market),
        ccy: x.ccy,
        active_only: false,
    };
    let fund = PositionAdminQuery::Pnl(PnlQuery {
        request_id: link.query_id(),
        level: PnlLevel::Fund,
        funds: scope.clone(),
        filter: f.clone(),
    });
    let symbols = PositionAdminQuery::Pnl(PnlQuery {
        request_id: link.query_id(),
        level: PnlLevel::Symbol,
        funds: scope.clone(),
        filter: PositionFilter {
            active_only: !x.all_symbols,
            ..f
        },
    });
    let cash = PositionAdminQuery::Cash(CashQuery {
        request_id: link.query_id(),
        funds: scope,
        account: None,
        ccy: x.ccy,
    });
    let (fund, symbols, cash) = tokio::try_join!(ask(link, fund), ask(link, symbols), ask(link, cash))?;
    let as_of_us = [fund.as_of_us, symbols.as_of_us, cash.as_of_us]
        .into_iter()
        .min()
        .unwrap_or(0);
    let mut trading_days: BTreeMap<String, Option<u32>> = cash.trading_days.clone();
    trading_days.extend(symbols.trading_days.clone());
    trading_days.extend(fund.trading_days.clone());
    let a_share_today = trading_days
        .get(Market::CnA.as_str())
        .copied()
        .flatten()
        .unwrap_or_else(|| ctx.ledger.trading_day(now_us()));
    let today = trading_days
        .get(x.market.as_str())
        .copied()
        .flatten()
        .unwrap_or(a_share_today);
    let mut rows = fund.rows;
    {
        let state = ctx.store.read();
        with_transfer_pnl(&mut rows, state.ledger(), &ctx.ledger, a_share_today);
    }
    let calendar = ctx.tasks.as_ref().map(|t| t.calendar().clone());
    let session = BTreeMap::from([(
        x.market.as_str().to_string(),
        today_session(&rows, x.market, today, calendar.as_deref()),
    )]);
    read(PnlFundBoardAnswer {
        as_of_us,
        trading_days,
        session,
        fund: rows,
        cash: FundCashRow::sums(&cash.cash),
        symbols: symbols.rows,
    })
}

/// Most K12 pages one `pnl.fund_days` or `pnl.account_days` reads (three years are about 1,100
/// days, three pages).
pub const MAX_FUND_DAYS_PAGES: usize = 16;

/// What a days read is of: a fund (`pnl.fund_days`) or one account of it (`pnl.account_days`).
#[derive(Debug, Clone, Copy)]
pub struct DaysNode<'a> {
    /// The operation, for its errors and logs.
    pub op: &'static str,
    /// The fund (the account's fund).
    pub fund: &'a str,
    /// The account; `None` for the fund.
    pub account: Option<FullAccount>,
}

impl DaysNode<'_> {
    /// `fund` or `account`, as the errors name the node.
    fn what(&self) -> &'static str {
        if self.account.is_some() {
            "account"
        } else {
            "fund"
        }
    }

    /// The account for the logs; `-` for the fund.
    fn account_text(&self) -> String {
        self.account.map_or_else(|| "-".to_string(), |a| a.to_string())
    }
}

/// Fund, account (`None` for the fund), market and currency of a kept check.
type CheckKey = (String, Option<FullAccount>, Market, Ccy);

/// The checks of derived cash that matched, by fund (or account), market and currency, each kept
/// for the A-share trading day it was made on.
#[derive(Debug, Default)]
pub struct CashChecks {
    kept: Mutex<HashMap<CheckKey, (u32, FundDaysCheck)>>,
}

impl CashChecks {
    fn get(&self, key: &CheckKey, day: u32) -> Option<FundDaysCheck> {
        let kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.get(key).filter(|(d, _)| *d == day).map(|(_, c)| c.clone())
    }

    fn keep(&self, key: CheckKey, day: u32, check: FundDaysCheck) {
        let mut kept = self.kept.lock().unwrap_or_else(|p| p.into_inner());
        kept.retain(|_, (d, _)| *d == day);
        kept.insert(key, (day, check));
    }
}

/// The calendar day before `day` (`YYYYMMDD`).
fn day_before(day: u32) -> u32 {
    kunlun_common::instrument::day_of_number(day)
        .and_then(|d| d.pred_opt())
        .map_or(day, kunlun_common::instrument::day_number)
}

/// E4004 `not_available` while kunlun-data cannot read the node's days.
fn days_not_readable(node: DaysNode<'_>, detail: &str) -> ManagerError {
    ManagerError::from_code(
        4004,
        format!(
            "operation {} is not served: kunlun-data cannot read the {}'s days: {detail}",
            node.op,
            node.what()
        ),
    )
    .with_reason("not_available")
}

/// E6100 after a failed K12 request.
fn days_no_answer(ctx: &ManagerContext, node: DaysNode<'_>, e: &LinkError) -> ManagerError {
    warn!("system.manager: {}.unavailable err=\"{e}\"", node.op);
    ctx.store.unavailable_error()
}

/// Every page of the node's days in the range (K12 `position_fund_days`), and the accounts' flows
/// of the last page. A page of another fund, account, market or currency is dropped and ends the
/// reading; a page without the asked account (a kunlun-data that reads the fund's days only) is
/// E4004 `not_available`.
async fn read_days(
    ctx: &ManagerContext,
    node: DaysNode<'_>,
    market: Market,
    ccy: Ccy,
    from_day: u32,
    to_day: u32,
) -> Result<(Vec<FundDayRecord>, Vec<AccountFlows>), ManagerError> {
    let link = ctx.store.link();
    let (mut days, mut flows, mut cursor) = (Vec::new(), Vec::new(), 0u32);
    let (fund, account) = (node.fund, node.account_text());
    for _ in 0..MAX_FUND_DAYS_PAGES {
        let q = FundDaysQuery {
            request_id: link.query_id(),
            fund: fund.to_string(),
            full_account: node.account,
            market: market.as_u8(),
            ccy,
            from_day,
            to_day,
            cursor_day: cursor,
            limit: 0,
        };
        let page: FundDaysPage = link
            .query(&DataQuery::PositionFundDays(q))
            .await
            .map_err(|e| days_no_answer(ctx, node, &e))?;
        match page.result {
            FundDaysResult::Ok => {}
            FundDaysResult::Unavailable => {
                return Err(days_not_readable(node, &page.detail));
            }
            FundDaysResult::Invalid => {
                return Err(invalid(
                    "query",
                    format!("kunlun-data answered invalid: {}", page.detail),
                ));
            }
        }
        if node.account.is_some() && page.full_account.is_none() {
            warn!("system.manager: {}.not_served fund={fund} account={account} detail=\"kunlun-data answered the fund's days\"", node.op);
            return Err(days_not_readable(node, "it reads the fund's days only"));
        }
        if page.fund != fund || page.full_account != node.account || page.market != market.as_u8() || page.ccy != ccy {
            warn!(
                "system.manager: {}.dropped fund={fund} account={account} answered_fund={} market={} ccy={} days={}",
                node.op,
                page.fund,
                page.market,
                page.ccy,
                page.days.len()
            );
            break;
        }
        debug!(
            "system.manager: {}.page fund={fund} account={account} cursor={cursor} days={} has_more={}",
            node.op,
            page.days.len(),
            page.has_more
        );
        days.extend(
            page.days
                .into_iter()
                .filter(|d| d.trading_day > cursor && (from_day..=to_day).contains(&d.trading_day)),
        );
        if !page.account_flows.is_empty() {
            flows = page.account_flows;
        }
        if !page.has_more || page.next_cursor_day <= cursor {
            break;
        }
        cursor = page.next_cursor_day;
    }
    Ok((days, flows))
}

/// The fund's bank transfer PnL per A-share trading day it applied on, in ledger order.
fn fund_transfer_pnls(ledger: &Ledger, settings: &LedgerSettings, fund: &str) -> Vec<(u32, Amount)> {
    ledger
        .txns()
        .filter(|t| t.row.fund_code == fund)
        .filter_map(|t| t.transfer_pnl().map(|p| (settings.trading_day(t.state.updated_us), p)))
        .collect()
}

/// The derived cash of the node's accounts (the fund's, or the one account) against
/// kunlun-position's `cash` rows of today: `flows` (kunlun-data's, `None` where no flows are
/// derived) and `transfers` (the ledger's) per account. An account's check always lists the
/// account.
async fn check_cash(
    ctx: &ManagerContext,
    node: DaysNode<'_>,
    ccy: Ccy,
    flows: Option<&[AccountFlows]>,
    transfers: &BTreeMap<FullAccount, Vec<(u32, Amount)>>,
    now: i64,
) -> FundDaysCheck {
    let failed = |detail: String| FundDaysCheck {
        flows_match: flows.map(|_| false),
        transfers_match: false,
        checked_us: now,
        accounts: Vec::new(),
        detail,
    };
    let Some(link) = ctx.position.as_ref() else {
        return failed("kunlun-position is not asked ([position_query] off)".into());
    };
    let q = PositionAdminQuery::Cash(CashQuery {
        request_id: link.query_id(),
        funds: FundScope::Only(vec![node.fund.to_string()]),
        account: node.account,
        ccy: Some(ccy),
    });
    let answer = match ask(link, q).await {
        Ok(a) => a,
        Err(e) => {
            return failed(format!("kunlun-position did not answer: {}", e.message));
        }
    };
    let of_node = |a: &FullAccount| node.account.is_none_or(|n| n == *a);
    let position: BTreeMap<FullAccount, (Amount, Amount)> = answer
        .cash
        .iter()
        .filter(|c| c.ccy == ccy && c.fund == node.fund && of_node(&c.full_account))
        .map(|c| (c.full_account, (c.flows, c.transfers)))
        .collect();
    let derived: BTreeMap<FullAccount, Amount> = flows
        .unwrap_or_default()
        .iter()
        .filter(|f| of_node(&f.full_account))
        .map(|f| (f.full_account, f.flows))
        .collect();
    let mut accounts: BTreeSet<FullAccount> = position.keys().copied().collect();
    accounts.extend(derived.keys().copied());
    accounts.extend(transfers.keys().copied().filter(|a| of_node(a)));
    accounts.extend(node.account);
    let rows: Vec<AccountCashCheck> = accounts
        .into_iter()
        .map(|a| {
            let (position_flows, position_transfers) = position.get(&a).copied().unwrap_or_default();
            AccountCashCheck {
                full_account: a,
                flows: flows.map(|_| derived.get(&a).copied().unwrap_or_default()),
                position_flows,
                transfers: transfers
                    .get(&a)
                    .map_or(Amount::ZERO, |v| v.iter().map(|(_, x)| *x).sum()),
                position_transfers,
            }
        })
        .collect();
    FundDaysCheck {
        flows_match: flows.map(|_| rows.iter().all(|r| r.flows == Some(r.position_flows))),
        transfers_match: rows.iter().all(|r| r.transfers == r.position_transfers),
        checked_us: now,
        accounts: rows,
        detail: String::new(),
    }
}

/// The day of `d` as `pnl.fund_days` and `pnl.account_days` answer it: `session` from the position
/// service or Monday to Friday; a day without a day summary with the ledger's transfers up to it
/// and its cash, the parts `check` refused left `null`; the bank transfer PnL of the day and up to
/// it (`pnls`, the fund's days only).
fn day_view(
    d: FundDayRecord,
    transfers: &BTreeMap<FullAccount, Vec<(u32, Amount)>>,
    check: Option<&FundDaysCheck>,
    pnls: Option<&[(u32, Amount)]>,
) -> FundDayView {
    let day = d.trading_day;
    let (mut cash, mut derived) = (d.cash, d.derived);
    if d.session.is_none() {
        let sum: Amount = transfers
            .values()
            .flatten()
            .filter(|(t, _)| *t <= day)
            .map(|(_, a)| *a)
            .sum();
        let mut c = cash.unwrap_or_default();
        c.transfers = Some(sum);
        c.cash = c.flows.map(|f| sum + f);
        derived.push(Derived::Transfers);
        if check.is_some_and(|k| k.flows_match == Some(false)) && c.flows.is_some() {
            (c.flows, c.cash) = (None, None);
            derived.retain(|x| *x != Derived::Flows);
            derived.push(Derived::CashMismatch);
        }
        if check.is_none_or(|k| !k.transfers_match) {
            (c.transfers, c.cash) = (None, None);
            derived.retain(|x| *x != Derived::Transfers);
            derived.push(Derived::TransfersMismatch);
        }
        cash = Some(c);
    }
    let transfer_pnl = pnls.map(|v| TransferPnl {
        day: v.iter().filter(|(t, _)| *t == day).map(|(_, p)| *p).sum(),
        cum: v.iter().filter(|(t, _)| *t <= day).map(|(_, p)| *p).sum(),
    });
    FundDayView {
        trading_day: day,
        session: d.session.unwrap_or_else(|| weekday(day)),
        session_source: if d.session.is_some() {
            SessionSource::Position
        } else {
            SessionSource::Weekday
        },
        revision: d.revision,
        version: d.version,
        accounts: d.accounts,
        figures: d.figures,
        intraday: d.intraday,
        cash,
        drawdown: d.drawdown,
        transfer_pnl,
        derived,
    }
}

/// The ended days of `node` in `market` and `ccy` (the parameters' currency; `None` is E4005)
/// within `from_day`/`to_day` or their defaults: the reading both `pnl.fund_days` and
/// `pnl.account_days` answer (see the module documentation). The range defaults to the day before
/// today's A-share trading day back [`kunlun_common::manager::ops::MAX_FUND_DAYS_YEARS`] years; a
/// longer one is E4005.
pub async fn node_days(
    ctx: &ManagerContext,
    node: DaysNode<'_>,
    market: Market,
    ccy: Option<Ccy>,
    from_day: Option<u32>,
    to_day: Option<u32>,
) -> Result<PnlFundDaysAnswer, ManagerError> {
    let ccy = ccy.ok_or_else(|| invalid("ccy", format!("ccy is required in market {}", market.as_str())))?;
    let now = now_us();
    let today = ctx.ledger.trading_day(now);
    let to_day = to_day.unwrap_or_else(|| day_before(today));
    let from_day = from_day.unwrap_or_else(|| fund_days_floor(to_day).unwrap_or(to_day));
    PnlFundDays::check_range(from_day, to_day).map_err(|e| invalid("range", e.detail))?;
    let (days, flows) = read_days(ctx, node, market, ccy, from_day, to_day).await?;
    let derived = days.iter().any(|d| d.session.is_none());
    let (transfers, pnls) = {
        let state = ctx.store.read();
        let mut transfers = if derived {
            applied_cash_transfers(state.ledger(), &ctx.ledger, node.fund, ccy)
        } else {
            BTreeMap::new()
        };
        if let Some(a) = node.account {
            transfers.retain(|k, _| *k == a);
        }
        let pnls = (node.account.is_none() && market == Market::CnA && ccy == Ccy::CNY)
            .then(|| fund_transfer_pnls(state.ledger(), &ctx.ledger, node.fund));
        (transfers, pnls)
    };
    let check = if derived {
        let key = (node.fund.to_string(), node.account, market, ccy);
        match ctx.cash_checks.get(&key, today) {
            Some(c) => Some(c),
            None => {
                let flows_derived = days.iter().any(|d| d.derived.contains(&Derived::Flows));
                let c = check_cash(
                    ctx,
                    node,
                    ccy,
                    flows_derived.then_some(flows.as_slice()),
                    &transfers,
                    now,
                )
                .await;
                if c.flows_match != Some(false) && c.transfers_match {
                    ctx.cash_checks.keep(key, today, c.clone());
                } else {
                    warn!(
                        "system.manager: {}.cash_mismatch fund={} account={} ccy={ccy} flows_match={:?} transfers_match={} detail=\"{}\"",
                        node.op,
                        node.fund,
                        node.account_text(),
                        c.flows_match,
                        c.transfers_match,
                        c.detail
                    );
                }
                Some(c)
            }
        }
    } else {
        None
    };
    let days = days
        .into_iter()
        .map(|d| day_view(d, &transfers, check.as_ref(), pnls.as_deref()))
        .collect();
    Ok(PnlFundDaysAnswer {
        fund: node.fund.to_string(),
        full_account: node.account,
        market,
        ccy,
        as_of_us: now,
        from_day,
        to_day,
        days,
        check,
    })
}

/// `pnl.fund_days`: the fund's ended days in the market and currency ([`node_days`]).
pub async fn fund_days(ctx: &ManagerContext, p: &Principal, x: &PnlFundDays) -> Result<Done, ManagerError> {
    p.require_fund(&x.fund)?;
    let node = DaysNode {
        op: "pnl.fund_days",
        fund: &x.fund,
        account: None,
    };
    read(node_days(ctx, node, x.market, x.ccy_of(), x.from_day, x.to_day).await?)
}

/// `pnl.account_days`: the account's ended days in the market and currency ([`node_days`]), within
/// its fund's scope (E2300 unless the user reaches the fund; an account without rows has no days).
pub async fn account_days(ctx: &ManagerContext, p: &Principal, x: &PnlAccountDays) -> Result<Done, ManagerError> {
    let fund = x.full_account.fund_str();
    p.require_fund(fund)?;
    let node = DaysNode {
        op: "pnl.account_days",
        fund,
        account: Some(x.full_account),
    };
    read(node_days(ctx, node, x.market, x.ccy_of(), x.from_day, x.to_day).await?)
}

/// What kunlun-position still holds for `full`: its lots (shares or FX positions) and its cash
/// of at least one minor unit in any currency. `None` when it holds nothing.
pub async fn holdings(link: &PositionLink, full: &FullAccount) -> Result<Option<String>, ManagerError> {
    let scope = FundScope::Only(vec![full.fund_str().to_string()]);
    let lots = PositionAdminQuery::Lots(LotsQuery {
        request_id: link.query_id(),
        funds: scope.clone(),
        filter: PositionFilter {
            account: Some(*full),
            ..PositionFilter::default()
        },
    });
    let cash = PositionAdminQuery::Cash(CashQuery {
        request_id: link.query_id(),
        funds: scope,
        account: Some(*full),
        ccy: None,
    });
    let (lots, cash) = tokio::try_join!(ask(link, lots), ask(link, cash))?;
    let mut held: Vec<String> = Vec::new();
    let mut qty: BTreeMap<(String, String), i64> = BTreeMap::new();
    for l in &lots.lots {
        *qty.entry((l.market.as_str().to_string(), l.symbol.clone()))
            .or_default() += l.qty;
    }
    held.extend(
        qty.into_iter()
            .filter(|(_, q)| *q != 0)
            .map(|((m, s), q)| format!("{q} of {m} {s}")),
    );
    held.extend(
        cash.cash
            .iter()
            .filter(|c| !c.cash.abs().floor_to(ccy_minor_dp(c.ccy)).is_zero())
            .map(|c| format!("cash {} {}", c.cash, c.ccy.as_str())),
    );
    Ok((!held.is_empty()).then(|| {
        format!(
            "kunlun-position still holds {} for account {full}; recall or close them first",
            held.join(", ")
        )
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::testkit::fund_row;

    #[test]
    fn today_is_a_trading_day_by_the_fund_row_else_by_the_weekday_and_the_known_holidays() {
        let row = |session: Option<bool>| PnlRow {
            session,
            ..fund_row("A001", Market::CnA, Ccy::CNY, 20261127)
        };
        let calendar = TaskCalendar::new();
        assert!(
            !today_session(&[row(Some(false))], Market::CnA, 20261127, Some(&calendar)),
            "the fund row's session first"
        );
        assert!(
            today_session(&[row(None)], Market::CnA, 20261127, Some(&calendar)),
            "a Friday"
        );
        assert!(!today_session(&[], Market::CnA, 20261128, None), "a Saturday");
        calendar.set([chrono::NaiveDate::from_ymd_opt(2027, 1, 1).unwrap()], 1);
        assert!(
            !today_session(&[], Market::CnA, 20270101, Some(&calendar)),
            "a holiday kunlun-quote named"
        );
        assert!(
            today_session(&[], Market::CnA, 20270101, None),
            "without the calendar: Monday to Friday"
        );
        assert_eq!(
            (weekday(20261127), weekday(20261129), weekday(20261131)),
            (true, false, false)
        );
        assert_eq!((day_before(20261201), day_before(20260101)), (20261130, 20251231));
    }

    #[test]
    fn a_day_without_its_summary_takes_the_ledgers_transfers_and_drops_what_did_not_match() {
        use kunlun_common::data_query::position::DayCash;
        let a = |s: &str| s.parse::<Amount>().unwrap();
        let account: FullAccount = "A0010000001".parse().unwrap();
        let transfers = BTreeMap::from([(account, vec![(20261105, a("5900000")), (20261123, a("2000000"))])]);
        let old = FundDayRecord {
            trading_day: 20261121,
            revision: 0,
            version: 3,
            accounts: Some(1),
            figures: Default::default(),
            intraday: None,
            cash: Some(DayCash {
                transfers: None,
                flows: Some(a("-4700000")),
                cash: None,
            }),
            drawdown: None,
            session: None,
            derived: vec![Derived::MarketValue, Derived::Flows],
        };
        let check = |flows: bool, transfers: bool| FundDaysCheck {
            flows_match: Some(flows),
            transfers_match: transfers,
            checked_us: 1,
            accounts: Vec::new(),
            detail: String::new(),
        };
        let pnls = [(20261121, a("3000")), (20261123, a("-500"))];
        let v = day_view(old.clone(), &transfers, Some(&check(true, true)), Some(&pnls));
        assert_eq!((v.session, v.session_source), (false, SessionSource::Weekday));
        assert_eq!(
            v.cash,
            Some(DayCash {
                transfers: Some(a("5900000")),
                flows: Some(a("-4700000")),
                cash: Some(a("1200000"))
            }),
            "the transfers up to the day"
        );
        assert_eq!(v.derived, [Derived::MarketValue, Derived::Flows, Derived::Transfers]);
        assert_eq!(
            v.transfer_pnl,
            Some(TransferPnl {
                day: a("3000"),
                cum: a("3000")
            })
        );
        let v = day_view(old.clone(), &transfers, Some(&check(false, true)), None);
        assert_eq!(
            (v.cash, v.transfer_pnl),
            (
                Some(DayCash {
                    transfers: Some(a("5900000")),
                    flows: None,
                    cash: None
                }),
                None
            )
        );
        assert_eq!(
            v.derived,
            [Derived::MarketValue, Derived::Transfers, Derived::CashMismatch]
        );
        let v = day_view(old.clone(), &transfers, Some(&check(true, false)), None);
        assert_eq!(
            v.cash,
            Some(DayCash {
                transfers: None,
                flows: Some(a("-4700000")),
                cash: None
            })
        );
        assert_eq!(
            v.derived,
            [Derived::MarketValue, Derived::Flows, Derived::TransfersMismatch]
        );
        // A day with its summary is answered as stored.
        let summed = FundDayRecord {
            session: Some(true),
            cash: None,
            derived: Vec::new(),
            trading_day: 20261123,
            ..old
        };
        let v = day_view(summed, &transfers, None, Some(&pnls));
        assert_eq!(
            (v.session, v.session_source, v.cash, v.derived.len()),
            (true, SessionSource::Position, None, 0)
        );
        assert_eq!(
            v.transfer_pnl,
            Some(TransferPnl {
                day: a("-500"),
                cum: a("2500")
            })
        );
    }
}
