//! End-to-end scenario of the fund PnL: a manager-app admin creates fund `B001` with its
//! manager and an account, publishes, and the account trades an A-share and an FX pair through the
//! gateway while the imported account `A0010000001` (fund `A001`) buys the same A-share at the
//! same price.
//! kunlun-system reads the PnL from kunlun-position over K27: rows per (market, currency), the
//! admin sees both funds, the manager of `B001` only its own (another fund or its account is
//! refused with E2300), the account's detail has its symbols, lots and cash, and closing an
//! account kunlun-position still holds positions for is refused. The fund board of `B001`
//! (`pnl.fund_board`) is its `pnl.fund` row, its symbol rows with the day's matched fills, and the
//! cash of its accounts added up; the manager is refused the board of `A001`. With kunlun-position
//! stopped the PnL answers E6102 (retriable); after its restart the same figures come back.
//!
//! The max drawdown across a day: the account opens a round in an A-share, the day closes (order
//! restarted with its A-share day starting at 00:01, so its next report carries the next date and
//! rolls kunlun-position), the price falls, the position goes flat, and the account buys again on
//! the same day. At every step the client's answers through the gateway (query kind 5 argument 3,
//! kind 6 argument 1) with the row's own point are kunlun-position's admin rows, the manager's
//! `pnl.account_detail` rows are the same rows, kunlun-data's `position_pnl` keeps them (the final
//! rows of the day at its close), and a restart of kunlun-position answers the same.
//!
//! The summary of the day across a day: the end-of-day lines of the account, its fund, and the
//! total carry their cash, the day's fills matched and added up, and the session, and kunlun-data's
//! final rows hold the same; a K27 query with `active_only` (over kunlun-system's
//! `position_admin` channel) leaves out the track that went flat the day before.
//!
//! The fund board and its days across a day: after the day ends, `pnl.fund_board` lists the active
//! tracks only unless `all_symbols`, and `pnl.fund_days` answers the ended day as the end-of-day
//! fund line (figures, market value, cash, matched fills, session, drawdown) and a weekend day
//! stored without a day summary as a derived day with `session` false. `pnl.account_days` answers
//! the ended day of each account as its end-of-day account line and the weekend day from the
//! account's own rows, and the accounts' additive figures add up to the fund's days.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::sync::Arc;
use std::time::Duration;

use anyhow::{ensure, Context, Result};
use bytes::Bytes;
use kunlun_client::{Client, QueryKind};
use kunlun_common::data_query::position::Derived;
use kunlun_common::directory::{AckStatus, DirectoryView};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::manager::model::{DirectoryStatus, Secret};
use kunlun_common::manager::ops::{
    AccountClose, AccountCreate, AccountKey, DirectoryPublish, FirstManager, FundCreate, FundDayView, PnlAccountDays,
    PnlAccountDetail, PnlAccounts, PnlAnswer, PnlFund, PnlFundBoard, PnlFundDays, SessionSource,
};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::admin::{AdminResult, PnlQuery, PositionFilter, TransferPnl};
use kunlun_common::position::{
    Amount, Ccy, DrawdownEnded, DrawdownTrack, DrawdownWindow, FundScope, PnlLevel, PositionAdminAnswer,
    PositionAdminQuery, PositionSnapshot,
};
use kunlun_common::redundant_channel::{run_reconnect_loop, AckModel, RedundantChannel, RedundantConfig};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use kunlun_e2e::cluster::ACCOUNT;
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, Svc, TestClient};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);
const NEW_ACCOUNT: &str = "B0010000001";
const NEW_PASSWORD: &str = "e2e-client-password-1";
const MANAGER: &str = "mgr01";
const MANAGER_PASSWORD: &str = "e2e-manager-password-1";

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

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

/// Submit a limit order and await its complete fill.
async fn filled(
    client: &mut TestClient,
    symbol: &str,
    market: Market,
    side: Side,
    qty: u64,
    price: Price,
) -> Result<()> {
    let client_ref = client.new_limit(symbol, Some(market), side, qty, price);
    let cl = client.clordid_of(client_ref, T).await?;
    client
        .wait_exec(&format!("{cl} 150=0"), T, |e| is_exec(e, &cl, ExecType::New))
        .await?;
    client
        .wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
            is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
        })
        .await?;
    Ok(())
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
            "timed out waiting for generation {generation} everywhere: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `pnl.fund` once it shows `rows` rows.
