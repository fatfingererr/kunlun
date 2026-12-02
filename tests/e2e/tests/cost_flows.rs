//! End-to-end scenarios of the established cost (EC, `avg_cost`) and the liquidation cost (LC) of
//! a position, and of shares moved between a fund's bank and its accounts at a cost basis.
//!
//! - A client asks for its positions with their rounds through the gateway (query kind 5,
//!   argument 2, routed by dispatch to kunlun-position, answered with body kind 11); kunlun-data
//!   keeps the round of every symbol row (`position_pnl`, `position_pnl_history`).
//! - An allocation of shares opens the account's lots at its cost basis (EC = the basis); the
//!   difference between the basis and the cost of the bank's batches, fee and tax included, is the
//!   bank transfer PnL of `pnl.fund`. A recall closes the account's oldest lots at its cost basis
//!   (LC = the basis), realizes the difference into the account's cumulative realized PnL with
//!   `RECALL-{txn_uid}` FIFO matches, and brings the shares back to the bank as the new batch
//!   `ACQ-{txn_seq}-1` at the basis. A transfer of shares without a cost basis is refused.
//!
//! kunlun-position runs with the default charges (fee 0.1% on both sides, rounded up to the cent;
//! no tax). Tests run one at a time; on failure the temporary directory is kept and its path is
//! printed.

use std::time::Duration;

use anyhow::{bail, ensure, Context, Result};
use kunlun_client::{Client, QueryKind, RoundCosts};
use kunlun_common::directory::{AckStatus, DirectoryView};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::manager::model::{
    Asset, BankLot, BankView, CostLot, DirectoryStatus, PartialPolicy, Secret, TransferKind, TransferState,
    TransferView,
};
use kunlun_common::manager::ops::{
    AccountCreate, BankKey, DirectoryPublish, FirstManager, FundCreate, FundItem, PnlAccounts, PnlFund,
    TransferAllocate, TransferList, TransferRecall,
};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::admin::{PnlRow, TransferPnl};
use kunlun_common::position::{Amount, PositionSnapshot};
use kunlun_e2e::cluster::ACCOUNT;
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, Svc, TestClient};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

const SYMBOL: &str = "600519";

/// The fund of the transfer scenario and its two accounts trading A-shares.
const FUND: &str = "B001";
const A1: &str = "B0010000001";
const A2: &str = "B0010000002";
const CLIENT_PASSWORD: &str = "e2e-client-password-1";

fn finish(cluster: Cluster, result: Result<()>) {
    if let Err(e) = result {
        let dir = cluster.keep();
        panic!("{e:#}\nservice logs and data retained at {}", dir.display());
    }
}

fn px(mantissa: i64, scale: u8) -> Price {
    Price::new(mantissa, scale).expect("price")
}

fn a(s: &str) -> Amount {
    s.parse().expect("amount")
}

/// `s` as an amount; `None` when absent or not a decimal.
fn dec(s: Option<&str>) -> Option<Amount> {
    s.and_then(|s| s.parse().ok())
}

/// The decimal string `name` of a JSON row as an amount; `None` when absent, null or not a
/// decimal.
fn field(row: &Value, name: &str) -> Option<Amount> {
    dec(row[name].as_str())
}

fn amt(row: &Value, name: &str) -> Result<Amount> {
    field(row, name).with_context(|| format!("{name} is not a decimal in {row}"))
}

