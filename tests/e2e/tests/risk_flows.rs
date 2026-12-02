//! End-to-end scenarios of the account risk engine: kunlun-system takes the baseline of the risk
//! day from kunlun-position and stores it, an admin sets limits and inventory levels through the
//! gateway (`risk.*`), the settings reach account with `risk` publications of the `trading` view,
//! and account checks every new order against them, answers query kind 10 with the account's plan
//! and tells the account's sessions about every change with notification kind 6.
//!
//! An account's baseline is what kunlun-position books for it when the day's baseline is taken:
//! its cash per currency and its positions (for A-shares the opening position `q_open`). The
//! cluster has no earlier trading day, so a test funds the account (cash, and shares from the
//! fund's bank, which open the day's position; kunlun-system publishes share transfers at any
//! time of day here) while account runs without a risk engine, then
//! starts account with one ([`Cluster::set_risk`]): right after its start account makes the
//! date of the last publication its risk day and asks kunlun-system for the baseline at once.
//!
//! Tests run one at a time; on failure the temporary directory is kept and its path is printed.

use std::collections::BTreeMap;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use kunlun_client::{risk_changed, NewOrderRequest, RiskRefusal, RISK_CHANGED_KIND};
use kunlun_common::directory::{AckStatus, DirectoryView, PublishReason};
use kunlun_common::engine::{ExecType, OrdStatus, Side};
use kunlun_common::error::RejectCode;
use kunlun_common::manager::model::{
    risk_baseline_key, risk_level_key, risk_limit_key, Asset, CostLot, DirectoryStatus, Secret,
};
use kunlun_common::manager::ops::{
    AccountCreate, AccountKey, DirectoryPublish, FirstManager, FundCreate, FundItem, RiskSetLevels, RiskSetLimit,
    TransferAllocate,
};
use kunlun_common::market::{Market, Price};
use kunlun_common::position::{ccy_minor_dp, Amount, Ccy};
use kunlun_common::risk::{
    BaselineCash, BaselinePosition, LevelBound, LevelRow, LimitInput, QtyUnit, RiskChanged, RiskDay, RiskMode,
    RiskPlan, RiskPlanMarket, SettingSource,
};
use kunlun_common::wire::client::{Downstream, OrderStatus};
use kunlun_e2e::{serial, Cluster, ClusterOptions, ExecView, QueueOptions, RiskOptions, Svc, TestClient};
use kunlun_manager_client::ManagerClient;
use serde_json::Value;

const T: Duration = Duration::from_secs(30);

/// The fund the tests create.
const FUND: &str = "B001";
/// Its account, trading FX and A-shares.
const CLIENT: &str = "B0010000001";
const CLIENT_PASSWORD: &str = "e2e-client-password-1";

/// Queue clock at the start: a Thursday morning in Shanghai, inside the A-share direct interval.
const THURSDAY_MORNING: &str = "2026-11-05T10:00:00+08:00";
/// The same Thursday evening: A-share orders wait for Friday's release.
const THURSDAY_EVENING: &str = "2026-11-05T20:00:00+08:00";
/// Friday's release (09:30 open, 60 s lead).
const FRIDAY_RELEASE: &str = "2026-11-06T09:29:00+08:00";
/// `text` of an order queued for Friday's release.
const QUEUED_FOR_FRIDAY: &str = "queued release_at=2026-11-06T09:29:00+08:00 day=20261106";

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

/// `minor` units of `ccy`.
fn minor(ccy: Ccy, minor: i64) -> Amount {
    Amount::unit(ccy_minor_dp(ccy)).saturating_mul_qty(minor)
}

fn is_exec(e: &ExecView, cl: &str, et: ExecType) -> bool {
    e.exec()
        .is_some_and(|er| er.exec_type == et && er.client_order_id == cl)
}

fn code_of<T: std::fmt::Debug>(r: &Result<T, kunlun_manager_client::Error>) -> Option<u32> {
    r.as_ref().err().and_then(|e| e.manager_error()).map(|m| m.code)
}

/// Today's risk day: the date in Shanghai (UTC+8 all year).
fn today() -> RiskDay {
    let shanghai = chrono::FixedOffset::east_opt(8 * 3600).expect("UTC+8");
    RiskDay::from_date(chrono::Utc::now().with_timezone(&shanghai).date_naive()).expect("a risk day")
}

/// A day limit order.
#[derive(Debug, Clone, Copy)]
struct Limit {
    symbol: &'static str,
    market: Market,
    side: Side,
    qty: u64,
    price: Price,
}

fn buy(symbol: &'static str, market: Market, qty: u64, price: Price) -> Limit {
    Limit {
        symbol,
        market,
        side: Side::Buy,
        qty,
        price,
    }
}

fn sell(symbol: &'static str, market: Market, qty: u64, price: Price) -> Limit {
    Limit {
        symbol,
        market,
        side: Side::Sell,
        qty,
        price,
    }
}

/// The first answer to the new order `client_ref`: `New` once account forwarded it, `Rejected`
/// when it refused it, `PendingNew` when the off-hours queue took it.
async fn first_status(c: &TestClient, client_ref: u32) -> Result<OrderStatus> {
    c.wait_status(client_ref, T, |s| {
        matches!(
            s.ord_status,
            OrdStatus::New | OrdStatus::Rejected | OrdStatus::PendingNew
        )
    })
    .await
}

async fn send(c: &mut TestClient, o: &Limit) -> Result<OrderStatus> {
    let client_ref = c.new_limit(o.symbol, Some(o.market), o.side, o.qty, o.price);
    first_status(c, client_ref).await
}

/// `s` is a risk refusal with `code` and exactly `text`, which the SDK reads as one (`released`
/// for a refusal at the release of the off-hours queue).
fn check_refusal(s: &OrderStatus, code: RejectCode, text: &str, released: bool) -> Result<()> {
    ensure!(
        s.ord_status == OrdStatus::Rejected && s.reject_code == code.as_u16() && s.text == text,
        "expected {} \"{text}\", got {s:?}",
        code.as_u16()
    );
    let parsed = RiskRefusal::parse(s.reject_code, &s.text).context("the SDK reads the refusal")?;
    ensure!(
        parsed.kind.reject_code() == code && parsed.released == released,
        "{parsed:?}"
    );
    Ok(())
}