async fn fund_rows(client: &ManagerClient, rows: usize) -> Result<PnlAnswer> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        match client.pnl_fund(PnlFund::default()).await {
            Ok(p) if p.rows.len() >= rows => return Ok(p),
            other => ensure!(
                tokio::time::Instant::now() < deadline,
                "pnl.fund never showed {rows} rows: {other:?}"
            ),
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// `(fund, market, ccy, day_net, market_value)` of every row, sorted.
fn summary(p: &PnlAnswer) -> Vec<(String, String, String, Amount, Amount)> {
    let mut rows: Vec<_> = p
        .rows
        .iter()
        .map(|r| {
            (
                r.fund.clone().unwrap_or_default(),
                r.market.as_str().to_string(),
                r.ccy.as_str().to_string(),
                r.figures.day_net,
                r.figures.market_value,
            )
        })
        .collect();
    rows.sort();
    rows
}

fn code_of<T: std::fmt::Debug>(r: &Result<T, kunlun_manager_client::Error>) -> Option<u32> {
    r.as_ref().err().and_then(|e| e.manager_error()).map(|m| m.code)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fund_pnl_comes_from_position_within_the_managers_funds() {
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let (admin, _events) = cluster.manager_client().await?;

        // Fund B001 with its manager and an account; published and applied everywhere.
        admin
            .fund_create(FundCreate {
                code: "B001".into(),
                name: "PnL fund".into(),
                first_manager: Some(FirstManager::New {
                    username: MANAGER.into(),
                    display_name: String::new(),
                    password: Some(Secret::new(MANAGER_PASSWORD)),
                }),
                initial_bank: Vec::new(),
            })
            .await?;
        let created = admin
            .account_create(AccountCreate {
                fund_code: "B001".into(),
                name: "PnL client".into(),
                markets: vec![Market::Fx, Market::CnA],
                password: Some(Secret::new(NEW_PASSWORD)),
            })
            .await?;
        ensure!(created.account.full_account.to_string() == NEW_ACCOUNT, "{created:?}");
        let published = admin
            .directory_publish(DirectoryPublish {
                confirm_shrink: false,
                reason: "e2e pnl".into(),
            })
            .await?;
        applied_everywhere(&admin, published.generation).await?;

        // B0010000001: 200 of 600519 at 1700.00 and 100,000 EURUSD at 1.08345; A0010000001: 100
        // of 600519 at 1700.00. The last trade is the mark and equals every fill price, so each
        // row's day_net is minus its fee of 0.1% (rounded up to the cent).
        let mut trader = cluster
            .internet_client_as(NEW_ACCOUNT, NEW_PASSWORD)
            .await
            .context("the published account logs in")?;
        filled(&mut trader, "600519", Market::CnA, Side::Buy, 200, px(170_000, 2)).await?;
        filled(&mut trader, "EURUSD", Market::Fx, Side::Buy, 100_000, px(108_345, 5)).await?;
        let mut other = cluster
            .internet_client()
            .await
            .context("the imported account logs in")?;
        filled(&mut other, "600519", Market::CnA, Side::Buy, 100, px(170_000, 2)).await?;

        // The admin: both funds, one row per (market, currency), as kunlun-position computes them.
        let all = fund_rows(&admin, 3).await?;
        let want = vec![
            (
                "A001".to_string(),
                "cna".to_string(),
                "CNY".to_string(),
                a("-170"),
                a("170000"),
            ),
            (
                "B001".to_string(),
                "cna".to_string(),
                "CNY".to_string(),
                a("-340"),
                a("340000"),
            ),
            (
                "B001".to_string(),
                "fx".to_string(),
                "USD".to_string(),
                a("-108.35"),
                a("108345"),
            ),
        ];
        ensure!(summary(&all) == want, "{:?}", summary(&all));
        let direct = cluster.position_pnl("fund", "fund=B001&market=fx").await?;
        ensure!(
            direct.len() == 1 && direct[0]["day_net"] == "-108.35" && direct[0]["accounts"] == 1,
            "position's own row: {direct:?}"
        );

        // The manager of B001: its fund only; another fund or its account is refused.
        let (mgr, _mgr_events) = cluster.manager_client_as(MANAGER, MANAGER_PASSWORD).await?;
        mgr.change_password(MANAGER_PASSWORD, "e2e-manager-password-2").await?;
        let mine = mgr.pnl_fund(PnlFund::default()).await?;
        ensure!(summary(&mine) == want[1..], "{:?}", summary(&mine));
        let usd = mgr
            .pnl_fund(PnlFund {
                fund: Some("B001".into()),
                filter: kunlun_common::manager::ops::PnlFilter {
                    market: None,
                    ccy: Some(kunlun_common::position::Ccy::USD),
                },
            })
            .await?;
        ensure!(summary(&usd) == want[2..], "{:?}", summary(&usd));
        let refused = mgr
            .pnl_fund(PnlFund {
                fund: Some("A001".into()),
                ..PnlFund::default()
            })
            .await;
        ensure!(code_of(&refused) == Some(2300), "{refused:?}");
        let refused = mgr
            .pnl_account_detail(PnlAccountDetail {
                full_account: ACCOUNT.parse()?,
                filter: Default::default(),
            })
            .await;
        ensure!(code_of(&refused) == Some(2300), "{refused:?}");
        let accounts = mgr.pnl_accounts(PnlAccounts::default()).await?;
        ensure!(
            accounts.rows.len() == 2
                && accounts
                    .rows
                    .iter()
                    .all(|r| r.full_account.map(|x| x.to_string()).as_deref() == Some(NEW_ACCOUNT)),
            "{accounts:?}"
        );

        // The board of B001: its fund row is pnl.fund's, its symbol row carries the day's matched
        // fills (the only track traded today, so it is active), its cash adds up the accounts';
        // the board of A001 is another manager's.
        let board_of = |fund: &str, all_symbols| PnlFundBoard {
            fund: fund.into(),
            market: Market::CnA,
            ccy: None,
            all_symbols,
        };
        let board = mgr.pnl_fund_board(board_of("B001", false)).await?;
        let row = mine
            .rows
            .iter()
            .find(|r| r.market == Market::CnA)
            .context("B001's A-share row")?;
        ensure!(
            board.fund.len() == 1
                && board.fund[0].figures == row.figures
                && board.fund[0].transfer_pnl == Some(TransferPnl::default()),
            "{board:?}"
        );
        ensure!(
            board.session.get("cna") == Some(&weekday(row.trading_day.unwrap_or(0)))
                && board.fund[0].session == Some(weekday(row.trading_day.unwrap_or(0))),
            "{board:?}"
        );
        let intraday = board
            .symbols
            .first()
            .and_then(|s| s.extra.get("intraday"))
            .cloned()
            .unwrap_or(Value::Null);
        ensure!(
            board.symbols.len() == 1 && intraday["open_qty"] == 200 && intraday["round_qty"] == 0,
            "{:?}",
            board.symbols
        );
        ensure!(
            mgr.pnl_fund_board(board_of("B001", true)).await?.symbols.len() == 1,
            "every track is active today"
        );
        let funding = funding_sum(&cluster, "B001", "CNY").await?;
        let cny = board.cash.iter().find(|c| c.ccy == Ccy::CNY).context("CNY cash")?;
        ensure!(
            (cny.accounts, cny.transfers, cny.flows, cny.cash) == funding && cny.cash == a("-340340"),
            "{:?} against {funding:?}",
            board.cash
        );
        let refused = mgr.pnl_fund_board(board_of("A001", false)).await;
        ensure!(code_of(&refused) == Some(2300), "{refused:?}");

        // The account's detail: two symbols, two lots, its cash per currency.
        let d = mgr
            .pnl_account_detail(PnlAccountDetail {
                full_account: NEW_ACCOUNT.parse()?,
                filter: Default::default(),
            })
            .await?;
        let symbols: Vec<String> = d
            .symbols
            .iter()
            .filter_map(|r| r.extra.get("symbol").and_then(|s| s.as_str()).map(str::to_string))
            .collect();
        ensure!(
            symbols.len() == 2 && symbols.contains(&"600519".to_string()) && symbols.contains(&"EURUSD".to_string()),
            "{symbols:?}"
        );
        ensure!(
            d.lots.len() == 2 && d.lots.iter().all(|l| l.full_account.to_string() == NEW_ACCOUNT),
            "{:?}",
            d.lots
        );
        let cny = d.cash.iter().find(|c| c.ccy.as_str() == "CNY").context("CNY cash")?;
        ensure!(
            cny.cash == a("-340340") && cny.flows == a("-340340") && cny.recallable == Amount::ZERO,
            "{cny:?}"
        );
        let usd_cash = d.cash.iter().find(|c| c.ccy.as_str() == "USD").context("USD cash")?;
        ensure!(
            usd_cash.margin == a("108.35") && usd_cash.recallable == Amount::ZERO,
            "{usd_cash:?}"
        );

        // Closing the account is refused while kunlun-position holds its positions.
        let version = mgr
            .account_get(AccountKey {
                full_account: NEW_ACCOUNT.parse()?,
            })
            .await?
            .version;
        let closing = mgr
            .account_close(AccountClose {
                full_account: NEW_ACCOUNT.parse()?,
                version,
                reason: "e2e".into(),
            })
            .await;
        let e = closing
            .as_ref()
            .err()
            .and_then(|e| e.manager_error())
            .cloned()
            .context("a refusal")?;
        ensure!(
            e.code == 4005
                && e.reason.as_deref() == Some("account_not_empty")
                && e.message.contains("200 of cna 600519"),
            "{e:?}"
        );

        // kunlun-position stopped: E6102, retriable; restarted: the same rows from its WAL.
        cluster.kill(Svc::Position);
        let deadline = tokio::time::Instant::now() + T;
        let down = loop {
            let r = admin.pnl_fund(PnlFund::default()).await;
            if let Some(m) = r.as_ref().err().and_then(|e| e.manager_error()) {
                break m.clone();
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "pnl.fund still answered with kunlun-position stopped: {r:?}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        ensure!(
            down.code == 6102
                && down.retriable
                && down.slug == "position_unavailable"
                && down.retry_after_ms == Some(500),
            "{down:?}"
        );
        cluster.start_svc(Svc::Position).await?;
        let again = fund_rows(&admin, 3).await?;
        ensure!(summary(&again) == want, "{:?}", summary(&again));

        drop((trader, other));
        mgr.close().await;
        admin.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

const SYMBOL: &str = "600519";

/// order's engines with its A-share trading day starting at 00:01 Shanghai time: away from the
/// midnight its reports carry the next date at once, as after the day's rollover.
const NEXT_DAY_ENGINES: &str = "[engine.fx]\nenabled = true\n\n[engine.cna]\nenabled = true\n\n\
     [markets.cna]\nmarket = \"cna\"\ntimezone = \"Asia/Shanghai\"\nday_cutoff = \"00:01\"\nprice_scale = 2\nbuy_lot_size = 100\nsell_lot_size = 1\n\
     trading_weekdays = [1, 2, 3, 4, 5, 6, 7]\nreplace_supported = false\n";

/// Whether the Shanghai wall clock (UTC+8) is within 30 minutes of its midnight.
fn near_shanghai_midnight() -> bool {
    use chrono::Timelike;
    let local = (chrono::Utc::now() + chrono::Duration::hours(8)).time();
    (local.hour() == 23 && local.minute() >= 30) || (local.hour() == 0 && local.minute() < 30)
}

/// The decimal string `name` of a JSON row as an amount; `None` when absent or null.
fn dec(row: &Value, name: &str) -> Option<Amount> {
    row[name].as_str().and_then(|s| s.parse().ok())
}

/// The drawdown window of a kunlun-position row; `None` while it has none.
fn window_of(row: &Value) -> Option<DrawdownWindow> {
    Some(DrawdownWindow {
        since_day: u32::try_from(row["dd_since_day"].as_u64()?).ok()?,
        base: dec(row, "dd_base")?,
        peak: dec(row, "dd_peak")?,
        mdd: dec(row, "mdd")?,
    })
}

/// The round that ended on the day of a kunlun-position symbol row.
fn ended_of(row: &Value) -> Option<DrawdownEnded> {
    Some(DrawdownEnded {
        mdd: dec(row, "ended_mdd")?,
        pnl: dec(row, "ended_round_pnl")?,
    })
}

/// The drawdown of a row: its window, the denominator, and the round that ended on its day.
type RowDrawdown = (Option<DrawdownWindow>, Option<Amount>, Option<DrawdownEnded>);

/// The drawdown of a kunlun-position row, or of a `position_pnl` row read with [`DRAWDOWN_SELECT`].
fn drawdown_of(row: &Value) -> RowDrawdown {
    (window_of(row), dec(row, "mdd_capital"), ended_of(row))
}

/// The drawdown columns of `position_pnl`, named as kunlun-position's rows name the fields.
const DRAWDOWN_SELECT: &str =
    "dd_since_day, CAST(dd_base AS CHAR) AS dd_base, CAST(dd_peak AS CHAR) AS dd_peak, CAST(mdd AS CHAR) AS mdd, \
     CAST(mdd_capital AS CHAR) AS mdd_capital, CAST(ended_mdd AS CHAR) AS ended_mdd, CAST(ended_round_pnl AS CHAR) AS ended_round_pnl";

/// Wait until kunlun-data's `position_pnl` row of [`ACCOUNT`]'s A-share node `node_key` on `day`
/// (the final one when `is_final`) carries the drawdown `want`.
async fn stored_drawdown(cluster: &Cluster, day: u32, node_key: &str, is_final: bool, want: RowDrawdown) -> Result<()> {
    let sql = format!(
        "SELECT {DRAWDOWN_SELECT} FROM position_pnl WHERE trading_day = {day} AND market = 2 AND ccy = 'CNY' AND node_key = '{node_key}' AND is_final = {}",
        u8::from(is_final)
    );
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster.data_rows(&sql).await;
        if rows
            .as_ref()
            .is_ok_and(|rows| rows.len() == 1 && drawdown_of(&rows[0]) == want)
        {
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "position_pnl {node_key} of {day} (final {is_final}) never carried {want:?}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The P&L to date of a kunlun-position row.
fn to_date(row: &Value) -> Result<Amount> {
    Ok(dec(row, "cum_realized").context("cum_realized")? + dec(row, "unrealized").context("unrealized")?)
}

/// The trading day of a row.
fn day_of(row: &Value) -> u32 {
    row["trading_day"]
        .as_u64()
        .and_then(|d| u32::try_from(d).ok())
        .unwrap_or(0)
}

/// Whether a row's mark is `px` in value.
fn marked(row: &Value, px: &str) -> bool {
    let want: Price = px.parse().expect("price");
    row["mark"]
        .as_str()
        .and_then(|s| s.parse::<Price>().ok())
        .is_some_and(|p| p.eq_value(&want))
}

/// kunlun-position's A-share row of `level` of [`ACCOUNT`] (in [`SYMBOL`] at the symbol level) once
/// `pred` holds for it.
async fn position_row(cluster: &Cluster, level: &str, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let query = if level == "symbol" {
        format!("account={ACCOUNT}&symbol={SYMBOL}&market=cna")
    } else {
        format!("account={ACCOUNT}&market=cna")
    };
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let rows = cluster.position_pnl(level, &query).await;
        if let Some(r) = rows.as_ref().ok().and_then(|rows| {
            rows.iter()
                .find(|r| r["trade_class"].as_u64().unwrap_or(0) == 0 && pred(r))
        }) {
            return Ok(r.clone());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "kunlun-position never showed {what}: {rows:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The client's answers through the gateway, once they have status 0: the position in [`SYMBOL`]
/// with its drawdown (query kind 5 argument 3, body kind 12) and the account's A-share CNY window
/// (kind 6 argument 1, body kind 13).
async fn client_drawdowns(sdk: &Client) -> Result<(PositionSnapshot, DrawdownTrack, Option<DrawdownWindow>)> {
    let deadline = tokio::time::Instant::now() + T;
    let ask = |kind| async move {
        loop {
            let r = sdk.query(kind).await?;
            if r.is_ok() {
                return Ok::<_, anyhow::Error>(r);
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "query {kind:?} answered status {}: {r:?}",
                r.status
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    };
    let r = ask(QueryKind::PositionsDrawdown).await?;
    ensure!(
        r.kind == QueryKind::PositionsDrawdown
            && r.drawdowns.len() == r.positions.len()
            && r.rounds.len() == r.positions.len(),
        "body kind 12 carries the drawdown of every position: {r:?}"
    );
    let i = r
        .positions
        .iter()
        .position(|p| p.symbol == SYMBOL)
        .with_context(|| format!("no {SYMBOL} position: {r:?}"))?;
    let p = ask(QueryKind::AccountPnlDrawdown).await?;
    ensure!(
        p.pnl_drawdowns.len() == p.pnl.len(),
        "body kind 13 carries the account's window of every row: {p:?}"
    );
    let j = p
        .pnl
        .iter()
        .position(|x| x.market == Market::CnA && x.ccy == Ccy::CNY)
        .with_context(|| format!("no A-share CNY row: {p:?}"))?;
    Ok((r.positions[i].clone(), r.drawdowns[i], p.pnl_drawdowns[j]))
}

/// The drawdowns of [`ACCOUNT`] agree everywhere: the client's state with the row's own point is
/// kunlun-position's symbol and account row, and the manager's `pnl.account_detail` rows are those
/// rows. Returns the client's state.
async fn drawdowns_agree(
    cluster: &Cluster,
    sdk: &Client,
    manager: &ManagerClient,
    what: &str,
) -> Result<(DrawdownTrack, Option<DrawdownWindow>)> {
    let (_, track, account) = client_drawdowns(sdk).await?;
    let s = position_row(cluster, "symbol", what, |_| true).await?;
    let a = position_row(cluster, "account", what, |_| true).await?;
    let (s_now, a_now) = (to_date(&s)?, to_date(&a)?);
    ensure!(
        track.window.map(|w| w.with_point(s_now)) == window_of(&s) && track.ended == ended_of(&s),
        "{what}: the client's {track:?} at {s_now} against {s}"
    );
    ensure!(
        account.map(|w| w.with_point(a_now)) == window_of(&a),
        "{what}: the client's {account:?} at {a_now} against {a}"
    );
    // A retriable answer (kunlun-system's link to kunlun-position still connecting: E6102) is
    // asked again within the deadline, like the client's queries above.
    let deadline = tokio::time::Instant::now() + T;
    let d = loop {
        match manager
            .pnl_account_detail(PnlAccountDetail {
                full_account: ACCOUNT.parse()?,
                filter: Default::default(),
            })
            .await
        {
            Ok(d) => break d,
            Err(e) if e.is_retriable() && tokio::time::Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
            Err(e) => return Err(e.into()),
        }
    };
    let k = d
        .symbols
        .iter()
        .find(|r| r.market == Market::CnA && r.extra.get("symbol").and_then(Value::as_str) == Some(SYMBOL))
        .with_context(|| format!("{what}: no {SYMBOL} row in pnl.account_detail: {d:?}"))?;
    ensure!(
        (k.drawdown_window(), k.mdd_capital, k.ended_mdd, k.ended_round_pnl)
            == (
                window_of(&s),
                dec(&s, "mdd_capital"),
                dec(&s, "ended_mdd"),
                dec(&s, "ended_round_pnl")
            ),
        "{what}: pnl.account_detail {k:?} against {s}"
    );
    let ka = d
        .account
        .iter()
        .find(|r| r.market == Market::CnA && r.ccy == Ccy::CNY)
        .with_context(|| format!("{what}: no account row: {d:?}"))?;
    ensure!(
        (ka.drawdown_window(), ka.mdd_capital) == (window_of(&a), dec(&a, "mdd_capital")),
        "{what}: pnl.account_detail {ka:?} against {a}"
    );
    Ok((track, account))
}

/// [`ACCOUNT`] trades [`SYMBOL`] (fee 0.1%, no tax), marked by quotes:
///
/// | Step | Day | Position | `S` | Round window (since, base, peak, mdd) as the client gets it | Account window |
/// |---|---|---|---|---|---|
/// | buy 200 @ 1700.00 (fee 340), mark 1750.00 | D | 200, cost 340,340 | 9,660 | (D, 0, 0, 0) | none |
/// | the first report dated D + 1 rolls the day at 1750.00; sell 100 @ 1750.00 (fee 175) | D + 1 | 100, 4,655 realized | 9,485 | (D, 0, 9,660, 0) | (D, 9,660, 9,660, 0) |
/// | the mark falls to 1650.00 | D + 1 | 100 | −515 | same; at the moment 10,175 below the high | same; 10,175 below |
/// | sell 100 @ 1650.00 (fee 165): flat | D + 1 | 0, −680 realized | −680 | none; the round ended at (10,340, −680) | same |
/// | buy 100 @ 1650.00 (fee 165) | D + 1 | 100 | −845 | (D + 1, −680, −680, 0) | same; 10,505 below |
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn drawdowns_cross_a_day_and_survive_a_restart() {
    if near_shanghai_midnight() {
        eprintln!("pnl_flows: the drawdown scenario is skipped within 30 minutes of the Shanghai midnight (the trading day would change)");
        return;
    }
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        position_quotes: true,
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let (admin, _events) = cluster.manager_client().await?;
        let mut trader = cluster.internet_client().await.context("SDK login")?;
        let sdk = trader.sdk().context("an SDK client")?.clone();
        let quote = |px: &str| format!("[[quote]]\nmarket = \"cna\"\nsymbol = \"{SYMBOL}\"\nlast = \"{px}\"\n");
        let w = |since: u32, base: &str, peak: &str, mdd: &str| Some(DrawdownWindow { since_day: since, base: a(base), peak: a(peak), mdd: a(mdd) });

        // Day D: a round from S = 0, at the mark of 1750.00 its high.
        cluster.write_position_quotes(&quote("1700.00"))?;
        filled(&mut trader, SYMBOL, Market::CnA, Side::Buy, 200, px(170_000, 2)).await?;
        cluster.write_position_quotes(&quote("1750.00"))?;
        let row = position_row(&cluster, "symbol", "the mark of 1750.00", |r| r["qty"] == 200 && r["mark_kind"] == "quote" && marked(r, "1750")).await?;
        let d = day_of(&row);
        ensure!(window_of(&row) == w(d, "0", "9660", "0") && ended_of(&row).is_none(), "{row}");
        let (track, account) = drawdowns_agree(&cluster, &sdk, &admin, "day D").await?;
        ensure!(track == DrawdownTrack { window: w(d, "0", "0", "0"), ended: None } && account.is_none(), "day D: {track:?} {account:?}");

        // Order's reports carry the next date from now on; the first of them rolls the A-share day
        // of kunlun-position at the mark of 1750.00. Selling half takes profit: no drawdown.
        cluster.set_order_engines(NEXT_DAY_ENGINES)?;
        cluster.restart(Svc::Order).await?;
        filled(&mut trader, SYMBOL, Market::CnA, Side::Sell, 100, px(175_000, 2)).await?;
        let row = position_row(&cluster, "symbol", "the next day", |r| r["qty"] == 100 && day_of(r) > d && marked(r, "1750")).await?;
        let d1 = day_of(&row);
        ensure!(window_of(&row) == w(d, "0", "9660", "175"), "the fee of the sale below the close: {row}");
        // The end of day D: the round's window and the account's first window at the close.
        let eod = cluster.position_get(&format!("/admin/eod?market=cna&day={d}")).await?;
        let line = |key: String| eod["rows"].as_array().and_then(|rows| rows.iter().find(|r| r["kind"] == "pnl" && r["node_key"] == key.as_str()).cloned()).unwrap_or(Value::Null);
        let (s_line, a_line) = (line(format!("S|{ACCOUNT}|{SYMBOL}|0")), line(format!("A|{ACCOUNT}")));
        ensure!(window_of(&s_line) == w(d, "0", "9660", "0") && window_of(&a_line) == w(d, "9660", "9660", "0"), "the end of day {d}: {s_line} {a_line}");
        // kunlun-data keeps them in the final rows of day D.
        stored_drawdown(&cluster, d, &format!("S|{ACCOUNT}|{SYMBOL}|0"), true, drawdown_of(&s_line)).await?;
        stored_drawdown(&cluster, d, &format!("A|{ACCOUNT}"), true, drawdown_of(&a_line)).await?;
        let (track, account) = drawdowns_agree(&cluster, &sdk, &admin, "after the close").await?;
        ensure!(track == DrawdownTrack { window: w(d, "0", "9660", "0"), ended: None } && account == w(d, "9660", "9660", "0"), "after the close: {track:?} {account:?}");

        // The price falls: the windows of the last close stay; read at the moment, 10,175 below
        // the high, the round's P&L −515.
        cluster.write_position_quotes(&quote("1650.00"))?;
        let row = position_row(&cluster, "symbol", "the mark of 1650.00", |r| r["mark_kind"] == "quote" && marked(r, "1650")).await?;
        ensure!(window_of(&row) == w(d, "0", "9660", "10175"), "{row}");
        let (track, account) = drawdowns_agree(&cluster, &sdk, &admin, "the price fell").await?;
        ensure!(track.window == w(d, "0", "9660", "0") && account == w(d, "9660", "9660", "0"), "the price fell: {track:?} {account:?}");
        let (p, t, _) = client_drawdowns(&sdk).await?;
        let now = t.at(p.figures.cum_realized + p.figures.unrealized).context("a running round")?;
        ensure!((now.mdd, now.pnl) == (a("10175"), a("-515")), "the client's read of the moment: {now:?}");

        // Flat: the round ends at S = −680 with the fall from 9,660.
        filled(&mut trader, SYMBOL, Market::CnA, Side::Sell, 100, px(165_000, 2)).await?;
        let row = position_row(&cluster, "symbol", "the position back at zero", |r| r["qty"] == 0).await?;
        let ended = Some(DrawdownEnded { mdd: a("10340"), pnl: a("-680") });
        ensure!(window_of(&row).is_none() && ended_of(&row) == ended, "{row}");
        let (track, _) = drawdowns_agree(&cluster, &sdk, &admin, "flat").await?;
        ensure!(track == DrawdownTrack { window: None, ended }, "flat: {track:?}");

        // Bought again on the same day: a new window from S = −680; the account goes on.
        filled(&mut trader, SYMBOL, Market::CnA, Side::Buy, 100, px(165_000, 2)).await?;
        let row = position_row(&cluster, "symbol", "the new round", |r| r["qty"] == 100 && r["dd_since_day"] == d1).await?;
        ensure!(window_of(&row) == w(d1, "-680", "-680", "165") && ended_of(&row) == ended, "{row}");
        let acct = position_row(&cluster, "account", "the account after the new round", |r| dec(r, "unrealized") == Some(a("-165"))).await?;
        ensure!(window_of(&acct) == w(d, "9660", "9660", "10505"), "{acct}");
        let before = drawdowns_agree(&cluster, &sdk, &admin, "the new round").await?;
        ensure!(before == (DrawdownTrack { window: w(d1, "-680", "-680", "0"), ended }, w(d, "9660", "9660", "0")), "the new round: {before:?}");
        // kunlun-data's live rows of the day follow: the new round with the one that ended, the
        // account's window; order rows carry no drawdown.
        stored_drawdown(&cluster, d1, &format!("S|{ACCOUNT}|{SYMBOL}|0"), false, drawdown_of(&row)).await?;
        stored_drawdown(&cluster, d1, &format!("A|{ACCOUNT}"), false, drawdown_of(&acct)).await?;
        let orders = cluster
            .data_rows(
                "SELECT COUNT(*) AS n FROM position_pnl WHERE level = 4 AND (dd_since_day IS NOT NULL OR dd_base IS NOT NULL OR dd_peak IS NOT NULL \
                 OR mdd IS NOT NULL OR mdd_capital IS NOT NULL OR ended_mdd IS NOT NULL OR ended_round_pnl IS NOT NULL)"
            ).await?;
        ensure!(orders.first().and_then(|r| r["n"].as_i64()) == Some(0), "{orders:?}");

        // kunlun-position restarted from its WAL and snapshot: the same answers and rows.
        cluster.kill(Svc::Position);
        cluster.start_svc(Svc::Position).await?;
        position_row(&cluster, "symbol", "the mark after the restart", |r| r["qty"] == 100 && marked(r, "1650")).await?;
        let after = drawdowns_agree(&cluster, &sdk, &admin, "after the restart").await?;
        ensure!(after == before, "after the restart {after:?}, before {before:?}");
        let metrics = kunlun_e2e::cluster::http_get(cluster.ports.position_admin, "/metrics").await?.1;
        ensure!(metrics.contains("kunlun_position_invariant_violations_total 0") && metrics.contains("kunlun_position_rollup_mismatch_total 0"), "{metrics}");
        drop(trader);
        admin.close().await;
        Ok(())
    }.await;
    finish(cluster, result);
}

/// A K27 channel to kunlun-position, opened as kunlun-system opens it (label `position_admin`).
async fn position_admin(cluster: &Cluster) -> Result<Arc<RedundantChannel<TcpTransport>>> {
    let cfg = RedundantConfig {
        channel_label: "position_admin".into(),
        slot_count: 1,
        ack_model: AckModel::Cumulative,
        client_role: "system  ".into(),
        shard_id: SHARD_ID_NONE,
        reconnect_backoff_initial_us: 20_000,
        reconnect_backoff_max_us: 200_000,
        ..RedundantConfig::default()
    };
    let transport = Arc::new(TcpTransport::new(format!(
        "127.0.0.1:{}",
        cluster.ports.position_intake
    )));
    let ch = RedundantChannel::new(ChannelId::new_v4(), transport, cfg, None, None);
    tokio::spawn(run_reconnect_loop(ch.clone(), 0));
    let deadline = tokio::time::Instant::now() + T;
    while !ch.any_slot_up().await {
        ensure!(
            tokio::time::Instant::now() < deadline,
            "no position_admin channel to kunlun-position"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(ch)
}

/// K27 `pnl` of `level` in fund `A001`'s A-shares, the active tracks only with `active_only`.
async fn k27_pnl(
    ch: &Arc<RedundantChannel<TcpTransport>>,
    level: PnlLevel,
    active_only: bool,
) -> Result<PositionAdminAnswer> {
    let filter = PositionFilter {
        market: Some(Market::CnA),
        active_only,
        ..PositionFilter::default()
    };
    let q = PositionAdminQuery::Pnl(PnlQuery {
        request_id: 1,
        level,
        funds: FundScope::Only(vec!["A001".into()]),
        filter,
    });
    let reply = ch
        .send_request(Bytes::from(q.encode()?), T)
        .await
        .map_err(|e| anyhow::anyhow!("K27 {e:?}"))?;
    let answer = PositionAdminAnswer::decode(&reply)?;
    ensure!(answer.result == AdminResult::Ok, "{answer:?}");
    Ok(answer)
}

/// The day summary of a row, named as kunlun-position names its fields: `market_value`, `cash`
/// (`transfers`, `flows`, `cash`), `intraday_sum` (`realized`, `unrealized`, `partial`), and
/// `session`; `None` where the row has none.
type DaySummary = (
    Option<Amount>,
    Option<[Amount; 3]>,
    Option<(Amount, Amount, bool)>,
    Option<bool>,
);

/// The day summary of a kunlun-position row (a line of `/admin/pnl` or of the end of day).
fn line_summary(r: &Value) -> Result<DaySummary> {
    let cash = match &r["cash"] {
        Value::Null => None,
        c => Some([
            dec(c, "transfers").context("transfers")?,
            dec(c, "flows").context("flows")?,
            dec(c, "cash").context("cash")?,
        ]),
    };
    let intraday = match &r["intraday_sum"] {
        Value::Null => None,
        i => Some((
            dec(i, "realized").context("realized")?,
            dec(i, "unrealized").context("unrealized")?,
            i["partial"].as_bool().context("partial")?,
        )),
    };
    Ok((dec(r, "market_value"), cash, intraday, r["session"].as_bool()))
}

/// The day summary columns of `position_pnl`, named as the store names them.
const DAY_SUMMARY_SELECT: &str =
    "CAST(market_value AS CHAR) AS market_value, CAST(cash_transfers AS CHAR) AS cash_transfers, CAST(cash_flows AS CHAR) AS cash_flows, \
     CAST(cash AS CHAR) AS cash, CAST(intraday_realized AS CHAR) AS intraday_realized, CAST(intraday_unrealized AS CHAR) AS intraday_unrealized, \
     intraday_partial, session_open";

/// The day summary of a `position_pnl` row read with [`DAY_SUMMARY_SELECT`].
fn stored_summary(r: &Value) -> Result<DaySummary> {
    let cash = match dec(r, "cash") {
        None => None,
        Some(cash) => Some([
            dec(r, "cash_transfers").context("cash_transfers")?,
            dec(r, "cash_flows").context("cash_flows")?,
            cash,
        ]),
    };
    let intraday = match dec(r, "intraday_realized") {
        None => None,
        Some(realized) => Some((
            realized,
            dec(r, "intraday_unrealized").context("intraday_unrealized")?,
            r["intraday_partial"].as_i64().context("intraday_partial")? != 0,
        )),
    };
    Ok((
        dec(r, "market_value"),
        cash,
        intraday,
        r["session_open"].as_i64().map(|s| s != 0),
    ))
}

/// Whether `day` (`YYYYMMDD`) is a Monday to Friday, the A-share trading weekdays of the cluster's
/// kunlun-position (no holiday file).
fn weekday(day: u32) -> bool {
    use chrono::Datelike;
    chrono::NaiveDate::from_ymd_opt((day / 10_000) as i32, (day / 100) % 100, day % 100)
        .is_some_and(|d| d.weekday().number_from_monday() <= 5)
}

/// `/admin/funding` of kunlun-position added up for the accounts of `fund` in `ccy`: the
/// accounts, their `transfers`, `flows`, and `cash`.
async fn funding_sum(cluster: &Cluster, fund: &str, ccy: &str) -> Result<(u64, Amount, Amount, Amount)> {
    let funding = cluster.position_get("/admin/funding").await?;
    let rows: Vec<&Value> = funding["cash"]
        .as_array()
        .context("funding rows")?
        .iter()
        .filter(|r| r["ccy"] == ccy && r["full_account"].as_str().is_some_and(|a| a.starts_with(fund)))
        .collect();
    let sum = |k: &str| rows.iter().filter_map(|r| dec(r, k)).sum::<Amount>();
    Ok((rows.len() as u64, sum("transfers"), sum("flows"), sum("cash")))
}

/// [`ACCOUNT`] (fund `A001`, no transfer; fee 0.1%, no tax) on day D: 100 of 600519 bought at
/// 1700.00 and sold at 1710.00 (flat, a round trip of 1,000.00), 100 of 000001 bought at 12.34
/// and 100 at 12.50 (the mark: 200 left at 2,484.00, 16.00 above it). Order's next report, 100
/// more of 000001 at 12.50, carries D + 1 and rolls kunlun-position's A-share day.
///
/// The end-of-day lines of D of the account, the fund, and the total carry the day's summary:
/// the account's cash (no transfer; the flows of its fills as kunlun-data stored them), the
/// matched fills (1,000.00 realized, 16.00 left), `session` true exactly on a weekday; kunlun-data's
/// final rows of D hold the same. On D + 1 the flat track of 600519 traded nothing: K27 with
/// `active_only` answers 000001 alone, without it both tracks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn day_summaries_reach_the_final_rows_and_active_only_leaves_out_a_flat_track() {
    if near_shanghai_midnight() {
        eprintln!("pnl_flows: the day summary scenario is skipped within 30 minutes of the Shanghai midnight (the trading day would change)");
        return;
    }
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions::default()).await.expect("start cluster");
    let result = async {
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        filled(&mut dma, SYMBOL, Market::CnA, Side::Buy, 100, px(170_000, 2)).await?;
        filled(&mut dma, SYMBOL, Market::CnA, Side::Sell, 100, px(171_000, 2)).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_234, 2)).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_250, 2)).await?;
        let account = position_row(&cluster, "account", "the day's four fills", |r| r["intraday_sum"]["unrealized"] == "16").await?;
        let d = day_of(&account);
        let k27 = position_admin(&cluster).await?;
        let both = k27_pnl(&k27, PnlLevel::Symbol, false).await?;
        ensure!(both.rows.len() == 2 && k27_pnl(&k27, PnlLevel::Symbol, true).await?.rows == both.rows, "every track traded on D: {both:?}");
        let fund = k27_pnl(&k27, PnlLevel::Fund, false).await?;
        let f = fund.rows.first().context("the fund row")?;
        ensure!(f.session == Some(weekday(d)) && f.intraday_sum.is_some_and(|i| i.realized == a("1000") && i.unrealized == a("16") && !i.partial), "{f:?}");

        // Order's reports carry D + 1 from now on; the next fill rolls kunlun-position.
        cluster.set_order_engines(NEXT_DAY_ENGINES)?;
        cluster.restart(Svc::Order).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_250, 2)).await?;
        let row = position_row(&cluster, "account", "the next day", |r| day_of(r) > d).await?;
        let d1 = day_of(&row);

        // The end of day D: the summary of the account, the fund, and the total.
        let eod = cluster.position_get(&format!("/admin/eod?market=cna&day={d}")).await?;
        ensure!(eod["summary"]["session"].as_bool() == Some(weekday(d)), "{}", eod["summary"]);
        let fills = cluster.data_rows(&format!("SELECT side, CAST(amount AS CHAR) AS amount, CAST(fee AS CHAR) AS fee, CAST(tax AS CHAR) AS tax FROM position_fill WHERE trading_day = {d}")).await?;
        ensure!(fills.len() == 4, "{fills:?}");
        let flows = fills.iter().try_fold(Amount::ZERO, |s, f| -> Result<Amount> {
            let gross = dec(f, "amount").context("amount")?;
            let signed = if f["side"] == 2 { gross } else { -gross };
            Ok(s + signed - dec(f, "fee").context("fee")? - dec(f, "tax").context("tax")?)
        })?;
        for key in [format!("A|{ACCOUNT}"), "F|A001".to_string(), "T".to_string()] {
            let line = eod["rows"].as_array().and_then(|rows| rows.iter().find(|r| r["kind"] == "pnl" && r["node_key"] == key.as_str()).cloned()).with_context(|| format!("no line {key}"))?;
            let summary = line_summary(&line)?;
            let want_cash = [Amount::ZERO, flows, flows];
            ensure!(summary.1 == Some(want_cash) && summary.2 == Some((a("1000"), a("16"), false)) && summary.3 == Some(weekday(d)), "{key} of {d}: {summary:?} {line}");
            ensure!(summary.0 == Some(a("2500")), "the market value at the closes: {line}");
            // kunlun-data's final row of D holds the same.
            let sql = format!(
                "SELECT {DAY_SUMMARY_SELECT} FROM position_pnl WHERE trading_day = {d} AND market = 2 AND ccy = 'CNY' AND node_key = '{key}' AND is_final = 1"
            );
            let deadline = tokio::time::Instant::now() + T;
            loop {
                let rows = cluster.data_rows(&sql).await;
                if let Ok(rows) = &rows {
                    if rows.len() == 1 && stored_summary(&rows[0])? == summary {
                        break;
                    }
                }
                ensure!(tokio::time::Instant::now() < deadline, "position_pnl {key} of {d} never held {summary:?}: {rows:?}");
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        }

        // D + 1: 600519 is flat and traded nothing; the fund row still has every track.
        let all = k27_pnl(&k27, PnlLevel::Symbol, false).await?;
        let active = k27_pnl(&k27, PnlLevel::Symbol, true).await?;
        let keys = |a: &PositionAdminAnswer| a.rows.iter().map(|r| r.node_key.clone()).collect::<Vec<_>>();
        ensure!(keys(&all).len() == 2 && keys(&active) == [format!("S|{ACCOUNT}|000001|0")], "{:?} {:?}", keys(&all), keys(&active));
        let fund = k27_pnl(&k27, PnlLevel::Fund, true).await?;
        let f = fund.rows.first().context("the fund row of D + 1")?;
        ensure!(f.trading_day == Some(d1) && f.session == Some(weekday(d1)) && f.cash.is_some_and(|c| c.flows < flows), "{f:?}");
        drop(dma);
        Ok(())
    }.await;
    finish(cluster, result);
}

/// The last Saturday before `day` (`YYYYMMDD`).
fn saturday_before(day: u32) -> u32 {
    use chrono::Datelike;
    let d = chrono::NaiveDate::from_ymd_opt((day / 10_000) as i32, (day / 100) % 100, day % 100).expect("a date");
    let back = d - chrono::Duration::days(i64::from(d.weekday().num_days_from_monday()) + 2);
    u32::try_from(back.year()).unwrap_or(0) * 10_000 + back.month() * 100 + back.day()
}

/// The additive parts of a day of `pnl.fund_days` or `pnl.account_days`: the twelve PnL figures,
/// the cash (`transfers`, `flows`, `cash`) and the matched fills' sums (`realized`, `unrealized`);
/// `None` where the day does not know a part.
fn additive(d: &FundDayView) -> Vec<Option<Amount>> {
    let f = &d.figures;
    let mut parts: Vec<Option<Amount>> = [
        f.carry,
        f.trading,
        f.day_pnl,
        f.fee,
        f.tax,
        f.day_net,
        f.realized,
        f.unrealized,
        f.market_value,
        f.cum_realized,
        f.cum_fee,
        f.cum_tax,
    ]
    .map(Some)
    .to_vec();
    parts.extend([
        d.cash.and_then(|c| c.transfers),
        d.cash.and_then(|c| c.flows),
        d.cash.and_then(|c| c.cash),
        d.intraday.map(|i| i.realized),
        d.intraday.map(|i| i.unrealized),
    ]);
    parts
}

/// `sum` with `parts` added part by part (a part none of them knows stays `None`).
fn add_parts(sum: &mut Vec<Option<Amount>>, parts: &[Option<Amount>]) {
    sum.resize(parts.len(), None);
    for (s, p) in sum.iter_mut().zip(parts) {
        *s = match (*s, *p) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(Amount::ZERO) + b.unwrap_or(Amount::ZERO)),
        };
    }
}

/// [`ACCOUNT`] trades as in the day summary scenario (600519 bought and sold on D, 000001 bought
/// twice), with kunlun-system's manager listener behind the gateway; order's next report rolls the
/// day. Then:
///
/// - `pnl.fund_board` of `A001` on D + 1: the flat 600519 track did nothing, so only 000001 is
///   listed (with its matched fills: 100 bought, unmatched); with `all_symbols` both; the fund row
///   is kunlun-position's, the cash the accounts' cash added up, the session the fund row's;
/// - `pnl.fund_days` of `A001`: day D as the end-of-day fund line, its `session` from the position
///   service; a Saturday before D written into kunlun-data's database without a day summary (a
///   fund row, the account's row and one symbol row of 300 at 1,700.00, the day summary columns
///   NULL): `session` false by the weekday rule, the market value worked out (510,000.00), no fill
///   up to it (flows 0) and no transfer, which match kunlun-position's cash of today;
/// - `pnl.account_days` of every account of `A001` with rows: day D of [`ACCOUNT`] as its
///   end-of-day account line, its Saturday worked out from its own rows and checked against its own
///   cash, no bank transfer PnL; the accounts' additive parts of each day add up to the fund's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_fund_board_and_its_days_across_a_day() {
    if near_shanghai_midnight() {
        eprintln!("pnl_flows: the fund board scenario is skipped within 30 minutes of the Shanghai midnight (the trading day would change)");
        return;
    }
    let _serial = serial().await;
    let mut cluster = Cluster::start(ClusterOptions {
        gateway: true,
        manager: true,
        ..ClusterOptions::default()
    })
    .await
    .expect("start cluster");
    let result = async {
        let (admin, _events) = cluster.manager_client().await?;
        let mut dma = cluster.dma_client().await.context("DMA login")?;
        filled(&mut dma, SYMBOL, Market::CnA, Side::Buy, 100, px(170_000, 2)).await?;
        filled(&mut dma, SYMBOL, Market::CnA, Side::Sell, 100, px(171_000, 2)).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_234, 2)).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_250, 2)).await?;
        let account = position_row(&cluster, "account", "the day's four fills", |r| r["intraday_sum"]["unrealized"] == "16").await?;
        let d = day_of(&account);
        let board_of = |all_symbols| PnlFundBoard { fund: "A001".into(), market: Market::CnA, ccy: Some(Ccy::CNY), all_symbols };
        let on_d = admin.pnl_fund_board(board_of(false)).await?;
        ensure!(on_d.symbols.len() == 2 && on_d.session.get("cna") == Some(&weekday(d)), "both tracks traded on D: {on_d:?}");

        // Order's reports carry D + 1 from now on; the next fill rolls kunlun-position.
        cluster.set_order_engines(NEXT_DAY_ENGINES)?;
        cluster.restart(Svc::Order).await?;
        filled(&mut dma, "000001", Market::CnA, Side::Buy, 100, px(1_250, 2)).await?;
        let row = position_row(&cluster, "account", "the next day", |r| day_of(r) > d).await?;
        let d1 = day_of(&row);

        // The board of D + 1: the active track only, every track with `all_symbols`.
        let board = admin.pnl_fund_board(board_of(false)).await?;
        let keys = |rows: &[kunlun_common::position::admin::PnlRow]| rows.iter().map(|r| r.node_key.clone()).collect::<Vec<_>>();
        ensure!(keys(&board.symbols) == [format!("S|{ACCOUNT}|000001|0")], "{:?}", keys(&board.symbols));
        let intraday = board.symbols[0].extra.get("intraday").cloned().unwrap_or(Value::Null);
        ensure!(intraday["open_qty"] == 100 && intraday["round_qty"] == 0, "the day's fill of 000001, unmatched: {intraday}");
        ensure!(keys(&admin.pnl_fund_board(board_of(true)).await?.symbols).len() == 2, "every track with all_symbols");
        let own = cluster.position_pnl("fund", "fund=A001&market=cna").await?;
        let f = board.fund.first().context("the fund row")?;
        ensure!(own.len() == 1 && dec(&own[0], "day_net") == Some(f.figures.day_net) && dec(&own[0], "market_value") == Some(f.figures.market_value), "{own:?} {f:?}");
        ensure!(f.trading_day == Some(d1) && board.session.get("cna") == Some(&weekday(d1)) && board.trading_days.get("cna") == Some(&Some(d1)), "{board:?}");
        let funding = funding_sum(&cluster, "A001", "CNY").await?;
        let cny = board.cash.first().context("the CNY cash")?;
        ensure!(board.cash.len() == 1 && (cny.accounts, cny.transfers, cny.flows, cny.cash) == funding, "{:?} against {funding:?}", board.cash);
        ensure!(f.cash.map(|c| (c.transfers, c.flows, c.cash)) == Some((cny.transfers, cny.flows, cny.cash)), "the fund row's cash is the cash rows' sum: {f:?}");

        // A Saturday before D stored without a day summary: a fund row and a symbol row.
        let sat = saturday_before(d);
        let figures = "mark_kind, carry, trading, day_pnl, fee, tax, day_net, realized, unrealized, cum_realized, cum_fee, cum_tax, version, is_final, revision, fifo_rev, updated_us";
        let zeros = "0, '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', '0', 1, 1, 0, 0, 1";
        cluster.data_rows(&format!("INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, fund, accounts, {figures}) VALUES ({sat}, 2, 1, 'F|A001', 'CNY', 'A001', 1, {zeros})")).await?;
        cluster
            .data_rows(
                &format!("INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, fund, full_account, {figures}) VALUES ({sat}, 2, 2, 'A|{ACCOUNT}', 'CNY', 'A001', '{ACCOUNT}', {zeros})")
            ).await?;
        cluster
            .data_rows(
                &format!(
                    "INSERT INTO position_pnl (trading_day, market, level, node_key, ccy, fund, full_account, symbol, trade_class, q_open, qty, mark, {figures}) \
                     VALUES ({sat}, 2, 3, 'S|{ACCOUNT}|600519|0', 'CNY', 'A001', '{ACCOUNT}', '600519', 0, 300, 300, '1700', {zeros})"
                )
            ).await?;

        // The days once kunlun-data holds D's final row and every fill.
        let deadline = tokio::time::Instant::now() + T;
        let from = saturday_before(sat);
        let days = loop {
            let fills = cluster.data_count("position_fill").await?;
            let days = admin.pnl_fund_days(PnlFundDays { fund: "A001".into(), market: Market::CnA, ccy: None, from_day: Some(from), to_day: Some(d1) }).await?;
            if fills == 5 && days.days.iter().any(|x| x.trading_day == d) {
                break days;
            }
            ensure!(tokio::time::Instant::now() < deadline, "pnl.fund_days never held day {d} ({fills} fills stored): {days:?}");
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        ensure!((days.fund.as_str(), days.ccy, days.from_day, days.to_day) == ("A001", Ccy::CNY, from, d1), "{days:?}");
        ensure!(days.days.iter().all(|x| x.trading_day != d1), "today is not an ended day: {days:?}");
        let ended = days.days.iter().find(|x| x.trading_day == d).context("day D")?;
        let eod = cluster.position_get(&format!("/admin/eod?market=cna&day={d}")).await?;
        let line = eod["rows"].as_array().and_then(|rows| rows.iter().find(|r| r["kind"] == "pnl" && r["node_key"] == "F|A001").cloned()).context("the fund line")?;
        let fig = &ended.figures;
        let got = [fig.carry, fig.trading, fig.day_pnl, fig.fee, fig.tax, fig.day_net, fig.realized, fig.unrealized, fig.market_value, fig.cum_realized, fig.cum_fee, fig.cum_tax];
        let want: Vec<Option<Amount>> = ["carry", "trading", "day_pnl", "fee", "tax", "day_net", "realized", "unrealized", "market_value", "cum_realized", "cum_fee", "cum_tax"].iter().map(|k| dec(&line, k)).collect();
        ensure!(got.iter().map(|x| Some(*x)).collect::<Vec<_>>() == want, "day {d}: {got:?} against {line}");
        let (_, cash, sums, session) = line_summary(&line)?;
        ensure!(ended.cash.map(|c| [c.transfers, c.flows, c.cash]) == cash.map(|c| c.map(Some)), "day {d}: {:?} against {line}", ended.cash);
        ensure!(ended.intraday.map(|i| (i.realized, i.unrealized, i.partial)) == sums && session == Some(ended.session), "day {d}: {ended:?} against {line}");
        ensure!(ended.session_source == SessionSource::Position && ended.derived.is_empty() && ended.revision == 0, "{ended:?}");
        let window = ended.drawdown.map(|w| (w.since_day, w.base, w.peak, w.mdd, w.capital)).unwrap_or_default();
        ensure!(window == (line["dd_since_day"].as_u64().map(|v| v as u32), dec(&line, "dd_base"), dec(&line, "dd_peak"), dec(&line, "mdd"), dec(&line, "mdd_capital")), "day {d}: {window:?} against {line}");
        ensure!(ended.transfer_pnl == Some(TransferPnl::default()), "{ended:?}");

        // The Saturday: derived, with session false by the weekday rule.
        let saturday = days.days.iter().find(|x| x.trading_day == sat).context("the Saturday")?;
        ensure!(!saturday.session && saturday.session_source == SessionSource::Weekday && saturday.figures.market_value == a("510000") && saturday.intraday.is_none(), "{saturday:?}");
        let zero = Some(Amount::ZERO);
        ensure!(saturday.cash.map(|c| (c.transfers, c.flows, c.cash)) == Some((zero, zero, zero)), "no fill and no transfer up to it: {saturday:?}");
        ensure!(saturday.derived == [Derived::MarketValue, Derived::Flows, Derived::Transfers], "{saturday:?}");
        let check = days.check.as_ref().context("the check of the derived cash")?;
        ensure!(check.flows_match == Some(true) && check.transfers_match && check.accounts.iter().any(|x| x.full_account.to_string() == ACCOUNT), "{check:?}");

        // The days of every account of A001 with rows: day D of ACCOUNT is its end-of-day account
        // line, its Saturday is worked out from its own rows, and the accounts add up to the fund.
        let listed = cluster.data_rows("SELECT DISTINCT full_account FROM position_pnl WHERE level = 2 AND fund = 'A001' AND market = 2 AND ccy = 'CNY' AND is_final = 1").await?;
        let accounts: Vec<String> = listed.iter().filter_map(|r| r["full_account"].as_str().map(str::to_string)).collect();
        ensure!(accounts.iter().any(|x| x == ACCOUNT), "the account rows of A001: {listed:?}");
        let mut sums: std::collections::BTreeMap<u32, Vec<Option<Amount>>> = std::collections::BTreeMap::new();
        for account in &accounts {
            let full_account = account.parse::<kunlun_common::account_id::FullAccount>().context("an account number")?;
            let own = admin.pnl_account_days(PnlAccountDays { full_account, market: Market::CnA, ccy: None, from_day: Some(from), to_day: Some(d1) }).await?;
            ensure!((own.fund.as_str(), own.full_account, own.ccy, own.from_day, own.to_day) == ("A001", Some(full_account), Ccy::CNY, from, d1), "{own:?}");
            ensure!(own.days.iter().all(|x| x.transfer_pnl.is_none() && x.accounts.is_none() && x.trading_day != d1), "no bank transfer PnL, no account count, no today: {own:?}");
            for x in &own.days {
                add_parts(sums.entry(x.trading_day).or_default(), &additive(x));
            }
            if account != ACCOUNT {
                continue;
            }
            let ended = own.days.iter().find(|x| x.trading_day == d).context("day D of the account")?;
            let line = eod["rows"].as_array().and_then(|rows| rows.iter().find(|r| r["kind"] == "pnl" && r["node_key"] == format!("A|{ACCOUNT}").as_str()).cloned()).context("the account line")?;
            let fig = &ended.figures;
            let got = [fig.carry, fig.trading, fig.day_pnl, fig.fee, fig.tax, fig.day_net, fig.realized, fig.unrealized, fig.market_value, fig.cum_realized, fig.cum_fee, fig.cum_tax];
            let want: Vec<Option<Amount>> = ["carry", "trading", "day_pnl", "fee", "tax", "day_net", "realized", "unrealized", "market_value", "cum_realized", "cum_fee", "cum_tax"].iter().map(|k| dec(&line, k)).collect();
            ensure!(got.iter().map(|x| Some(*x)).collect::<Vec<_>>() == want, "account day {d}: {got:?} against {line}");
            let (_, cash, sums_of_line, session) = line_summary(&line)?;
            ensure!(ended.cash.map(|c| [c.transfers, c.flows, c.cash]) == cash.map(|c| c.map(Some)), "account day {d}: {:?} against {line}", ended.cash);
            ensure!(ended.intraday.map(|i| (i.realized, i.unrealized, i.partial)) == sums_of_line && session == Some(ended.session), "account day {d}: {ended:?} against {line}");
            ensure!(ended.session_source == SessionSource::Position && ended.derived.is_empty() && ended.revision == 0, "{ended:?}");
            let window = ended.drawdown.map(|w| (w.since_day, w.base, w.peak, w.mdd, w.capital)).unwrap_or_default();
            ensure!(window == (line["dd_since_day"].as_u64().map(|v| v as u32), dec(&line, "dd_base"), dec(&line, "dd_peak"), dec(&line, "mdd"), dec(&line, "mdd_capital")), "account day {d}: {window:?} against {line}");
            let saturday = own.days.iter().find(|x| x.trading_day == sat).context("the account's Saturday")?;
            ensure!(!saturday.session && saturday.session_source == SessionSource::Weekday && saturday.figures.market_value == a("510000") && saturday.intraday.is_none(), "{saturday:?}");
            ensure!(saturday.cash.map(|c| (c.transfers, c.flows, c.cash)) == Some((zero, zero, zero)) && saturday.derived == [Derived::MarketValue, Derived::Flows, Derived::Transfers], "{saturday:?}");
            let check = own.check.as_ref().context("the check of the account's derived cash")?;
            ensure!(check.flows_match == Some(true) && check.transfers_match && check.accounts.iter().map(|x| x.full_account.to_string()).collect::<Vec<_>>() == [ACCOUNT], "{check:?}");
        }
        for x in &days.days {
            let sum = sums.get(&x.trading_day).with_context(|| format!("no account has day {}", x.trading_day))?;
            ensure!(*sum == additive(x), "the accounts of day {} add up to {sum:?}, the fund to {:?}", x.trading_day, additive(x));
        }
        drop(dma);
        admin.close().await;
        Ok(())
    }.await;
    finish(cluster, result);
}