/// `p` is a price equal in value to `want`.
fn same(p: Option<Price>, want: &str) -> bool {
    let want: Price = want.parse().expect("price");
    p.is_some_and(|p| p.eq_value(&want))
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

/// Submit a limit order of [`SYMBOL`] and await its complete fill.
async fn filled(client: &mut TestClient, side: Side, qty: u64, price: Price) -> Result<()> {
    let client_ref = client.new_limit(SYMBOL, None, side, qty, price);
    let cl = client.clordid_of(client_ref, T).await?;
    client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok(())
}

/// kunlun-position's symbol row (cash class) of `account` in [`SYMBOL`] once `pred` holds for it.
async fn symbol_row(cluster: &Cluster, account: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster
            .position_pnl("symbol", &format!("account={account}&symbol={SYMBOL}"))
            .await?;
        if let Some(r) = rows.iter().find(|r| r["trade_class"] == 0 && pred(r)) {
            return Ok(r.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-position never showed {what} for {account}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The trading day of a row.
fn day_of(row: &Value) -> Result<u32> {
    row["trading_day"]
        .as_u64()
        .and_then(|d| u32::try_from(d).ok())
        .with_context(|| format!("no trading day in {row}"))
}

/// The position of [`SYMBOL`] and its round, asked with query kind 5 argument 2 (body kind 11),
/// once the answer has status 0 (kunlun-position may be starting).
async fn costs(sdk: &Client) -> Result<(PositionSnapshot, Option<RoundCosts>)> {
    let deadline = tokio::time::Instant::now() + T;
    let r = loop {
        let r = sdk.query(QueryKind::PositionsCosts).await?;
        if r.is_ok() {
            break r;
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "query kind 5 argument 2 answered status {}: {r:?}",
            r.status
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    ensure!(r.kind == QueryKind::PositionsCosts, "{r:?}");
    ensure!(
        r.rounds.len() == r.positions.len() && r.intraday.len() == r.positions.len(),
        "body kind 11 carries a round and the intraday figures of every position: {r:?}"
    );
    let i = r
        .positions
        .iter()
        .position(|p| p.symbol == SYMBOL)
        .with_context(|| format!("no {SYMBOL} position: {r:?}"))?;
    Ok((r.positions[i].clone(), r.rounds[i]))
}

/// The round columns of kunlun-data's symbol row of `account` in [`SYMBOL`] once `pred` holds
/// for them.
async fn stored_round(cluster: &Cluster, account: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let sql = format!(
        "SELECT trading_day, qty, round_since_day, CAST(lc AS CHAR) AS lc, lc_qty, CAST(lc_amt AS CHAR) AS lc_amt, CAST(lc_fee AS CHAR) AS lc_fee, \
         CAST(lc_tax AS CHAR) AS lc_tax, CAST(ended_lc AS CHAR) AS ended_lc, ended_qty, CAST(avg_cost AS CHAR) AS avg_cost, \
         CAST(cum_realized AS CHAR) AS cum_realized FROM position_pnl WHERE level = 3 AND full_account = '{account}' AND symbol = '{SYMBOL}' AND trade_class = 0"
    );
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster.data_rows(&sql).await;
        if let Ok(rows) = &rows {
            if let [r] = rows.as_slice() {
                if pred(r) {
                    return Ok(r.clone());
                }
            }
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-data never stored {what} for {account}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Rows of `sql` against kunlun-data's SQLite file once `pred` holds for them.
async fn data_rows_when(
    cluster: &Cluster,
    sql: &str,
    what: &str,
    pred: impl Fn(&[Value]) -> bool,
) -> Result<Vec<Value>> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster.data_rows(sql).await;
        if let Ok(rows) = &rows {
            if pred(rows) {
                return Ok(rows.clone());
            }
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-data never held {what}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// [`ACCOUNT`] trades [`SYMBOL`] (fee 0.1%, no tax; the last trade is the mark):
///
/// | Fill | qty | EC (`avg_cost`) | LC | LC of the round that ended today |
/// |---|---|---|---|---|
/// | buy 200 @ 1700.00 (fee 340) | 200 | 340,340 ÷ 200 = 1701.70 | — | — |
/// | sell 100 @ 1710.00 (fee 171) | 100 | 1701.70 | (171,000 − 171) ÷ 100 = 1708.29 | — |
/// | sell 100 @ 1720.00 (fee 172) | 0 | — | — | (170,829 + 171,828) ÷ 200 = 1713.285 |
/// | buy 100 @ 1730.00 (fee 173) | 100 | 1731.73 | — (a new round) | 1713.285 |
///
/// The client reads each state with query kind 5 argument 2 through the gateway and dispatch,
/// kunlun-data stores it on the symbol row (and in a history sample), and kunlun-position answers
/// the same rounds after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn liquidation_costs_reach_the_client_and_the_database() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions {
        gateway: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        let web = cluster.internet_client().await.context("SDK login")?;
        let sdk = web.sdk().context("an SDK client")?.clone();

        // A running round with a close: the LC of the sale, the EC of what is left.
        filled(&mut dma, Side::Buy, 200, px(170_000, 2)).await?;
        filled(&mut dma, Side::Sell, 100, px(171_000, 2)).await?;
        let row = symbol_row(&cluster, ACCOUNT, "the partial close", |r| r["qty"] == 100 && r["lc_qty"] == 100).await?;
        let day = day_of(&row)?;
        ensure!(row["avg_cost"] == "1701.700000" && row["lc"] == "1708.290000" && row["round_since_day"] == day, "{row}");
        ensure!((amt(&row, "lc_amt")?, amt(&row, "lc_fee")?, amt(&row, "lc_tax")?) == (a("171000"), a("171"), Amount::ZERO), "{row}");
        ensure!(row["ended_lc"].is_null() && row["ended_qty"] == 0, "{row}");
        let (p, round) = costs(&sdk).await?;
        let c = round.with_context(|| format!("no round of a running position: {p:?}"))?;
        ensure!(p.qty == 100 && p.trading_day == day && same(p.avg_cost, "1701.70"), "{p:?}");
        ensure!(c.since_day == day && same(c.lc, "1708.29") && (c.lc_qty, c.lc_amt, c.lc_fee, c.lc_tax) == (100, a("171000"), a("171"), Amount::ZERO), "{c:?}");
        ensure!(c.ended_lc.is_none() && c.ended_qty == 0 && same(c.lc_avg_px(2), "1710.00"), "{c:?}");
        stored_round(&cluster, ACCOUNT, "the running round", |r| {
            r["qty"] == 100 && r["round_since_day"] == day && field(r, "lc") == Some(a("1708.29")) && r["lc_qty"] == 100 &&
                field(r, "lc_amt") == Some(a("171000")) && field(r, "lc_fee") == Some(a("171")) && field(r, "lc_tax") == Some(Amount::ZERO) &&
                r["ended_lc"].is_null() && r["ended_qty"] == 0 && field(r, "avg_cost") == Some(a("1701.7"))
        }).await?;
        data_rows_when(
            &cluster,
            &format!("SELECT round_since_day, CAST(lc AS CHAR) AS lc, lc_qty FROM position_pnl_history WHERE level = 3 AND full_account = '{ACCOUNT}' AND symbol = '{SYMBOL}'"),
            "a history sample of the running round",
            |rows| rows.iter().any(|r| r["round_since_day"] == day && field(r, "lc") == Some(a("1708.29")) && r["lc_qty"] == 100)
        ).await?;

        // Closed to zero: the round ended today; its LC stays until the day rolls.
        filled(&mut dma, Side::Sell, 100, px(172_000, 2)).await?;
        let row = symbol_row(&cluster, ACCOUNT, "the close to zero", |r| r["qty"] == 0 && r["ended_qty"] == 200).await?;
        ensure!(row["ended_lc"] == "1713.285000" && row["lc"].is_null() && row["lc_qty"] == 0 && row["round_since_day"].is_null() && row["avg_cost"].is_null(), "{row}");
        let (p, round) = costs(&sdk).await?;
        let c = round.with_context(|| format!("no round that ended today: {p:?}"))?;
        ensure!(p.qty == 0 && p.avg_cost.is_none(), "{p:?}");
        ensure!(c.since_day == 0 && c.lc.is_none() && c.lc_qty == 0 && c.lc_amt == Amount::ZERO && same(c.ended_lc, "1713.285") && c.ended_qty == 200, "{c:?}");
        stored_round(&cluster, ACCOUNT, "the round that ended", |r| {
            r["qty"] == 0 && r["round_since_day"] == 0 && r["lc"].is_null() && r["lc_qty"] == 0 && field(r, "ended_lc") == Some(a("1713.285")) && r["ended_qty"] == 200
        }).await?;

        // A new round from flat: no close yet, the ended round's LC still shown.
        filled(&mut dma, Side::Buy, 100, px(173_000, 2)).await?;
        let row = symbol_row(&cluster, ACCOUNT, "the new round", |r| r["qty"] == 100 && r["round_since_day"] == day).await?;
        ensure!(row["avg_cost"] == "1731.730000" && row["lc"].is_null() && row["lc_qty"] == 0 && row["ended_lc"] == "1713.285000" && row["ended_qty"] == 200, "{row}");
        let (p, round) = costs(&sdk).await?;
        let c = round.with_context(|| format!("no round of a running position: {p:?}"))?;
        ensure!(p.qty == 100 && same(p.avg_cost, "1731.73"), "{p:?}");
        ensure!(c.since_day == day && c.lc.is_none() && c.lc_qty == 0 && same(c.ended_lc, "1713.285") && c.ended_qty == 200, "{c:?}");
        stored_round(&cluster, ACCOUNT, "the new round", |r| {
            r["qty"] == 100 && r["round_since_day"] == day && r["lc"].is_null() && r["lc_qty"] == 0 && field(r, "ended_lc") == Some(a("1713.285")) && r["ended_qty"] == 200
        }).await?;

        // kunlun-position restarted from its WAL and snapshot: the same rounds.
        cluster.kill(Svc::Position);
        cluster.start_svc(Svc::Position).await?;
        let (q, again) = costs(&sdk).await?;
        ensure!(again == round && (q.qty, q.avg_cost, q.cost) == (p.qty, p.avg_cost, p.cost), "after the restart {q:?} {again:?}, before {p:?} {round:?}");
        let metrics = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics").await?.1;
        ensure!(metrics.contains("kunlun_position_invariant_violations_total 0") && metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
        Ok(())
    }.await;
    finish(cluster, result);
}

/// kunlun-system's `[markets.*]` with the A-share market on Shanghai time, as deployed: the
/// trading day a transfer counts for (`pnl.fund`, the acquisition day of a recalled batch) is then
/// the one kunlun-position books it on, at any time of the run.
fn markets_in_shanghai() -> String {
    "[markets.fx]\nschedule_enabled = true\ntimezone = \"UTC\"\nday_cutoff = \"00:00\"\ntrading_weekdays = [1, 2, 3, 4, 5, 6, 7]\nsessions = []\n\n\
     [markets.cna]\nschedule_enabled = true\ntimezone = \"Asia/Shanghai\"\nday_cutoff = \"00:00\"\ntrading_weekdays = [1, 2, 3, 4, 5, 6, 7]\nsessions = []\n"
        .to_string()
}

/// The directory status once every consumer applied `generation`.
async fn applied_everywhere(client: &ManagerClient, generation: u64) -> Result<DirectoryStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let st = client.directory_status().await?;
        let done = [DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]
            .iter()
            .all(|v| {
                st.consumers.iter().any(|c| {
                    c.view == *v && c.acked_generation >= Some(generation) && c.status == Some(AckStatus::Applied)
                })
            });
        if done {
            return Ok(st);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "generation {generation} was not applied everywhere: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// An admin publishes, and every consumer applies the publication.
async fn publish(client: &ManagerClient, reason: &str) -> Result<()> {
    let published = client
        .directory_publish(DirectoryPublish {
            confirm_shrink: false,
            reason: reason.into(),
        })
        .await?;
    applied_everywhere(client, published.generation).await?;
    Ok(())
}

/// Transfer `uid` of `account` once it is in `state`.
async fn transfer_when(client: &ManagerClient, account: &str, uid: &str, state: TransferState) -> Result<TransferView> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let page = client
            .transfer_list(TransferList {
                account: Some(account.parse()?),
                ..TransferList::default()
            })
            .await?;
        let t = page.items.into_iter().find(|t| t.txn.txn_uid == uid);
        if let Some(t) = t.as_ref().filter(|t| t.state.state == state) {
            return Ok(t.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "transfer {uid} never became {state:?}: {t:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `qty` shares of [`SYMBOL`] from the bank to `account` at `cost_basis`.
fn allocation(account: &str, qty: i64, cost_basis: Option<&str>) -> Result<TransferAllocate> {
    Ok(TransferAllocate {
        full_account: account.parse()?,
        asset: Asset::stock(SYMBOL),
        amount_minor: None,
        qty: Some(qty),
        cost_basis: cost_basis.map(String::from),
        reason: "e2e".into(),
    })
}

/// `qty` shares of [`SYMBOL`] (everything with `None`) from `account` back to the bank at
/// `cost_basis`.
fn recall(account: &str, qty: Option<i64>, cost_basis: Option<&str>) -> Result<TransferRecall> {
    Ok(TransferRecall {
        full_account: account.parse()?,
        asset: Asset::stock(SYMBOL),
        amount_minor: None,
        qty,
        zeroing: qty.is_none(),
        partial_policy: PartialPolicy::Allow,
        cost_basis: cost_basis.map(String::from),
        reason: "e2e".into(),
    })
}

/// The code and `reason` of a refused write.
fn refusal<T: std::fmt::Debug>(r: &Result<T, kunlun_manager_client::Error>) -> (Option<u32>, Option<String>) {
    let e = r.as_ref().err().and_then(|e| e.manager_error());
    (e.map(|m| m.code), e.and_then(|m| m.reason.clone()))
}

/// The bank's batch `batch_id` of [`SYMBOL`].
fn batch<'a>(bank: &'a BankView, batch_id: &str) -> Result<&'a BankLot> {
    bank.lots
        .iter()
        .find(|l| l.batch_id == batch_id && l.symbol == SYMBOL)
        .with_context(|| format!("no batch {batch_id} in {bank:?}"))
}

/// Price, fee and tax of a batch.
fn batch_cost(b: &BankLot) -> (Option<Amount>, Option<Amount>, Option<Amount>) {
    (
        dec(Some(b.px.as_str())),
        dec(Some(b.fee.as_str())),
        dec(Some(b.tax.as_str())),
    )
}

/// The A-share CNY row of `pnl.fund` of [`FUND`] once `pred` holds for it.
async fn fund_row(client: &ManagerClient, what: &str, pred: impl Fn(&PnlRow) -> bool) -> Result<PnlRow> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let answer = client
            .pnl_fund(PnlFund {
                fund: Some(FUND.into()),
                ..PnlFund::default()
            })
            .await;
        if let Ok(p) = &answer {
            if let Some(r) = p
                .rows
                .iter()
                .find(|r| r.market == Market::CnA && r.ccy.as_str() == "CNY" && pred(r))
            {
                return Ok(r.clone());
            }
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "pnl.fund never showed {what}: {answer:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// Σ of the cumulative realized and the unrealized PnL of the A-share rows of `pnl.accounts` of
/// [`FUND`].
async fn accounts_pnl(client: &ManagerClient) -> Result<Amount> {
    let answer = client
        .pnl_accounts(PnlAccounts {
            fund: Some(FUND.into()),
            ..PnlAccounts::default()
        })
        .await?;
    Ok(answer
        .rows
        .iter()
        .filter(|r| r.market == Market::CnA)
        .map(|r| r.figures.cum_realized + r.figures.unrealized)
        .sum())
}

/// The bank of [`FUND`] holds 10,000 shares of [`SYMBOL`] bought at 1500.00 with a fee of 300.00
/// and a tax of 100.00; the quotes file marks the symbol at 1700.00 (also its previous close).
///
/// | Step | [`A1`] | [`A2`] | Bank | Bank transfer PnL (day / cum) |
/// |---|---|---|---|---|
/// | shares without a cost basis: E4005 `cost_basis_required` | — | — | 10,000 free | 0 / 0 |
/// | allocations: 2,000 at 1600.00 to A1, 1,000 at 1450.00 to A2 | 2,000 @ 1600 (EC 1600) | 1,000 @ 1450 (EC 1450) | 7,000; batch fee 210, tax 70 | 3,200,000 − 3,000,080 = 199,920 and 1,450,000 − 1,500,040 = −50,040: 149,880 / 149,880 |
/// | recalls at 1700.00: 500 of A1, everything of A2 | 1,500 @ 1600, LC 1700, cum realized 50,000 | flat, ended LC 1700, cum realized 250,000 | `ACQ-{txn_seq}-1` 500 @ 1700 and 1,000 @ 1700, fee and tax 0 | 0 each: 149,880 / 149,880 |
///
/// The fund total, the accounts' cumulative realized and unrealized PnL plus the bank transfer
/// PnL, is 599,880 = 3,000 × 1700.00 − (3,000 × 1500.00 + 90 + 30) whatever the cost basis of the
/// allocations, and the recalls at the mark leave it unchanged.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shares_move_at_their_cost_basis_and_the_bank_keeps_the_difference() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        share_transfers_all_day: true,
        position_quotes: true,
        position_all_day_cna: true,
        system_markets: markets_in_shanghai(),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let (admin, _events) = cluster.manager_client().await?;
        admin
            .fund_create(FundCreate {
                code: FUND.into(),
                name: "Cost fund".into(),
                first_manager: Some(FirstManager::New { username: "mgr01".into(), display_name: String::new(), password: None }),
                initial_bank: vec![FundItem {
                    asset: Asset::stock(SYMBOL),
                    amount_minor: None,
                    qty: Some(10_000),
                    cost: Some(CostLot { px: "1500.00".into(), fee: "300.00".into(), tax: "100.00".into(), origin_day: None }),
                }],
            }).await?;
        for (account, name) in [(A1, "Cost client one"), (A2, "Cost client two")] {
            let created = admin
                .account_create(AccountCreate { fund_code: FUND.into(), name: name.into(), markets: vec![Market::CnA], password: Some(Secret::new(CLIENT_PASSWORD)) }).await?;
            ensure!(created.account.full_account.to_string() == account, "{created:?}");
        }
        let bank = admin.bank_get(BankKey { fund_code: FUND.into() }).await?;
        let funded = bank.lots.iter().find(|l| l.symbol == SYMBOL).context("the funded batch")?.batch_id.clone();

        // Shares without a cost basis are refused, nothing reserved or recorded.
        let bare = admin.transfer_allocate(allocation(A1, 2_000, None)?).await;
        ensure!(refusal(&bare) == (Some(4005), Some("cost_basis_required".into())), "{bare:?}");
        let bare = admin.transfer_recall(recall(A1, None, None)?).await;
        ensure!(refusal(&bare) == (Some(4005), Some("cost_basis_required".into())), "{bare:?}");
        let bank = admin.bank_get(BankKey { fund_code: FUND.into() }).await?;
        let b = batch(&bank, &funded)?;
        ensure!((b.free_qty, b.reserved_qty) == (10_000, 0), "{b:?}");
        let listed = admin.transfer_list(TransferList { fund: Some(FUND.into()), ..TransferList::default() }).await?;
        ensure!(listed.items.iter().all(|t| !matches!(t.txn.kind, TransferKind::Allocate | TransferKind::Recall)), "no transfer recorded: {listed:?}");

        // Allocations at a cost basis above and below the batch cost.
        cluster.write_position_quotes(&format!("[[quote]]\nmarket = \"cna\"\nsymbol = \"{SYMBOL}\"\nlast = \"1700.00\"\nprev_close = \"1700.00\"\n"))?;
        let t1 = admin.transfer_allocate(allocation(A1, 2_000, Some("1600.00"))?).await?.transfer.txn.txn_uid;
        let t2 = admin.transfer_allocate(allocation(A2, 1_000, Some("1450.00"))?).await?.transfer.txn.txn_uid;
        publish(&admin, "e2e allocations at a cost basis").await?;
        let v1 = transfer_when(&admin, A1, &t1, TransferState::Effective).await?;
        ensure!(dec(v1.txn.basis_px.as_deref()) == Some(a("1600")) && dec(v1.state.transfer_pnl.as_deref()) == Some(a("199920")), "{v1:?}");
        let v2 = transfer_when(&admin, A2, &t2, TransferState::Effective).await?;
        ensure!(dec(v2.txn.basis_px.as_deref()) == Some(a("1450")) && dec(v2.state.transfer_pnl.as_deref()) == Some(a("-50040")), "{v2:?}");

        // The accounts' lots at the basis: EC = the basis, a round started today.
        let r1 = symbol_row(&cluster, A1, "2,000 shares at the cost basis", |r| r["qty"] == 2_000 && r["mark_kind"] == "quote").await?;
        let day = day_of(&r1)?;
        ensure!(r1["q_open"] == 2_000 && r1["avg_cost"] == "1600.000000" && amt(&r1, "cost")? == a("3200000") && amt(&r1, "unrealized")? == a("200000"), "{r1}");
        ensure!(r1["round_since_day"] == day && r1["lc"].is_null() && amt(&r1, "cum_realized")? == Amount::ZERO, "{r1}");
        let r2 = symbol_row(&cluster, A2, "1,000 shares at the cost basis", |r| r["qty"] == 1_000 && r["mark_kind"] == "quote").await?;
        ensure!(r2["avg_cost"] == "1450.000000" && amt(&r2, "unrealized")? == a("250000") && r2["round_since_day"] == day, "{r2}");
        let lots = cluster.position_get(&format!("/admin/lots?account={A1}")).await?;
        let lots = lots["lots"].as_array().cloned().unwrap_or_default();
        ensure!(
            lots.len() == 1 &&
                lots.iter().all(|l| {
                    l["qty"] == 2_000 && field(l, "open_px") == Some(a("1600")) && field(l, "open_fee") == Some(Amount::ZERO) && field(l, "open_tax") == Some(Amount::ZERO) &&
                        l["open_exec_id"].as_str().is_some_and(|x| x.starts_with(&format!("XFER-{t1}-")))
                }),
            "{lots:?}"
        );
        let web1 = cluster.internet_client_as(A1, CLIENT_PASSWORD).await.context("A1 logs in")?;
        let sdk1 = web1.sdk().context("an SDK client")?.clone();
        let (p, round) = costs(&sdk1).await?;
        let c = round.with_context(|| format!("no round of the allocated shares: {p:?}"))?;
        ensure!(p.qty == 2_000 && same(p.avg_cost, "1600"), "{p:?}");
        ensure!(c.since_day == day && c.lc.is_none() && c.lc_qty == 0 && c.ended_lc.is_none(), "{c:?}");

        // The bank: the batch leaves at its cost, its fee and tax shared by quantity; the
        // difference to the basis is the bank transfer PnL of the day.
        let bank = admin.bank_get(BankKey { fund_code: FUND.into() }).await?;
        let b = batch(&bank, &funded)?;
        ensure!((b.free_qty, b.reserved_qty) == (7_000, 0) && batch_cost(b) == (Some(a("1500")), Some(a("210")), Some(a("70"))), "{b:?}");
        let f = fund_row(&admin, "the allocated shares at the mark", |r| r.figures.unrealized == a("450000")).await?;
        let tp = f.transfer_pnl.with_context(|| format!("no bank transfer PnL: {f:?}"))?;
        ensure!(tp == TransferPnl { day: a("149880"), cum: a("149880") } && f.trading_day == Some(day), "{f:?}");
        ensure!(f.figures.cum_realized + f.figures.unrealized + tp.cum == a("599880"), "the fund total: {f:?}");
        ensure!(accounts_pnl(&admin).await? == f.figures.cum_realized + f.figures.unrealized, "the fund row adds up its accounts: {f:?}");

        // Recalls at the mark: 500 of A1's 2,000, everything of A2.
        let back1 = admin.transfer_recall(recall(A1, Some(500), Some("1700.00"))?).await?.transfer.txn;
        let back2 = admin.transfer_recall(recall(A2, None, Some("1700.00"))?).await?.transfer.txn;
        publish(&admin, "e2e recalls at a cost basis").await?;
        let v = transfer_when(&admin, A1, &back1.txn_uid, TransferState::Effective).await?;
        ensure!(v.state.applied_qty == Some(500) && dec(v.txn.basis_px.as_deref()) == Some(a("1700")) && dec(v.state.transfer_pnl.as_deref()) == Some(Amount::ZERO), "{v:?}");
        let v = transfer_when(&admin, A2, &back2.txn_uid, TransferState::Effective).await?;
        ensure!(v.state.applied_qty == Some(1_000) && dec(v.state.transfer_pnl.as_deref()) == Some(Amount::ZERO), "{v:?}");

        // A1: the oldest lots closed at the basis: LC = the basis, 500 × 1700 − 800,000 realized
        // into the cumulative realized PnL, the EC of the rest unchanged.
        let r1 = symbol_row(&cluster, A1, "the partial recall", |r| r["qty"] == 1_500).await?;
        ensure!(r1["q_open"] == 1_500 && r1["avg_cost"] == "1600.000000" && r1["lc"] == "1700.000000" && r1["lc_qty"] == 500 && r1["round_since_day"] == day, "{r1}");
        ensure!((amt(&r1, "cum_realized")?, amt(&r1, "realized")?, amt(&r1, "unrealized")?) == (a("50000"), Amount::ZERO, a("150000")), "{r1}");
        let acct = cluster.position_pnl("account", &format!("account={A1}&market=cna")).await?;
        ensure!(acct.len() == 1 && amt(&acct[0], "cum_realized")? == a("50000"), "the account's cumulative realized PnL: {acct:?}");
        let (p, round) = costs(&sdk1).await?;
        let c = round.with_context(|| format!("no round after the recall: {p:?}"))?;
        ensure!(p.qty == 1_500 && same(p.avg_cost, "1600") && c.since_day == day && same(c.lc, "1700") && c.lc_qty == 500 && c.lc_fee == Amount::ZERO, "{p:?} {c:?}");

        // A2: flat, the round ended at the basis.
        let r2 = symbol_row(&cluster, A2, "the recall of everything", |r| r["qty"] == 0).await?;
        ensure!(r2["ended_lc"] == "1700.000000" && r2["ended_qty"] == 1_000 && r2["lc"].is_null() && r2["round_since_day"].is_null(), "{r2}");
        ensure!(amt(&r2, "cum_realized")? == a("250000") && amt(&r2, "unrealized")? == Amount::ZERO, "{r2}");
        let web2 = cluster.internet_client_as(A2, CLIENT_PASSWORD).await.context("A2 logs in")?;
        let (p, round) = costs(web2.sdk().context("an SDK client")?).await?;
        let c = round.with_context(|| format!("no round that ended today: {p:?}"))?;
        ensure!(p.qty == 0 && c.since_day == 0 && c.lc.is_none() && same(c.ended_lc, "1700") && c.ended_qty == 1_000, "{p:?} {c:?}");

        // The bank: each recall a new batch at the basis, acquired today; the funded batch keeps
        // its 7,000.
        let bank = admin.bank_get(BankKey { fund_code: FUND.into() }).await?;
        for (txn, qty) in [(&back1, 500), (&back2, 1_000)] {
            let acq = batch(&bank, &format!("ACQ-{}-1", txn.txn_seq))?;
            ensure!(acq.free_qty == qty && acq.origin_day == day && batch_cost(acq) == (Some(a("1700")), Some(Amount::ZERO), Some(Amount::ZERO)), "{acq:?}");
        }
        ensure!(batch(&bank, &funded)?.free_qty == 7_000 && bank.lots.iter().filter(|l| l.symbol == SYMBOL).count() == 3, "{bank:?}");

        // The fund total is unchanged: the recalls at the mark turned unrealized PnL into realized
        // PnL, and the bank transfer PnL stays.
        let f = fund_row(&admin, "the recalled shares", |r| r.figures.cum_realized == a("300000")).await?;
        let tp = f.transfer_pnl.with_context(|| format!("no bank transfer PnL: {f:?}"))?;
        ensure!(tp == TransferPnl { day: a("149880"), cum: a("149880") } && f.figures.unrealized == a("150000"), "{f:?}");
        ensure!(f.figures.cum_realized + f.figures.unrealized + tp.cum == a("599880"), "the fund total: {f:?}");
        ensure!(accounts_pnl(&admin).await? == a("450000"), "the accounts' PnL");

        // kunlun-data: the recalls' FIFO matches at the basis, the rounds of the symbol rows, and
        // the system store's cost bases and bank transfer PnL.
        for (txn, account, qty, realized) in [(&back1, A1, 500, "50000"), (&back2, A2, 1_000, "250000")] {
            let sql = format!(
                "SELECT full_account, qty, close_order_id, trading_day, CAST(close_px AS CHAR) AS close_px, CAST(close_fee AS CHAR) AS close_fee, \
                 CAST(close_tax AS CHAR) AS close_tax, CAST(realized AS CHAR) AS realized FROM position_fifo_match WHERE close_exec_id = 'RECALL-{}'",
                txn.txn_uid
            );
            let rows = data_rows_when(&cluster, &sql, "the recall's FIFO match", |rows| rows.len() == 1).await?;
            let m = &rows[0];
            ensure!(m["full_account"] == account && m["qty"] == qty && m["close_order_id"] == 0 && m["trading_day"] == day, "{m}");
            ensure!(field(m, "close_px") == Some(a("1700")) && field(m, "close_fee") == Some(Amount::ZERO) && field(m, "close_tax") == Some(Amount::ZERO) && field(m, "realized") == Some(a(realized)), "{m}");
        }
        stored_round(&cluster, A1, "the round after the partial recall", |r| {
            r["qty"] == 1_500 && r["round_since_day"] == day && field(r, "lc") == Some(a("1700")) && r["lc_qty"] == 500 && field(r, "cum_realized") == Some(a("50000"))
        }).await?;
        stored_round(&cluster, A2, "the round the recall ended", |r| {
            r["qty"] == 0 && r["round_since_day"] == 0 && r["lc"].is_null() && field(r, "ended_lc") == Some(a("1700")) && r["ended_qty"] == 1_000
        }).await?;
        let want = [(&t1, "1600", "199920"), (&t2, "1450", "-50040"), (&back1.txn_uid, "1700", "0"), (&back2.txn_uid, "1700", "0")];
        let deadline = tokio::time::Instant::now() + T;
        loop {
            let mut stored = Vec::new();
            for (uid, _, _) in want {
                let rows = cluster
                    .system_rows(
                        &format!(
                            "SELECT CAST(t.basis_px AS CHAR) AS basis_px, CAST(e.transfer_pnl AS CHAR) AS transfer_pnl FROM ledger_txn t JOIN ledger_event e ON e.txn_uid = t.txn_uid \
                             WHERE t.txn_uid = '{uid}' AND e.event_kind = 'applied'"
                        )
                    ).await?;
                stored.push(rows.first().map(|r| (field(r, "basis_px"), field(r, "transfer_pnl"))));
            }
            if stored.iter().zip(want).all(|(s, (_, basis, pnl))| *s == Some((Some(a(basis)), Some(a(pnl))))) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("the system store holds {stored:?} for the transfers {want:?}");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        drop((web1, web2));
        admin.close().await;
        Ok(())
    }.await;
    finish(cluster, result);
}