/// Account refuses `o` with `code` and exactly `text`.
async fn refused(c: &mut TestClient, o: &Limit, code: RejectCode, text: &str) -> Result<()> {
    let s = send(c, o).await?;
    check_refusal(&s, code, text, false).with_context(|| format!("{o:?}"))
}

/// Account forwards `o`, and order fills it; returns its order_id.
async fn filled(c: &mut TestClient, o: &Limit) -> Result<u64> {
    let s = send(c, o).await?;
    ensure!(s.ord_status == OrdStatus::New, "{o:?} was not forwarded: {s:?}");
    let cl = s.client_order_id.clone();
    c.wait_exec(&format!("{cl} 150=F 39=2"), T, |e| {
        is_exec(e, &cl, ExecType::Trade) && e.exec().is_some_and(|er| er.ord_status == OrdStatus::Filled)
    })
    .await?;
    Ok(s.order_id)
}

/// The first answer to a market order.
async fn market_order(c: &TestClient, symbol: &str, market: Market, side: Side, qty: u64) -> Result<OrderStatus> {
    let sdk = c.sdk().context("an SDK client")?;
    let client_ref = sdk
        .new_order(NewOrderRequest::market_order(Some(market), symbol, side, qty))
        .map_err(|e| anyhow!("market order not sent: {e}"))?;
    first_status(c, client_ref).await
}

/// An OrderStatus of `order_id` with `status`, whichever request it answers.
async fn order_status(c: &TestClient, order_id: u64, status: OrdStatus) -> Result<OrderStatus> {
    c.wait_for(&format!("OrderStatus {status:?} of order {order_id}"), T, |c| {
        c.messages().into_iter().find_map(|m| match m {
            Downstream::OrderStatus(s) if s.order_id == order_id && s.ord_status == status => Some(s),
            _ => None,
        })
    })
    .await
}

/// Query kind 10 once.
async fn plan_once(c: &TestClient) -> Result<RiskPlan> {
    let r = c.sdk().context("an SDK client")?.risk_plan().await?;
    ensure!(r.status == 0, "query kind 10 answered status {}", r.status);
    r.risk_plan.context("an answer without a plan")
}

/// Query kind 10 until the plan satisfies `pred`.
async fn plan_when(c: &TestClient, what: &str, pred: impl Fn(&RiskPlan) -> bool) -> Result<RiskPlan> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let p = plan_once(c).await;
        if let Ok(plan) = &p {
            if pred(plan) {
                return Ok(plan.clone());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!("query kind 10 never showed {what}: {p:?}");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Notification kind 6 of the settings `version`.
async fn risk_note(c: &TestClient, version: u64) -> Result<RiskChanged> {
    c.wait_for(&format!("notification 6 of version {version}"), T, |c| {
        c.messages().into_iter().find_map(|m| match m {
            Downstream::Notification(n) if n.kind == RISK_CHANGED_KIND => {
                risk_changed(&n).filter(|x| x.version == version)
            }
            _ => None,
        })
    })
    .await
}

/// `risk.set_limit` of `ccy` at `bp` basis points of the baseline cash, based on `version`;
/// returns the new version.
async fn set_limit_pct(admin: &ManagerClient, version: u64, ccy: Ccy, bp: u32) -> Result<u64> {
    let v = admin
        .risk_set_limit(RiskSetLimit {
            full_account: CLIENT.parse()?,
            version,
            ccy,
            input: LimitInput::Pct { bp },
            reason: "e2e".into(),
        })
        .await?;
    ensure!(v.version == version + 1, "{v:?}");
    Ok(v.version)
}

/// `risk.set_levels` of `rows` of `market`, based on `version`; returns the new version.
async fn set_levels(admin: &ManagerClient, version: u64, market: Market, rows: Vec<LevelRow>) -> Result<u64> {
    let v = admin
        .risk_set_levels(RiskSetLevels {
            full_account: CLIENT.parse()?,
            version,
            market,
            rows,
            reason: "e2e".into(),
        })
        .await?;
    ensure!(v.version == version + 1, "{v:?}");
    Ok(v.version)
}

fn qty(q: i64) -> Option<LevelBound> {
    Some(LevelBound::Qty { qty: q })
}

/// The directory status once `done` holds for it.
async fn status_when(
    client: &ManagerClient,
    what: &str,
    done: impl Fn(&DirectoryStatus) -> bool,
) -> Result<DirectoryStatus> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let st = client.directory_status().await?;
        if done(&st) {
            return Ok(st);
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}: {st:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The generation the consumer of `view` acknowledged as applied.
fn acked(st: &DirectoryStatus, view: DirectoryView) -> Option<u64> {
    st.consumers
        .iter()
        .find(|c| c.view == view && c.status == Some(AckStatus::Applied))
        .and_then(|c| c.acked_generation)
}

/// Wait until account's summary satisfies `pred`; return it.
async fn wait_summary(c: &Cluster, what: &str, pred: impl Fn(&Value) -> bool) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + T;
    loop {
        let summary = c.account_query("type=summary").await;
        let late = tokio::time::Instant::now() >= deadline;
        match summary {
            Ok(v) if pred(&v) => {
                return Ok(v);
            }
            Ok(v) if late => bail!("account summary did not reach {what}: {v}"),
            Err(e) if late => {
                return Err(e);
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until account forwards orders and every market `risk` tracks is ready.
async fn wait_risk_ready(c: &Cluster, risk: &RiskOptions) -> Result<Value> {
    let tracked: Vec<&str> = [(Market::Fx, risk.fx), (Market::CnA, risk.cna)]
        .into_iter()
        .filter(|(_, mode)| mode.is_tracked())
        .map(|(m, _)| m.as_str())
        .collect();
    wait_summary(c, "the risk engine ready", |s| {
        s["dispatch_connected"] == true
            && s["order_link_up"] == true
            && tracked.iter().all(|m| s["risk"]["ready"][*m] == true)
    })
    .await
}

/// Start account again with `risk` and wait until its tracked markets are ready.
async fn restart_with_risk(cluster: &mut Cluster, risk: RiskOptions) -> Result<()> {
    cluster.set_risk(Some(risk))?;
    cluster.restart(Svc::Account).await?;
    wait_risk_ready(cluster, &risk).await?;
    Ok(())
}

/// Cash of [`CLIENT`] in `ccy` as kunlun-position books it.
async fn position_cash(cluster: &Cluster, ccy: Ccy) -> Result<Option<Amount>> {
    let v = cluster
        .position_get(&format!("/admin/funding?account={CLIENT}"))
        .await?;
    let row = v["cash"]
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["ccy"] == ccy.as_str()))
        .cloned();
    row.map(|r| {
        r["cash"]
            .as_str()
            .context("cash")?
            .parse::<Amount>()
            .map_err(|e| anyhow!("{e}"))
    })
    .transpose()
}

/// `(qty, q_open)` of [`CLIENT`]'s A-share `symbol` as kunlun-position books it.
async fn position_shares(cluster: &Cluster, symbol: &str) -> Result<Option<(i64, i64)>> {
    let rows = cluster
        .position_pnl("symbol", &format!("account={CLIENT}&symbol={symbol}"))
        .await?;
    Ok(rows
        .first()
        .map(|r| (r["qty"].as_i64().unwrap_or(0), r["q_open"].as_i64().unwrap_or(0))))
}

/// The directory status once every consumer applied `generation`.
async fn applied_everywhere(client: &ManagerClient, generation: u64) -> Result<DirectoryStatus> {
    status_when(client, &format!("generation {generation} everywhere"), |st| {
        [DirectoryView::Auth, DirectoryView::Trading, DirectoryView::Funding]
            .iter()
            .all(|v| {
                st.consumers.iter().any(|c| {
                    c.view == *v && c.acked_generation >= Some(generation) && c.status == Some(AckStatus::Applied)
                })
            })
    })
    .await
}

/// Fund [`FUND`] (its bank holding ten times `cash` and `shares`, the shares at a cost of
/// 1600.00) and its account [`CLIENT`] trading FX and A-shares; `cash` (minor units) and
/// `shares` go to the account with one publication, which every consumer applies, and
/// kunlun-position books them. Returns the publication's generation.
async fn fund_client(
    cluster: &Cluster,
    admin: &ManagerClient,
    cash: &[(Ccy, i64)],
    shares: &[(&'static str, i64)],
) -> Result<u64> {
    let mut bank: Vec<FundItem> = cash
        .iter()
        .map(|(ccy, m)| FundItem {
            asset: Asset::cash(*ccy),
            amount_minor: Some(m * 10),
            qty: None,
            cost: None,
        })
        .collect();
    bank.extend(shares.iter().map(|(symbol, q)| FundItem {
        asset: Asset::stock(*symbol),
        amount_minor: None,
        qty: Some(q * 10),
        cost: Some(CostLot {
            px: "1600.00".into(),
            fee: "0".into(),
            tax: "0".into(),
            origin_day: None,
        }),
    }));
    admin
        .fund_create(FundCreate {
            code: FUND.into(),
            name: "Risk fund".into(),
            first_manager: Some(FirstManager::New {
                username: "mgr01".into(),
                display_name: String::new(),
                password: None,
            }),
            initial_bank: bank,
        })
        .await?;
    let created = admin
        .account_create(AccountCreate {
            fund_code: FUND.into(),
            name: "Risk client".into(),
            markets: vec![Market::Fx, Market::CnA],
            password: Some(Secret::new(CLIENT_PASSWORD)),
        })
        .await?;
    ensure!(created.account.full_account.to_string() == CLIENT, "{created:?}");
    for (ccy, m) in cash {
        admin
            .transfer_allocate(TransferAllocate {
                full_account: CLIENT.parse()?,
                asset: Asset::cash(*ccy),
                amount_minor: Some(*m),
                qty: None,
                cost_basis: None,
                reason: "e2e".into(),
            })
            .await?;
    }
    // The shares move at the cost basis of the bank's batches.
    for (symbol, q) in shares {
        admin
            .transfer_allocate(TransferAllocate {
                full_account: CLIENT.parse()?,
                asset: Asset::stock(*symbol),
                amount_minor: None,
                qty: Some(*q),
                cost_basis: Some("1600.00".into()),
                reason: "e2e".into(),
            })
            .await?;
    }
    let published = admin
        .directory_publish(DirectoryPublish {
            confirm_shrink: false,
            reason: "e2e risk funding".into(),
        })
        .await?;
    applied_everywhere(admin, published.generation).await?;
    let deadline = tokio::time::Instant::now() + T;
    for (ccy, m) in cash {
        let want = minor(*ccy, *m);
        loop {
            let got = position_cash(cluster, *ccy).await?;
            if got == Some(want) {
                break;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "kunlun-position books {got:?} {ccy} instead of {want}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    for (symbol, q) in shares {
        loop {
            let got = position_shares(cluster, symbol).await?;
            if got == Some((*q, *q)) {
                break;
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "kunlun-position books {got:?} (qty, q_open) of {symbol} instead of {q}"
            );
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
    Ok(published.generation)
}

/// `(op, version, target_key, actor_role)` of every `risk_setting_event` row of [`CLIENT`], and
/// whether every row is of `day`.
async fn setting_events(cluster: &Cluster, day: RiskDay) -> Result<(Vec<(String, i64, String, String)>, bool)> {
    let rows = cluster
        .system_rows(&format!("SELECT day, op, version, target_key, actor_role FROM risk_setting_event WHERE full_account = '{CLIENT}' ORDER BY event_id")).await?;
    let text = |r: &Value, k: &str| r[k].as_str().unwrap_or_default().to_string();
    let events = rows
        .iter()
        .map(|r| {
            (
                text(r, "op"),
                r["version"].as_i64().unwrap_or(-1),
                text(r, "target_key"),
                text(r, "actor_role"),
            )
        })
        .collect();
    let same_day = rows.iter().all(|r| r["day"] == day.to_string());
    Ok((events, same_day))
}

fn event(op: &str, version: i64, target_key: String, actor_role: &str) -> (String, i64, String, String) {
    (op.to_string(), version, target_key, actor_role.to_string())
}

/// The `risk_baseline` rows of `day`: every account at most once, and [`CLIENT`]'s row with its
/// cash, positions, markets and modes parsed.
struct StoredBaseline {
    accounts: Vec<String>,
    cash: Vec<BaselineCash>,
    positions: Vec<BaselinePosition>,
    markets: Vec<Market>,
    modes: BTreeMap<Market, RiskMode>,
    generation: u64,
    funding_generation: u64,
}

async fn stored_baseline(cluster: &Cluster, day: RiskDay) -> Result<StoredBaseline> {
    let rows = cluster
        .system_rows(&format!(
            "SELECT full_account, fund_code, cash_json, positions_json, markets, modes, generation, funding_generation FROM risk_baseline WHERE day = '{day}' ORDER BY full_account"
        )).await?;
    let accounts: Vec<String> = rows
        .iter()
        .filter_map(|r| r["full_account"].as_str().map(str::to_string))
        .collect();
    let row = rows
        .iter()
        .find(|r| r["full_account"] == CLIENT)
        .with_context(|| format!("no risk_baseline row of {CLIENT}: {rows:?}"))?;
    ensure!(row["fund_code"] == FUND, "{row}");
    let parse = |k: &str| -> Result<Value> {
        serde_json::from_str(row[k].as_str().with_context(|| format!("{k} in {row}"))?)
            .with_context(|| format!("{k} in {row}"))
    };
    Ok(StoredBaseline {
        accounts,
        cash: serde_json::from_value(parse("cash_json")?)?,
        positions: serde_json::from_value(parse("positions_json")?)?,
        markets: serde_json::from_value(parse("markets")?)?,
        modes: serde_json::from_value(parse("modes")?)?,
        generation: row["generation"].as_u64().context("generation")?,
        funding_generation: row["funding_generation"].as_u64().context("funding_generation")?,
    })
}

/// A-shares under `enforce`, FX `off`. [`CLIENT`] starts the day with CNY 1,200,000.00 and 2,000
/// shares of 600519 (default levels 1,000 and 3,000); orders fill at their limit price.
///
/// | # | Order or change | Result | CNY used |
/// |---|---|---|---|
/// | 1 | limit 50% | 600,000.00; notification 6 of version 1 | 0 |
/// | 2 | buy 600519 500 @ 1700.00 | 5015 | 0 |
/// | 3 | buy 600519 300 @ 1700.00 | filled | 510,000.00 |
/// | 4 | sell 600519 1,500 | 5017: 2,300 − 1,500 < 1,000 | |
/// | 5 | buy 000001 100 @ 8.50 | 5016: not held, upper 0 | |
/// | 6 | levels: 600519 lower 0, 000001 upper 5,000 | version 2 | |
/// | 7 | sell 600519 2,100 | 5018: today's 300 are not sellable | |
/// | 8 | sell 600519 1,200 | filled; a sale uses nothing and frees nothing | 510,000.00 |
/// | 9 | buy 000001 100 @ 8.50 | filled | 510,850.00 |
/// | 10 | market buy 601318 100 | 5019 | |
/// | 11 | buy EURUSD 10,000 without any USD | filled: FX is `off` | |
/// | 12 | an evening buy of 000001 waits in the off-hours queue; limit 40% (480,000.00); the release | 5015 with `release: ` | |
/// | 13 | account restarts | the same plan from the risk log; the next buy is 5015 | |
///
/// kunlun-data holds one `risk_baseline` row per account and one `risk_setting_event` row per
/// change (and per symbol of a change); every change went out as a `risk` publication of the
/// `trading` view only.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shares_are_enforced_against_the_days_baseline() {
    let _serial = serial().await;
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        share_transfers_all_day: true,
        offhours_queue: Some(QueueOptions::cna(THURSDAY_MORNING)),
        ..ClusterOptions::default()
    };
    let mut cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        let (admin, _events) = cluster.manager_client().await?;
        let funded = fund_client(&cluster, &admin, &[(Ccy::CNY, 120_000_000)], &[("600519", 2_000)]).await?;
        let risk = RiskOptions::plan(RiskMode::Enforce, RiskMode::Off);
        restart_with_risk(&mut cluster, risk).await?;
        let mut web = cluster
            .internet_client_as(CLIENT, CLIENT_PASSWORD)
            .await
            .context("the funded account logs in")?;

        // The day's baseline: both markets ready, the CNY pool and 600519 at their defaults.
        let day = today();
        let p = plan_when(&web, "the day's baseline", |p| {
            p.header.ready && p.pool(Ccy::CNY).is_some()
        })
        .await?;
        ensure!(
            p.header.day == Some(day) && p.header.version == 0 && p.header.synced_us > 0,
            "{:?}",
            p.header
        );
        ensure!(
            p.markets
                == [
                    RiskPlanMarket {
                        market: Market::Fx,
                        mode: RiskMode::Off,
                        ready: true
                    },
                    RiskPlanMarket {
                        market: Market::CnA,
                        mode: RiskMode::Enforce,
                        ready: true
                    }
                ],
            "{:?}",
            p.markets
        );
        let cny = p.pool(Ccy::CNY).context("the CNY pool")?;
        ensure!(
            (cny.base_cash, cny.limit, cny.used, cny.remaining)
                == (a("1200000"), a("1200000"), Amount::ZERO, a("1200000")),
            "{cny:?}"
        );
        ensure!(
            cny.limit_input == LimitInput::DEFAULT
                && cny.source == SettingSource::Default
                && cny.markets == [Market::CnA],
            "{cny:?}"
        );
        let s = p.symbol(Market::CnA, "600519").context("600519")?;
        ensure!(
            (s.base_qty, s.lower, s.upper, s.qty_now, s.sellable) == (2_000, 1_000, 3_000, 2_000, Some(2_000)),
            "{s:?}"
        );
        ensure!(
            s.mode == RiskMode::Enforce
                && s.qty_unit == QtyUnit::Shares
                && s.lower_input == LevelBound::DEFAULT_LOWER
                && s.source == SettingSource::Default,
            "{s:?}"
        );
        ensure!(p.symbols.len() == 1, "only the held symbol: {:?}", p.symbols);
        let summary = cluster.account_query("type=summary").await?;
        ensure!(
            summary["risk"]["engine"] == "plan" && summary["risk"]["ready"]["fx"] == true,
            "{}",
            summary["risk"]
        );

        // 1. The limit at 50%: the session hears of version 1, the plan shows 600,000.00.
        let view = admin
            .risk_get(AccountKey {
                full_account: CLIENT.parse()?,
            })
            .await?;
        ensure!(view.version == 0 && view.day == Some(day), "{view:?}");
        let v1 = set_limit_pct(&admin, 0, Ccy::CNY, 5_000).await?;
        let stale = admin
            .risk_set_limit(RiskSetLimit {
                full_account: CLIENT.parse()?,
                version: 0,
                ccy: Ccy::CNY,
                input: LimitInput::Pct { bp: 6_000 },
                reason: String::new(),
            })
            .await;
        ensure!(code_of(&stale) == Some(4103), "a write on an old version: {stale:?}");
        let note = risk_note(&web, v1).await?;
        ensure!(note.day == day, "{note:?}");
        let p = plan_when(&web, "version 1", |p| p.header.version == v1).await?;
        let cny = p.pool(Ccy::CNY).context("the CNY pool")?;
        ensure!(
            cny.limit == a("600000")
                && cny.limit_input == (LimitInput::Pct { bp: 5_000 })
                && cny.source == SettingSource::Manager
                && cny.set_us > 0,
            "{cny:?}"
        );

        // 2. Above the limit: 850,000.00 against 600,000.00.
        refused(
            &mut web,
            &buy("600519", Market::CnA, 500, px(170_000, 2)),
            RejectCode::RiskDayLimit,
            "risk: day_limit ccy=CNY market=cna used=0.00 limit=600000.00 order=850000.00",
        )
        .await?;

        // 3. Within the limit and the upper level: filled, 510,000.00 used.
        filled(&mut web, &buy("600519", Market::CnA, 300, px(170_000, 2))).await?;
        let p = plan_when(&web, "600519 bought", |p| {
            p.symbol(Market::CnA, "600519")
                .is_some_and(|s| s.qty_now == 2_300 && s.working_buy == 0)
        })
        .await?;
        let cny = p.pool(Ccy::CNY).context("the CNY pool")?;
        ensure!((cny.used, cny.remaining) == (a("510000"), a("90000")), "{cny:?}");
        let s = p.symbol(Market::CnA, "600519").context("600519")?;
        ensure!(s.sellable == Some(2_000) && s.buyable() == 700, "{s:?}");

        // 4. Below the lower level.
        refused(
            &mut web,
            &sell("600519", Market::CnA, 1_500, px(170_000, 2)),
            RejectCode::RiskBelowLower,
            "risk: below_lower market=cna symbol=600519 qty=2300 working=0 order=1500 lower=1000",
        )
        .await?;

        // 5. A symbol the baseline does not hold has the levels [0, 0].
        refused(
            &mut web,
            &buy("000001", Market::CnA, 100, px(850, 2)),
            RejectCode::RiskAboveUpper,
            "risk: above_upper market=cna symbol=000001 qty=0 working=0 order=100 upper=0",
        )
        .await?;

        // 6. Two symbols in one write: one version, the session hears of it.
        let v2 = set_levels(
            &admin,
            v1,
            Market::CnA,
            vec![
                LevelRow {
                    symbol: "000001".into(),
                    lower: None,
                    upper: qty(5_000),
                },
                LevelRow {
                    symbol: "600519".into(),
                    lower: qty(0),
                    upper: None,
                },
            ],
        )
        .await?;
        risk_note(&web, v2).await?;
        let p = plan_when(&web, "version 2", |p| p.header.version == v2).await?;
        let s = p.symbol(Market::CnA, "600519").context("600519")?;
        ensure!(
            (s.lower, s.upper, s.lower_input, s.upper_input, s.source)
                == (
                    0,
                    3_000,
                    LevelBound::Qty { qty: 0 },
                    LevelBound::DEFAULT_UPPER,
                    SettingSource::Manager
                ),
            "{s:?}"
        );
        let s = p.symbol(Market::CnA, "000001").context("000001")?;
        ensure!((s.base_qty, s.lower, s.upper, s.qty_now) == (0, 0, 5_000, 0), "{s:?}");

        // 7. T+1: of 2,300 held only the 2,000 of the baseline can be sold.
        refused(
            &mut web,
            &sell("600519", Market::CnA, 2_100, px(170_000, 2)),
            RejectCode::RiskNotSellable,
            "risk: not_sellable market=cna symbol=600519 sellable=2000 order=2100",
        )
        .await?;

        // 8. A sale within both: filled; it uses nothing and frees nothing.
        filled(&mut web, &sell("600519", Market::CnA, 1_200, px(170_000, 2))).await?;
        let p = plan_when(&web, "600519 sold", |p| {
            p.symbol(Market::CnA, "600519")
                .is_some_and(|s| s.qty_now == 1_100 && s.working_sell == 0)
        })
        .await?;
        ensure!(
            p.symbol(Market::CnA, "600519").and_then(|s| s.sellable) == Some(800),
            "{:?}",
            p.symbols
        );
        ensure!(p.pool(Ccy::CNY).map(|c| c.used) == Some(a("510000")), "{:?}", p.pools);

        // 9. The symbol with its upper level set: filled, 850.00 more used.
        filled(&mut web, &buy("000001", Market::CnA, 100, px(850, 2))).await?;
        let p = plan_when(&web, "000001 bought", |p| {
            p.symbol(Market::CnA, "000001")
                .is_some_and(|s| s.qty_now == 100 && s.working_buy == 0)
        })
        .await?;
        let cny = p.pool(Ccy::CNY).context("the CNY pool")?;
        ensure!((cny.used, cny.remaining) == (a("510850"), a("89150")), "{cny:?}");

        // 10. A market buy.
        let s = market_order(&web, "601318", Market::CnA, Side::Buy, 100).await?;
        check_refusal(
            &s,
            RejectCode::RiskMarketOrder,
            "risk: market_order market=cna side=buy",
            false,
        )?;

        // 11. FX is off: an FX order goes to order whatever the account's USD.
        filled(&mut web, &buy("EURUSD", Market::Fx, 10_000, px(108_500, 5))).await?;
        let p = plan_once(&web).await?;
        ensure!(
            p.pool(Ccy::USD).is_none() && p.symbols.iter().all(|s| s.market == Market::CnA),
            "nothing of FX in the plan: {p:?}"
        );

        // 12. An evening order passes the queue's pre-check and waits; the limit goes down to 40%
        //     before Friday's release, which then refuses it.
        cluster.set_queue_clock(THURSDAY_EVENING)?;
        let queued = send(&mut web, &buy("000001", Market::CnA, 100, px(850, 2))).await?;
        ensure!(
            queued.ord_status == OrdStatus::PendingNew && queued.text == QUEUED_FOR_FRIDAY,
            "{queued:?}"
        );
        let v3 = set_limit_pct(&admin, v2, Ccy::CNY, 4_000).await?;
        risk_note(&web, v3).await?;
        let p = plan_when(&web, "version 3", |p| p.header.version == v3).await?;
        let cny = p.pool(Ccy::CNY).context("the CNY pool")?;
        ensure!(
            (cny.limit, cny.used, cny.remaining) == (a("480000"), a("510850"), a("-30850")),
            "{cny:?}"
        );
        cluster.set_queue_clock(FRIDAY_RELEASE)?;
        let (status, body) = cluster.account_post("/admin/queue/release?market=cna").await?;
        ensure!(status == 200, "release inside the direct interval: {status} {body}");
        let s = order_status(&web, queued.order_id, OrdStatus::Rejected).await?;
        check_refusal(
            &s,
            RejectCode::RiskDayLimit,
            "release: risk: day_limit ccy=CNY market=cna used=510850.00 limit=480000.00 order=850.00",
            true,
        )?;
        let summary = wait_summary(&cluster, "the release with its refusal", |s| {
            s["offhours_queue"]["markets"]["cna"]["last_release"]["rejected"] == 1
        })
        .await?;
        let cna = &summary["offhours_queue"]["markets"]["cna"];
        ensure!(cna["last_release"]["released"] == 0 && cna["depth"] == 0, "{cna}");

        // Every change went out as a risk publication of the trading view only: account applied
        // the newest, dispatch (auth) and position (funding) still hold the funding publication.
        let st = status_when(&admin, "account on the newest risk publication", |st| {
            st.reason == Some(PublishReason::Risk)
                && st.generation.is_some()
                && acked(st, DirectoryView::Trading) == st.generation
        })
        .await?;
        ensure!(st.generation > Some(funded), "{st:?}");
        ensure!(
            acked(&st, DirectoryView::Auth) == Some(funded) && acked(&st, DirectoryView::Funding) == Some(funded),
            "{st:?}"
        );
        let pubs = cluster
            .system_rows(&format!(
                "SELECT generation, reason FROM directory_publication WHERE generation > {funded} ORDER BY generation"
            ))
            .await?;
        ensure!(
            !pubs.is_empty() && pubs.iter().all(|r| r["reason"] == "risk"),
            "{pubs:?}"
        );

        // kunlun-data: one baseline row per account, one event row per change and symbol.
        let b = stored_baseline(&cluster, day).await?;
        ensure!(b.accounts == [CLIENT], "one row per account: {:?}", b.accounts);
        ensure!(
            b.cash
                == [BaselineCash {
                    ccy: Ccy::CNY,
                    cash: a("1200000"),
                    margin: Amount::ZERO
                }],
            "{:?}",
            b.cash
        );
        ensure!(
            b.positions.len() == 1
                && b.positions[0].market == Market::CnA
                && b.positions[0].symbol == "600519"
                && (b.positions[0].qty, b.positions[0].q_open) == (2_000, 2_000),
            "{:?}",
            b.positions
        );
        ensure!(
            b.markets == [Market::CnA] && b.modes == BTreeMap::from([(Market::CnA, RiskMode::Enforce)]),
            "{:?} {:?}",
            b.markets,
            b.modes
        );
        ensure!(
            b.generation == funded && b.funding_generation >= funded,
            "generation {} funding {}",
            b.generation,
            b.funding_generation
        );
        let (events, same_day) = setting_events(&cluster, day).await?;
        let want = vec![
            event("system.baseline", 0, risk_baseline_key(day, Ccy::CNY), "system"),
            event("risk.set_limit", 1, risk_limit_key(Ccy::CNY), "admin"),
            event("risk.set_levels", 2, risk_level_key(Market::CnA, "000001"), "admin"),
            event("risk.set_levels", 2, risk_level_key(Market::CnA, "600519"), "admin"),
            event("risk.set_limit", 3, risk_limit_key(Ccy::CNY), "admin"),
        ];
        ensure!(events == want && same_day, "{events:?}");

        // 13. account restarts: the engine comes back from its log with the same plan, and the
        //     next buy is still above the day's limit.
        let before = plan_once(&web).await?;
        cluster.restart(Svc::Account).await?;
        wait_risk_ready(&cluster, &risk).await?;
        wait_summary(&cluster, "the session announced again", |s| {
            s["sessions"].as_u64().unwrap_or(0) >= 1
        })
        .await?;
        plan_when(&web, "the plan of before the restart", |p| *p == before).await?;
        refused(
            &mut web,
            &buy("000001", Market::CnA, 100, px(850, 2)),
            RejectCode::RiskDayLimit,
            "risk: day_limit ccy=CNY market=cna used=510850.00 limit=480000.00 order=850.00",
        )
        .await?;
        let summary = cluster.account_query("type=summary").await?;
        ensure!(
            summary["counters"]["risk_engine_errors"] == 0,
            "{}",
            summary["counters"]
        );
        drop(web);
        admin.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// FX under `enforce`, A-shares `off`. [`CLIENT`] starts the day with USD 100,000.00 and no FX
/// position; margin is 5% of an opening order's notional, in the pool of its quote currency.
///
/// | # | Order or change | Result | USD used |
/// |---|---|---|---|
/// | 1 | buy EURUSD 10,000 | 5016: not held, upper 0 | 0 |
/// | 2 | EURUSD levels 0 and 200,000 | version 1 | |
/// | 3 | buy EURUSD 100,000 @ 1.08500 | filled; opens, margin 5,425.00 | 5,425.00 |
/// | 4 | sell EURUSD 150,000 | 5017: 100,000 − 150,000 < 0 | |
/// | 5 | sell EURUSD 100,000 @ 1.08600 | filled; closes, uses nothing and frees nothing | 5,425.00 |
/// | 6 | sell GBPUSD 10,000 | 5017: not held, lower 0 | |
/// | 7 | market buy EURUSD 10,000 | 5019 | |
/// | 8 | buy USDJPY 10,000 @ 150.250 | 5015: no JPY, margin 75,125 against 0 | |
/// | 9 | USD 50,000.00 more, published | the baseline cash goes up by the transfer: limit 150,000.00 | |
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fx_is_enforced_on_margin_in_the_quote_currency() {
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
        let funded = fund_client(&cluster, &admin, &[(Ccy::USD, 10_000_000)], &[]).await?;
        let risk = RiskOptions::plan(RiskMode::Off, RiskMode::Enforce);
        restart_with_risk(&mut cluster, risk).await?;
        let mut web = cluster
            .internet_client_as(CLIENT, CLIENT_PASSWORD)
            .await
            .context("the funded account logs in")?;

        let day = today();
        let p = plan_when(&web, "the day's baseline", |p| {
            p.header.ready && p.pool(Ccy::USD).is_some()
        })
        .await?;
        ensure!(p.header.day == Some(day) && p.header.version == 0, "{:?}", p.header);
        ensure!(
            p.markets
                == [
                    RiskPlanMarket {
                        market: Market::Fx,
                        mode: RiskMode::Enforce,
                        ready: true
                    },
                    RiskPlanMarket {
                        market: Market::CnA,
                        mode: RiskMode::Off,
                        ready: true
                    }
                ],
            "{:?}",
            p.markets
        );
        let usd = p.pool(Ccy::USD).context("the USD pool")?;
        ensure!(
            (usd.base_cash, usd.adj_margin, usd.limit, usd.used)
                == (a("100000"), Amount::ZERO, a("100000"), Amount::ZERO)
                && usd.markets == [Market::Fx],
            "{usd:?}"
        );
        ensure!(p.symbols.is_empty(), "{:?}", p.symbols);

        // 1–2. A pair the baseline does not hold has the levels [0, 0] until they are set; the
        //      lower level keeps that default (a level given as 0 would set none).
        refused(
            &mut web,
            &buy("EURUSD", Market::Fx, 10_000, px(108_500, 5)),
            RejectCode::RiskAboveUpper,
            "risk: above_upper market=fx symbol=EURUSD qty=0 working=0 order=10000 upper=0",
        )
        .await?;
        let v1 = set_levels(
            &admin,
            0,
            Market::Fx,
            vec![LevelRow {
                symbol: "EURUSD".into(),
                lower: None,
                upper: qty(200_000),
            }],
        )
        .await?;
        risk_note(&web, v1).await?;
        plan_when(&web, "version 1", |p| p.header.version == v1).await?;

        // 3. Opening takes 5% margin of the notional at the limit price; the fill at that price
        //    leaves it.
        filled(&mut web, &buy("EURUSD", Market::Fx, 100_000, px(108_500, 5))).await?;
        let p = plan_when(&web, "EURUSD bought", |p| {
            p.symbol(Market::Fx, "EURUSD")
                .is_some_and(|s| s.qty_now == 100_000 && s.working_buy == 0)
        })
        .await?;
        let usd = p.pool(Ccy::USD).context("the USD pool")?;
        ensure!((usd.used, usd.remaining) == (a("5425"), a("94575")), "{usd:?}");
        let s = p.symbol(Market::Fx, "EURUSD").context("EURUSD")?;
        ensure!(
            (s.base_qty, s.lower, s.upper, s.sellable, s.qty_unit) == (0, 0, 200_000, None, QtyUnit::BaseUnits),
            "{s:?}"
        );

        // 4. Below the lower level.
        refused(
            &mut web,
            &sell("EURUSD", Market::Fx, 150_000, px(108_600, 5)),
            RejectCode::RiskBelowLower,
            "risk: below_lower market=fx symbol=EURUSD qty=100000 working=0 order=150000 lower=0",
        )
        .await?;

        // 5. Closing takes no margin and the day's use stays.
        filled(&mut web, &sell("EURUSD", Market::Fx, 100_000, px(108_600, 5))).await?;
        let p = plan_when(&web, "EURUSD closed", |p| {
            p.symbol(Market::Fx, "EURUSD")
                .is_some_and(|s| s.qty_now == 0 && s.working_sell == 0)
        })
        .await?;
        ensure!(p.pool(Ccy::USD).map(|u| u.used) == Some(a("5425")), "{:?}", p.pools);

        // 6. A pair not set: no short sale.
        refused(
            &mut web,
            &sell("GBPUSD", Market::Fx, 10_000, px(127_000, 5)),
            RejectCode::RiskBelowLower,
            "risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0",
        )
        .await?;

        // 7. FX market orders.
        let s = market_order(&web, "EURUSD", Market::Fx, Side::Buy, 10_000).await?;
        check_refusal(
            &s,
            RejectCode::RiskMarketOrder,
            "risk: market_order market=fx side=buy",
            false,
        )?;

        // 8. USDJPY uses the JPY pool, and the account has no JPY.
        refused(
            &mut web,
            &buy("USDJPY", Market::Fx, 10_000, px(150_250, 3)),
            RejectCode::RiskDayLimit,
            "risk: day_limit ccy=JPY market=fx used=0 limit=0 order=75125",
        )
        .await?;

        // 9. USD 50,000.00 more: once kunlun-position applied it, kunlun-system adds it to the
        //    day's baseline cash (system.funding_adj) with the next settings version.
        admin
            .transfer_allocate(TransferAllocate {
                full_account: CLIENT.parse()?,
                asset: Asset::cash(Ccy::USD),
                amount_minor: Some(5_000_000),
                qty: None,
                cost_basis: None,
                reason: "e2e".into(),
            })
            .await?;
        let more = admin
            .directory_publish(DirectoryPublish {
                confirm_shrink: false,
                reason: "e2e more USD".into(),
            })
            .await?;
        let v2 = v1 + 1;
        risk_note(&web, v2).await?;
        let p = plan_when(&web, "version 2", |p| p.header.version == v2).await?;
        let usd = p.pool(Ccy::USD).context("the USD pool")?;
        ensure!(
            (usd.base_cash, usd.adj_funding, usd.limit, usd.used, usd.remaining)
                == (a("100000"), a("50000"), a("150000"), a("5425"), a("144575")),
            "{usd:?}"
        );
        let view = admin
            .risk_get(AccountKey {
                full_account: CLIENT.parse()?,
            })
            .await?;
        let pool = view
            .pools
            .iter()
            .find(|x| x.ccy == Ccy::USD)
            .context("USD in risk.get")?;
        ensure!(
            view.version == v2 && pool.adjustments.funding_adj == a("50000") && pool.limit == Some(a("150000")),
            "{view:?}"
        );
        let st = status_when(&admin, "the funding adjustment published", |st| {
            st.reason == Some(PublishReason::Risk) && st.generation > Some(more.generation)
        })
        .await?;
        ensure!(acked(&st, DirectoryView::Funding) >= Some(more.generation), "{st:?}");

        // kunlun-data: the baseline row and every change.
        let b = stored_baseline(&cluster, day).await?;
        ensure!(b.accounts == [CLIENT], "one row per account: {:?}", b.accounts);
        ensure!(
            b.cash
                == [BaselineCash {
                    ccy: Ccy::USD,
                    cash: a("100000"),
                    margin: Amount::ZERO
                }]
                && b.positions.is_empty(),
            "{:?} {:?}",
            b.cash,
            b.positions
        );
        ensure!(
            b.markets == [Market::Fx] && b.modes == BTreeMap::from([(Market::Fx, RiskMode::Enforce)]),
            "{:?} {:?}",
            b.markets,
            b.modes
        );
        ensure!(
            b.generation == funded && b.funding_generation >= funded,
            "generation {} funding {}",
            b.generation,
            b.funding_generation
        );
        let (events, same_day) = setting_events(&cluster, day).await?;
        let want = vec![
            event("system.baseline", 0, risk_baseline_key(day, Ccy::USD), "system"),
            event("risk.set_levels", 1, risk_level_key(Market::Fx, "EURUSD"), "admin"),
            event("system.funding_adj", 2, risk_limit_key(Ccy::USD), "system"),
        ];
        ensure!(events == want && same_day, "{events:?}");
        drop(web);
        admin.close().await;
        Ok(())
    }
    .await;
    finish(cluster, result);
}

/// Both markets in `shadow` from the start: the imported account `A0010000001` has no cash and no
/// position, so every limit is 0 and every level [0, 0]; its orders still go to order and fill,
/// and they use the pools as enforced ones would.
///
/// | Order | Would be | Pool used |
/// |---|---|---|
/// | buy 600519 100 @ 1700.00 | 5015 | CNY 170,000.00 |
/// | buy USDJPY 10,000 @ 150.250 | 5015 | JPY 75,125 |
/// | sell GBPUSD 10,000 @ 1.27000 (opens short) | 5015 | USD 635.00 |
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn shadow_markets_pass_and_use_what_they_would_refuse() {
    let _serial = serial().await;
    let risk = RiskOptions::plan(RiskMode::Shadow, RiskMode::Shadow);
    let opts = ClusterOptions {
        gateway: true,
        manager: true,
        directory: true,
        risk: Some(risk),
        ..ClusterOptions::default()
    };
    let cluster = Cluster::start(opts).await.expect("start cluster");
    let result = async {
        wait_risk_ready(&cluster, &risk).await?;
        let mut web = cluster
            .internet_client()
            .await
            .context("the imported account logs in")?;
        let p = plan_when(&web, "the day started", |p| p.header.ready).await?;
        ensure!(
            p.header.day == Some(today()) && p.pools.is_empty() && p.symbols.is_empty(),
            "{p:?}"
        );
        ensure!(
            p.markets
                == [
                    RiskPlanMarket {
                        market: Market::Fx,
                        mode: RiskMode::Shadow,
                        ready: true
                    },
                    RiskPlanMarket {
                        market: Market::CnA,
                        mode: RiskMode::Shadow,
                        ready: true
                    }
                ],
            "{:?}",
            p.markets
        );

        filled(&mut web, &buy("600519", Market::CnA, 100, px(170_000, 2))).await?;
        filled(&mut web, &buy("USDJPY", Market::Fx, 10_000, px(150_250, 3))).await?;
        filled(&mut web, &sell("GBPUSD", Market::Fx, 10_000, px(127_000, 5))).await?;
        let held = |p: &RiskPlan, m: Market, sym: &str, q: i64| {
            p.symbol(m, sym)
                .is_some_and(|s| s.qty_now == q && s.working_buy == 0 && s.working_sell == 0)
        };
        let p = plan_when(&web, "the three fills", |p| {
            held(p, Market::CnA, "600519", 100)
                && held(p, Market::Fx, "USDJPY", 10_000)
                && held(p, Market::Fx, "GBPUSD", -10_000)
        })
        .await?;
        let pool = |ccy: Ccy| p.pool(ccy).map(|x| (x.limit, x.used, x.remaining));
        ensure!(
            pool(Ccy::CNY) == Some((Amount::ZERO, a("170000"), a("-170000"))),
            "{:?}",
            p.pools
        );
        ensure!(
            pool(Ccy::JPY) == Some((Amount::ZERO, a("75125"), a("-75125"))),
            "{:?}",
            p.pools
        );
        ensure!(
            pool(Ccy::USD) == Some((Amount::ZERO, a("635"), a("-635"))),
            "{:?}",
            p.pools
        );
        let s = p.symbol(Market::CnA, "600519").context("600519")?;
        ensure!((s.base_qty, s.upper, s.mode) == (0, 0, RiskMode::Shadow), "{s:?}");
        let summary = cluster.account_query("type=summary").await?;
        ensure!(
            summary["counters"]["risk_shadow_would_reject"] == 3 && summary["counters"]["risk_engine_errors"] == 0,
            "{}",
            summary["counters"]
        );
        drop(web);
        Ok(())
    }
    .await;
    finish(cluster, result);
}
