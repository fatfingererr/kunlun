<!-- translation-of: sdk/client/rust/README.md sha256:d15e64d2453b -->
[English](README.md) | **简体中文**

# kunlun-client

> 本译本尚有部分章节保留英文原文；与英文版不一致时，以英文版为准。

Rust client SDK for the Kunlun trading gateway, the one Kunlun Trading Terminal
(`kunlun-trading-app`, 昆仑交易终端) and `kunlun-cli` are built on.

The SDK connects to the gateway over TLS, logs in with an account and a password, sends
orders, cancels, replaces and queries, subscribes to A-share market data, reads pages of
5-minute bars and the daily instrument master, and delivers everything the server sends as
typed events. It also does the work the protocol leaves to clients:

- **Heartbeats**: sent when the line is quiet (every 15 s by default); no downstream traffic
  for twice the interval counts as a disconnect.
- **Automatic reconnect**: exponential backoff with jitter, kept well below the gateway's
  per-IP limits; a login rejection that cannot succeed on retry stops it.
- **Backup ports**: when the gateway address cannot be connected to, the SDK tries the gateway's
  backup ports on the same host, in order (see [备用端口](#备用端口)).
- **Backfill**: after a reconnect, the reports missed while disconnected are fetched and
  delivered before live traffic resumes.
- **Dedup**: reports are identified by FIX `(49, 56, 34)` plus trading day; repeats are dropped
  or flagged.
- **Query assembly**: answers split over several frames are joined into one result, including
  positions, account PnL and order PnL with exact fixed-point amounts, the risk plan and the
  tasks.
- **Correlation**: every new order, cancel, replace, query, market-data request and bar request
  gets a non-zero `client_ref` (the request ID) from one per-client counter, and the server
  echoes it in the answer. ClOrdIDs (FIX tag 11) are always assigned by the server.
- **Market-data re-subscription**: subscriptions belong to the connection, so the SDK keeps the
  desired set of symbols and sends it again after every login, a reconnect included.
- **Rejects end requests**: a `Reject` answering a pending query, market-data request, bar
  request or instrument request ends it at once with the reject code, instead of letting it run
  into the request timeout.
- **Forward compatibility**: a frame the SDK cannot decode becomes an event; the connection
  stays open.
- **English and Simplified Chinese descriptions** of reject codes, enum values, connection
  states and errors.

Protocol types, the FIX dialect, the error catalog and market rules come from
`kunlun-common`, re-exported as `kunlun_client::common`; the common types are re-exported at
the top level, so this crate is the only dependency you need.

## 免责声明

昆仑是供学习、研究与模拟使用的模拟交易系统：撮合引擎是模拟器，通过本 SDK 发送的委托不会到达任何真实的券商或交易所。本 SDK 返回的任何内容都不构成投资建议，价格、K 线与盈亏都可能延迟、错误或不完整。本 SDK 依 MIT 许可证按“现状”提供，不得用于管理他人资金或经营受监管业务。昆仑与任何交易所、数据提供方或金融机构均无关联。完整内容见 [DISCLAIMER.zh-CN.md](../../../DISCLAIMER.zh-CN.md)（英文原文：[DISCLAIMER.md](../../../DISCLAIMER.md)）。

## Install

本 SDK 不在 crates.io 上发布。请以 git 依赖的方式引用本仓库的某个发布标签（第一个是 `v0.1.0`；请选用仓库发布页中最新的标签）：

```toml
[dependencies]
kunlun-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

- 最低支持的 Rust 版本：**1.94**。
- Cargo 按名称在仓库中找到这个 crate，并从 kunlun 工作区解析它的依赖；无需另外安装任何东西。TLS 使用 ring 后端的 rustls：不需要 OpenSSL，也从不读取操作系统的信任存储。

## The gateway CA certificate

The client verifies the gateway's certificate against a CA certificate that you configure;
there is no fallback to system certificates.

- **Production**: the gateway operator gives you `ca.pem`. Operators create it once, offline,
  with `kunlun-secret tls-cert init-ca` and issue the gateway's certificate from it with
  `kunlun-secret tls-cert issue-server`. The file holds no secret; it stays valid across gateway
  restarts and server certificate renewals and changes only when the CA is replaced.
- **Gateway address**: the host of the address you connect to (`gw.example.com` in
  `gw.example.com:8888`, `192.0.2.10` in `192.0.2.10:8888`, `::1` in `[::1]:8888`) is the TLS
  name sent to the gateway and verified against its certificate, so it must be one of the
  certificate's subject alternative names.
- **Local development**: a gateway in development mode writes its CA to
  `logs/gateway-dev-ca.pem`; it is regenerated on every gateway start. `TrustAnchor::InsecureDev`
  skips verification entirely and is for local development only.

## Quick start

```rust
use kunlun_client::{ Client, Event, Market, NewOrderRequest, Price, Side, TrustAnchor };

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let (client, mut events) = Client::builder("gw.example.com:8888")
        .trust(TrustAnchor::CaPemFile("ca.pem".into()))
        .account("A0010000001".parse()?)
        .password(std::env::var("KUNLUN_PASSWORD")?)
        .connect()
        .await?;

    let price = Price::new(108_345, 5).expect("valid scale"); // 1.08345
    let r = client.new_order(NewOrderRequest::limit(Market::Fx, "EURUSD", Side::Buy, price, 100_000))?;
    println!("queued client_ref={r}");

    while let Some(ev) = events.recv().await {
        match ev {
            // The answer to this request: the order ID and the ClOrdID the server assigned.
            Event::OrderStatus(s) if s.client_ref == r => {
                println!("order {} ClOrdID {} status {:?}", s.order_id, s.client_order_id, s.ord_status)
            }
            Event::Exec(e) => println!("report reply_seq={} 11={}", e.reply_seq, e.meta.cl_ord_id),
            Event::Closed { .. } => break,
            _ => {}
        }
    }
    Ok(())
}
```

## Order identifiers

| Identifier | Set by | Use |
|---|---|---|
| `client_ref` (`u32`) | the SDK, for every `new_order`, `cancel` and `replace` | returned by the send call and echoed in the `OrderStatus` or `Reject` that answers it |
| `order_id` (`u64`) | the server | in `OrderStatus` and `OrderSnapshot`; names the order in `cancel(order_id)` and `replace(order_id, change)`; FIX tag 37 |
| ClOrdID (`client_order_id`) | the server | 12 characters, `N`, `C` or `R` plus 11 base-62 digits; in `OrderStatus`, `OrderSnapshot` and FIX tags 11 and 41 |

- You cannot choose a ClOrdID: `NewOrderRequest` has no such field and no call takes one.
  Match the answer to a new order by `client_ref`, then follow the order by its `order_id` or
  ClOrdID.
- `new_order(req)`, `cancel(order_id)` and `replace(order_id, change)` return the request's
  `client_ref`. The SDK draws it, and the request IDs of queries, from one counter per client
  that starts at 1, skips 0, and continues across reconnects, so an answer is never mistaken
  for the answer to an older request.
- `OrderStatus.client_ref` is 0 when the status answers no request of this session (for
  example after a restart of the account service). `OrderStatus.client_order_id` is empty,
  and `order_id` 0, for a new order rejected before the server assigned them.
  `Reject.client_ref` is 0 when the server could not parse the frame.
- A cancel or replace is answered by FIX reports: tag 11 is the request's own ClOrdID (`C` or
  `R`), tag 41 the order's `N` ClOrdID, and tag 37 the order's `order_id`. A refusal arrives
  as `Event::Reject` with the request's `client_ref`.

## Events and semantics

`connect()` returns a `Client` handle (cheap to clone, usable from any task) and its `Events`
stream. The first event is always `LoggedIn`.

| Event | Meaning |
|---|---|
| `LoggedIn { session_id, reconnect, .. }` | login succeeded; `reconnect` is `true` for automatic re-logins |
| `OrderStatus` | the account service accepted (39=0) or rejected an order, with a reject code; carries the request's `client_ref`, the `order_id` and the server-assigned `client_order_id` |
| `Exec(ExecEvent)` | a FIX 35=8 execution report or 35=9 cancel reject, decoded and deduplicated |
| `Reject` | the server refused an upstream message (dispatch, or account for a cancel or replace); `client_ref` names the request, `code` is a `RejectCode`, `text` is English |
| `Notification` | market halted or resumed, forced logout, service shutting down; kind 8 is a system announcement: `announcement(&n)` reads it as an `Announcement` (code, severity, window, `text(lang)`; `is_ended()` for an early end), keyed by `key()` `(id, occ)`, sent again at every login while it lasts |
| `QueryResult` | the assembled answer to `submit_query` or `submit_target` |
| `SubscribeResult` | the answer to a market-data request (or to the SDK's re-subscription after a login): `status` 0 with the connection's whole set in `active` and the refused items in `rejected`, or the code of the `Reject` that ended the request |
| `MarketData` | the latest 5-minute bar of a subscribed symbol: OHLC prices, volume in shares, whether it is complete, the previous close, `fresh_until_us`, the market state |
| `MarketNotice` | a market changed state (lunch break, close, non-trading day), its data source failed or recovered (also `quote unavailable` / `quote available` from the gateway), a symbol is unknown, or the market-data service is stopping |
| `BarsResult { request_id, result }` | a page of bars asked for with `submit_bars` |
| `Disconnected { reason }` | the logged-in connection ended |
| `Reconnecting { attempt, delay, last_error }` | a reconnect attempt is scheduled |
| `BackfillDone { since_reply_seq, replayed }` | the post-reconnect backfill finished |
| `UndecodableFrame` | a downstream frame could not be decoded; the connection stays open |
| `Closed { error }` | the client stopped for good; the stream ends after this event |

- **Sends only queue.** `new_order`, `cancel`, `replace`, `submit_query`, `submit_target`,
  `submit_bars` and the market-data calls are synchronous: they validate locally, queue the
  frame, and return the request's `client_ref` (the request ID for a query, target change,
  market-data or bar request). The outcome arrives as events. `query`, `set_target`, `bars`,
  `bars_all` and `ping` are `async` and wait for their answer.
- **Nothing is buffered while disconnected.** While the client is not logged in, sends fail
  with `ClientError::Closed`; an order is never sent later without the caller knowing. The one
  exception is the market-data desired set: a change made while disconnected also fails with
  `Closed`, but the set changes and is sent after the next login.
- **Order of events.** `OrderStatus` and `Exec` come from different services; either may
  arrive first.
- **Reconnect** is on by default (`ReconnectPolicy::default()`: 0.5 s doubling to 30 s, ±20 %
  jitter, at least 15 s after the server closed the connection before answering the login).
  `.no_reconnect()` turns it off. The first login is not retried: its failure is returned by
  `connect()`. Non-retryable login rejections such as `2200` (wrong password) and `2201`
  (account disabled) end reconnecting with `Closed { error }`.
- **Backfill.** After a re-login the SDK queries the reports after the highest `reply_seq` it
  has seen and delivers them with `source = ExecSource::Backfill`, then `BackfillDone`.
  `reply_seq` increases per account but is not contiguous; use it only as a backfill anchor.
- **Dedup.** The same report can arrive more than once (a `43=Y` resend, a resend between
  services, a backfill overlapping live delivery). `DedupMode::Drop` (default) does not deliver
  repeats; `DedupMode::Flag` delivers them with `duplicate = true`.
- **Closing.** There is no logout message. `client.close().await` writes what is queued, closes
  the connection, and ends the stream; dropping every handle does the same.

`ClientError::is_retryable()` tells whether backing off and trying again can help; for login
rejections it follows the server's error catalog.

## 备用端口

gateway 可以在主地址之外再监听几个备用端口（`[gateway] backup_ports`，部署模板里是 8889、8890），
每个端口的功能和主端口完全相同。用 `backup_ports` 指定；host 一律沿用主地址的 host（IPv6 保留中括号）：

```rust
let (client, events) = Client::builder("gw.example.com:8888")
    .backup_ports([8889, 8890])
    .trust(TrustAnchor::CaPemFile("ca.pem".into()))
    .account("A0010000001".parse()?)
    .password("secret")
    .connect()
    .await?;
```

| 设置 | 默认 | 含义 |
|---|---|---|
| `ConnectOptions::backup_ports` / `.backup_ports(…)` | 无 | 主地址之后依次尝试的端口；最多 4 个（`MAX_BACKUP_PORTS`），不能是 0；与主地址相同或重复的端口只试一次 |
| `ConnectOptions::tcp_connect_timeout` / `.tcp_connect_timeout(…)` | 4 秒 | 有备用端口时，每个地址的 TCP 连接上限；每个地址的 TCP＋TLS 握手仍在 `connect_timeout`（10 秒）之内 |

- **一次尝试涵盖所有地址。** 每次连接尝试（首次登录，以及每次重连）依次试主地址与各备用端口，直到某个地址完成
  TLS 握手为止。只有所有地址都失败，才走重连退避；`Event::Reconnecting` 每次尝试只发一次。各地址的失败写成
  log：`client.dial: target.failed idx= addr= phase=dns|tcp|tls err=…`。
- **换下一个端口**：TCP 被拒、不可达或超时；TLS 握手中被关闭、重置或超时。**立即结束这次尝试**：host
  解析失败（`ClientError::Io`，之后照常重试；所有端口同一个 host），以及证书验证失败（`ClientError::Tls`，
  不重试；所有端口同一张证书，而且每试一次都会在 gateway 上记一次失败）。**永远不换端口**：TLS 握手之后的
  任何情况。服务器已响应登录（接受或拒绝），或登录在响应前被切断，都在同一个端口照现有规则处理。
- **失败时回报的错误**：提前结束这次尝试的那个失败；否则依尝试顺序第一个可重试的错误；都不可重试就是第一个
  错误。`ClientError` 与 `Event` 和没有备用端口时相同。
- **起点，不回切。** 首次登录从主地址开始；重连从上次登录成功的端口开始（只存在内存里）。不会后台探测其他
  端口，也不会主动从可用的备用端口回到主地址；新的 client（或关闭后重新登录）才回到主地址。
- **目前连在哪里。** `Client::connected_addr()`（以及 `BlockingClient::connected_addr()`）返回目前连接的
  `TargetInfo { index, addr }`（0 是主地址，1 是第一个备用端口……），未登录时是 `None`。
  `client.session: logged_in` 的 log 以 `addr=`、`target=` 记下它。
- **设置层。** 函数库默认不带备用端口，所以用临时端口启动 gateway 的测试，不会意外连到正好在 8889 运行的
  gateway。读取 `KUNLUN_GATEWAY_BACKUP_PORTS` 这类设置的应用程序，用
  `kunlun_client::parse_backup_ports(Option<&str>)` 解析：没写或空值得到 `DEFAULT_BACKUP_PORTS`
  （`[8889, 8890]`），`none`（不分大小写）表示不用备用，逗号分隔的清单则得到其中的端口；它同时返回跳过的项目
  （不是端口、重复、超过第 4 个）的说明，没有任何可用项目时改用默认值。`check_backup_ports` 以
  `ConnectOptions::validate` 的规则检查一组端口。
- **gateway 的其他客户端。** `TlsDialer::to_targets(addr, &backup_ports, &trust, DialTimeouts)` 是其他协议共用的
  同一个拨号器；管理 SDK 与下面的更新 client 都用它。

## Positions and PnL

Five query kinds are answered by the position service instead of the account service, with
the figures at the time of the query (ask again for fresh ones; late fills and new prices change
them):

| `QueryKind` | Result field | Rows |
|---|---|---|
| `Positions` | `positions: Vec<PositionSnapshot>` | one per symbol and trade class: quantity now and at the start of the day, open lots, cost and average cost including fee and tax, average price, mark and its source, previous close, PnL figures |
| `PositionsIntraday` | `positions`，以及同顺序的 `intraday: Vec<Option<IntradayFigures>>` | 持仓，加上当日成交以先进先出互相配对的结果：当日回转（股数、买入与卖出金额）与单边的未配对部分（带正负号的股数与金额）；旧版服务器按 `Positions` 回答，`intraday` 为空 |
| `PositionsCosts` | `positions`、`intraday`，以及同顺序的 `rounds: Vec<Option<RoundCosts>>` | 与 `PositionsIntraday` 相同的持仓，各带本轮（持仓上次离开 0 以来）：起算日（`since_day`，0 表示上线前持仓）、本轮平仓成本（`lc`：平仓成交金额扣除平仓费税（空仓则加上）÷ 平仓数量，另有 `lc_qty`、`lc_amt`、`lc_fee`、`lc_tax`），以及当日结束的上一轮（`ended_lc`、`ended_qty`）；既无进行中的一轮、当日也没有结束的一轮时为 `None`；建仓成本即 `avg_cost`；旧版服务器按 `Positions` 回答，`intraday` 与 `rounds` 为空 |
| `PositionsDrawdown` | `positions`、`intraday`、`rounds`，以及同顺序的 `drawdowns: Vec<DrawdownTrack>` | 与 `PositionsCosts` 相同的持仓，各带回撤：本轮的回撤窗口（起算日 `since_day`、本轮开始时的至今盈亏 `base`、截至上一个收盘、窗口内最高的至今盈亏 `peak`，与自高点的最大回落 `mdd`，含每日最低价或最高价以及今日至今的最低价或最高价）以及当日结束的一轮（`ended`：其最大回撤与本轮盈亏）；持有中但没有窗口的持仓从下一个收盘起算；旧版服务器按 `Positions` 回答，`intraday`、`rounds` 与 `drawdowns` 为空 |
| `AccountPnl` | `pnl: Vec<PnlSnapshot>` | one per (market, currency): the account's PnL figures |
| `AccountPnlDrawdown` | `pnl`，以及同顺序的 `pnl_drawdowns: Vec<Option<DrawdownWindow>>` | 与 `AccountPnl` 相同的行，各带账户自第一个收盘起算的回撤窗口（`peak` 截至上一个收盘，`mdd` 含旗下持仓每日最低价或最高价的不利值与今日至今的不利值；之前为 `None`）；旧版服务器按 `AccountPnl` 回答，`pnl_drawdowns` 为空 |
| `OrderPnls(order_id)` | `order_pnls: Vec<OrderPnlSnapshot>` | `0`: per position the carry row (`order_id` 0, lots of earlier days) and every order of the day; otherwise that order only (status `5006` when it is not one of today's) |
| `Targets` | `targets: Vec<TargetSnapshot>` | one per symbol with a position or an active target: the target (see [Targets](#targets)) and the day's buy and sell totals |
| `AccountCash` | `cash: Vec<CashSnapshot>` | one per currency: allocations and recalls, cash moved by A-share fills, cash, held by open buy orders, held as FX margin, recallable |

```rust
use kunlun_client::QueryKind;

let r = client.query(QueryKind::AccountPnl).await?;
for row in &r.pnl {
    println!("{} {}: day_net={} realized={} unrealized={}", row.market.as_str(), row.ccy, row.figures.day_net, row.figures.realized, row.figures.unrealized);
}
```

- Amounts are `Amount` (exact, ten decimal places); prices are `Price`. Nothing is converted
  between currencies, and rows of different currencies are never added up.
- `realized` and `unrealized` already include fee and tax (`realized` counts the fee and tax of
  both the opening and the closing fill, FIFO); `fee` and `tax` are the day's totals and only
  enter `day_net = day_pnl − fee − tax`. `day_pnl = carry + trading` is the gross
  mark-to-market PnL of the day. Do not subtract fee and tax from `realized` again.
- An order's `realized` belongs to the order that closed the lots; its `day_pnl` measures its
  own fills against the mark.
- 回撤以至今盈亏 `S = cum_realized + unrealized` 计算，回答不含当下的点：`track.at(s_now)`／
  `window.at(s_now)` 加上当下的点，`.shown(初始资金)` 给出最大回撤（基点，÷ 该币种的
  `CashSnapshot::transfers`；为 `None` 时不显示百分比）与恢复因子（百分位；最大回撤显示
  0.00% 时为 0），文字用 `bp_pct_text`／`centi_text`。最大回撤另在每天收盘前取不利点：多头
  持仓按当日最低价、空头持仓按当日最高价估值（账户为旗下持仓之和）；回答中的 `mdd` 已含今日
  至今的最低价或最高价。
- While the position service is unavailable the answers carry status `6003`
  (`downstream_unavailable`); orders and the other queries are not affected. A server without
  the position service answers `4004`.

## Targets

The position service keeps at most one trading target per A-share symbol of the account: a side
and an amount to trade on one trading day (the current one before the market's close, the next
trading day after it), measured against that day's buy and sell totals. A target ends at the
day rollover.

```rust
use kunlun_client::{ Market, QueryKind, Side, TargetRequest };

let rows = client.query(QueryKind::Targets).await?;
let base_rev = rows.targets.iter().find(|t| t.symbol == "600519").map_or(0, |t| t.rev);
// Buy 600519 for 3,000,000.00 CNY (the amount in fen).
let answer = client.set_target(TargetRequest::set(Market::CnA, "600519", Side::Buy, 300_000_000, base_rev)).await?;
```

- `set_target` waits for the answer, `submit_target` returns the request ID and the answer
  arrives as `Event::QueryResult`. The answer is a `QueryResult` of kind `Targets` with the
  symbol's row after the change. `TargetRequest::clear` clears a target; `with_note` adds a note
  of at most `MAX_TARGET_NOTE_LEN` (64) bytes.
- **Versions.** Every set, clear and expiry raises the symbol's `rev`. `base_rev` is the `rev` of
  the symbol's row as last read, 0 for a symbol without a row. When it is no longer current the
  change is refused with status `5013` (`target_conflict`) and the answer carries the current
  row: show it and decide again. Sending the same change with the same `base_rev` again is
  answered with status 0 and the row, without changing anything twice.
- **Refusals.** `5014` (`target_rejected`) when the market, the amount or the number of targets
  is beyond the server's limits; `4004` when targets are not served (kind `Targets` is then
  answered with `4004` too); `6000`, `6001`, `6003` while the position service is busy or
  unavailable; `2206` for another account. A target change counts against the account's order
  rate limit (`6001` when exceeded). A malformed change fails locally with `ClientError::Wire`.
- **Progress.** The row's `day_buy_amt` and `day_sell_amt` are the notional of the fills of
  `legs_day` (0, with zero totals, while the target day has not begun). Signed by the target's
  side (bought − sold for a buy target) and divided by `amount` they give the share of the
  target done.

## Risk plan

The account service checks every new order against the account's risk settings of the risk
day: a trading limit per currency (shared by the markets whose orders use that currency) and the
lowest and highest position allowed per symbol (the inventory levels). A manager sets them in the
manager-app, and they stay in force from day to day until changed or reset; every risk day
starts from its baseline (the cash and positions at its start).

```rust
use kunlun_client::{ Lang, Market, RiskRefusal };

let answer = client.risk_plan().await?; // query kind 10
if let Some(plan) = &answer.risk_plan {
    for pool in &plan.pools {
        println!("{} limit={} used={} remaining={}", pool.ccy, pool.limit, pool.used, pool.remaining);
    }
    if let Some(s) = plan.symbol(Market::CnA, "600519") {
        println!("600519 may buy {} and sell {}", s.buyable(), s.can_sell());
    }
}
// An order refused by the risk engine (the code and text of its OrderStatus or Reject).
if let Some(r) = RiskRefusal::parse(5016, "risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000") {
    println!("{}", r.describe(Lang::ZhCn)); // 超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股
}
```

- **Reading.** `QueryKind::RiskPlan` (`client.risk_plan()`, or `submit_query` and
  `Event::QueryResult`) fills `risk_plan: Option<RiskPlan>`: the header (risk day, whether its
  baseline is in place, settings version), one `RiskPlanMarket` per market the server's
  configuration lists (mode `off`, `shadow` or `enforce`, and whether its orders are accepted
  now; `plan.market(m)`, `None` for a market not listed, which is off), one `RiskPlanPool` per
  currency (baseline, adjustments, the limit as given and as an amount, used, remaining, the
  tracked markets that use it) and one `RiskPlanSymbol` per symbol of a tracked market (mode,
  baseline position, the levels as given and as quantities, position now, working buys and
  sells, what the market lets the account sell). `buyable()` and `can_sell()` say how much more
  may be bought or sold; a level given as 0 sets none on its side (`lower_bounded()`,
  `upper_bounded()` are then false, and the quantity is `i64::MIN`, 0 for A-shares, or
  `i64::MAX`, so `buyable()`/`can_sell()` saturate). An answer without market items leaves `markets` empty; a market's mode
  is then that of its symbol rows. A server without risk control answers `4004` and no plan.
- **Changes.** After a manager changed the settings or a new risk day started, every session of
  the account gets notification kind 6 (`RISK_CHANGED_KIND`, text
  `risk plan changed day=2026-11-10 version=8`); `is_risk_changed` and `risk_changed` recognise
  it. Read the plan again; the notification is not meant to be shown.
- **Refusals.** `5015` above the day's limit, `5016` above the upper level, `5017` below the
  lower level, `5018` not sellable (A-shares T+1), `5019` a market order the market's rules do
  not take; `6000` while the risk engine waits for the day's baseline (try again shortly).
  `RiskRefusal::parse(code, text)` reads the figures from the English text (also after the
  `release: ` of an order of the off-hours queue) and `describe(lang)` gives the sentence to
  show.

## 任务

经理人在 manager-app 为基金的账户建立任务：一个代码，一到三个目标（数量、市值、均价，各为不低于或不高于某个值），以及一个期限（上海时间的日期，含当天）。kunlun-system 每天上海时间 08:00 以前一个收盘的持仓判定每个指派：所有目标都达到为 `achieved`（达成），过了期限仍未全部达到为 `missed`（未达成）；两者在经理人修改目标或期限之前不再改变。账户只能读取任务。

```rust
use kunlun_client::{ task_changed, tasks_cover_change, tasks_not_available, Describe, Event, Holding, Lang };

let answer = client.tasks().await?; // 查询 kind 11
match answer.tasks.as_deref() {
    Some(tasks) => {
        for t in &tasks.entries {
            // 以即时持仓计算目标目前的状况。
            let now = t.live_checks(&Holding::live(qty, mark, avg_cost));
            println!("{} {} {} 期限 {} 目前已达标: {}", t.task_id, t.symbol, t.status.describe(Lang::ZhCn), t.deadline, now.all_met());
        }
    }
    None if tasks_not_available(&answer) => println!("服务器未提供任务功能"), // 状态 4004
    None => println!("没有回答（状态 {}）", answer.status),
}
// 通知 kind 7：重新读取任务。
if let Event::Notification(n) = &event {
    if let Some(changed) = task_changed(n) {
        let again = client.tasks().await?;
        let current = again.tasks.as_deref().is_some_and(|t| tasks_cover_change(t, &changed));
    }
}
```

- **读取。** `QueryKind::Tasks`（`client.tasks()`，或 `submit_query` 加 `Event::QueryResult`）填入 `tasks: Option<Box<Tasks>>`：`TasksHeader`（账户服务已套用的 `trading` 视图的 generation 与发布时间、最新的判定日）以及账户每个任务一个 `TaskEntry`：目前版本 `rev` 及其目标（`TaskGoals`）与期限、期限当天或之前的最后交易日、该版本改了什么（`changed`、`substantive`）、实质修改之前的目标与期限（`prev`）、指派的 `TaskStatus` 及其所属版本、从哪一天之后开始判定（`judged_from`）、建立者、说明，以及最新一次每日判定（`last_eval`：前一个收盘的数字，以及每个目标的差额与是否达到）。`TaskEntry::live_checks(&Holding::live(qty, mark, avg_cost))` 给出每个目标目前的状况。没有任务的账户只收到表头。服务器未提供任务功能时回答 `4004` 且没有任务（`tasks_not_available`）：应显示任务功能不可用，而不是没有任务。
- **变化。** 账户的任务有变化（新任务、新版本、状态改变、新的每日判定、任务移除）时，账户的每个连接都会收到通知 kind 7（`TASK_CHANGED_KIND`，文字 `tasks changed generation=1234 ids=12,15`）；`is_task_changed` 与 `task_changed` 用来识别。收到后重新读取任务；这个通知不用显示给用户。`tasks_cover_change(&tasks, &changed)` 判断一份回答是否读自通知所说的视图或更新的视图。
- **文字。** `TaskStatus`、`GoalKind`、`GoalCmp`、`TaskField` 实现 `Describe`（`进行中` / `达成` / `未达成`、`数量` / `市值` / `均价`、`≥` / `≤`、`期限` 等）。

## Market data

The gateway serves the latest 5-minute bar of China A-share symbols (gateway `[market]`). A
subscription belongs to the connection: the gateway ends it when the connection closes, so there is
nothing to unsubscribe at logout.

| Call | Effect |
|---|---|
| `subscribe_market(&[MarketItem])` | adds the symbols to the desired set and subscribes them (at most `MAX_MARKET_ITEMS` = 50 per call) |
| `unsubscribe_market(&[MarketItem])` | removes them; a symbol the connection did not have comes back as `not_subscribed` |
| `unsubscribe_market_all()` | empties the desired set |
| `replace_market_subscriptions(&[MarketItem])` | makes the symbols the whole desired set and the connection's whole subscription |
| `market_subscriptions()` | the desired set: what this client asked for, accepted or not |
| `market_active()` | the connection's set as the gateway last confirmed it |

```rust
use kunlun_client::{ Event, Market, MarketItem };

let id = client.subscribe_market(&[MarketItem::new(Market::CnA, "600519")])?;
while let Some(ev) = events.recv().await {
    match ev {
        Event::SubscribeResult(r) if r.request_id == id => println!("active={:?} rejected={:?}", r.active, r.rejected),
        Event::MarketData(d) => println!("{} {} close={} final={} state={}", d.symbol, d.bar_end_us, d.close, d.is_final, d.state),
        Event::MarketNotice(n) => println!("notice kind={} market={:?} text={}", n.kind, n.market, n.text),
        _ => {}
    }
}
```

- Every call returns its request ID; the answer is one `Event::SubscribeResult`, followed by the
  current value of each accepted symbol as `Event::MarketData`. Only symbols in the desired set are
  delivered.
- After every login (a reconnect included, after the backfill) the SDK sends the whole desired set:
  one replacing subscribe for the first 50 symbols and plain subscribes for the rest. The answers
  arrive as `SubscribeResult` events like any other.
- Only A-shares with six-digit symbols are served, at most 20 per connection by default; refused
  items are listed in `rejected` with a `MarketRejectReason`. A gateway without market data answers
  `4004`, which arrives as a `SubscribeResult` with `status` 4004 right after the `Reject` event.
- A value is current until `fresh_until_us`; `state` is a `MarketState` code (open, lunch break,
  closed, non-trading day, source degraded). The gateway keeps only the latest value per symbol for
  a slow reader.

## Bar pages

The gateway reads pages of 5-minute bars from the data service (gateway `[bars]`). Times on the wire
are UTC microseconds on whole minutes; a range holds the bars lying wholly inside it (09:30–10:00
Shanghai time: the bars ending 09:35 … 10:00).

```rust
use kunlun_client::{ BarsRequest, DEFAULT_MAX_BAR_PAGES };

let req = BarsRequest::cna_5m_local("600519", "2026-11-02 09:30", "2026-11-02 15:00")?;
let all = client.bars_all(&req, DEFAULT_MAX_BAR_PAGES, None, |page| println!("page of {}", page.bars.len())).await?;
println!("{} bars, end {:?}, result {:?}", all.bars.len(), all.end, all.bars_result());
```

- `BarsRequest::cna_5m(symbol, from_us, to_us)` takes UTC microseconds, `cna_5m_local` Shanghai time
  (`YYYY-MM-DD HH:MM`); `with_limit`, `with_cursor`, `with_forming` (also the bar still forming) and
  `with_period` (only 300 exists) adjust it.
- `bars(&req)` asks for one page and waits; `submit_bars(&req)` returns the request ID and the page
  arrives as `Event::BarsResult`; `bars_all(&req, max_pages, cancel, on_page)` follows the cursor
  page by page until `has_more` is 0 and returns a `BarsCollection` whose `end` says why it stopped
  (`Complete`, `Failed`, `Cancelled`, `PageLimit`). A `rate_limited` page is asked for again after
  500 ms, up to 20 times in a row. `DEFAULT_MAX_BAR_PAGES` (200) bounds a read of about 100,000 bars.
- Every way of not getting bars is a `BarsResult` in `BarsPage::result`: `ok` (an empty page is a
  range without bars), `unknown_symbol`, `unsupported_period`, `invalid_range`, `unavailable`,
  `rate_limited`. A request the gateway rejects (for example `4004` from a gateway without bar
  pages, `2205` before the login answer) ends at once as `unavailable` with the code in
  `BarsPage::reject_code`.
- `market_local_to_utc`, `utc_to_market_local`, `parse_market_time` and `format_market_time`
  convert between UTC microseconds and the market's time (`Asia/Shanghai` for A-shares).

## 商品档

kunlun-quote 每个交易日开盘前建立 A 股商品档：每只上市股票一行，含交易所、板块、简称（`*ST`、`C`、`-U` 与全角字符按交易所原样）、交易状态、标记、基准价（前收盘；除权除息日为除权除息参考价）、涨跌停价与委托数量规则。网关分页提供（网关 `[instruments]`）；同一天可能有多个版本（`preopen` 盘前版，开盘集合竞价开始后的 `confirmed` 确认版，或 `manual` 手动更新）。

```rust
use kunlun_client::{ instruments_notice, shanghai_day_number, Describe, Event, Lang, Market, TodayStatus, DEFAULT_MAX_INSTRUMENT_PAGES };

let set = client.instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, None, |_| {}).await?;
if set.is_complete() {
    println!("{} 行，{} 第 {} 版", set.len(), set.trading_day, set.rev);
    println!("{}", set.label("600519")); // 贵州茅台 (600519)；商品档中没有名称时只显示代码
}
let today = shanghai_day_number(chrono::Utc::now().timestamp_micros());
match set.today_status(today) {
    TodayStatus::Ready => {}
    TodayStatus::NotStarted | TodayStatus::Pending => println!("{}", TodayStatus::Pending.describe(Lang::ZhCn)), // 今日未更新；2 分钟后再问
    other => println!("{other:?}"),
}
let show_limits = set.prices_current(today); // 交易日手上仍是昨天的商品档时为 false
if let Event::MarketNotice(n) = &event {
    if let Some(head) = instruments_notice(n) {
        // 发布了新版本：(day, rev) 与手上的不同时重新读取。
        println!("新商品档 {} 第 {} 版", head.trading_day, head.rev);
    }
}
```

- **一页。** `instruments_page(&InstrumentsRequest)` 请求一页并等待；`InstrumentsRequest::cna()` 搭配 `with_day`（0：最新的就绪日）、`with_rev`（第一页的版本）、`with_cursor`、`with_limit`（0：由服务器决定；一页一定放得进一个帧）。`instruments_head(market)` 只请求第一页的一行：最新就绪日的 `trading_day`、`rev`、`phase`、`total`，以及最新一天与其状态（`latest_day`、`latest_status`）。与手上的 `(trading_day, rev)` 比较后再决定是否重新读取。
- **整份。** `instruments_all(market, trading_day, max_pages, cancel, on_page)` 把一天的商品档读入 `InstrumentSet`（按代码排序；`get`、`name`、`label`、`with_prefix`、`price`），每页都固定在第一页的版本。某页回答 `changed`（期间发布了新版本），或读完的行数与该版本的 `total` 不同时，从第一页重新读取一次；`rate_limited` 的页在 500 毫秒后重问。`end` 说明停止的原因（`Complete`、`Failed`、`Cancelled`、`PageLimit`）；只在 `is_complete()` 时使用。每行的 `industry`（产业）在服务器不知道或不传送时为 `None`。
- **结果。** 拿不到行的原因都是 `InstrumentsResult`：`ok`、`unavailable`（服务器没有可读的商品档）、`not_found`（没有符合的就绪日；`latest_*` 仍说明最新一天的状态）、`changed`、`invalid`、`rate_limited`。被网关拒绝的请求立即以 `unavailable` 结束，拒绝码在 `reject_code`；`4004` 表示服务器未提供商品档（`not_served()`）：只显示代码。
- **今天的商品档好了没。** `today_status(latest_day, latest_status, today)`，`today` 为上海日期（`shanghai_day_number`）：`Ready`；`NotStarted`（服务器今天还没开始）与 `Pending`（更新中）：沿用最新的就绪日并再问（每 2 分钟，到 15:00）；`Failed`：沿用，不再自动重试；`NonTrading`：最新的就绪日就是有效的。交易日手上的商品档不是今天的时候，名称、板块、标记仍有效，基准价与涨跌停则无效（`prices_current(today)` 为 false）。
- **新版本。** 每次发布后，每个已登录的连接都会收到行情通知 `InstrumentsUpdated`（kind 6，文字 `instruments day=20261112 rev=2 phase=confirmed rows=5310`）；`is_instruments_updated` 与 `instruments_notice` 用来识别。
- **文字。** `instrument_label(symbol, name)` 与 `InstrumentSet::label` 给出 `名称 (代码)`；`i18n::instrument_flag_labels` 给出标记的短标签（`ST`、`*ST`、`新股`、`除息`、`无涨跌幅限制` 等）；`Board`、`InstrumentStatus`、`LimitSource`、`DayStatus`、`InstrumentPhase`、`InstrumentsResult`、`TodayStatus` 实现 `Describe`（`上证主板`、`停牌`、`盘前计算`、`今日未更新` 等）；`i18n::describe_instruments_outcome(result, reject_code, lang)` 说明一页为何没有行（4004 为 `服务器未提供商品档`）。

## 历史成交

网关（`[fills]`）提供登录账户自己在某个 A 股代码、某段时间内的成交，按时间先后排列，即
kunlun-position 记账的成交：ExecID、委托号、方向、交易类别、股数、价格和时间。只限本连接的账户：
请求其他账户会被以 2206 拒绝。

```rust
use kunlun_client::{ FillsRequest, DEFAULT_MAX_FILL_PAGES };

let history = client.fills_all("600519", from_us, to_us, DEFAULT_MAX_FILL_PAGES).await?;
if history.not_served() {
    // 服务器未提供历史成交（4004）：只用成交回报。
}
for f in &history.items {
    println!("{} {:?} {} @ {} at {}", f.exec_id, f.side, f.qty, f.price, f.transact_us);
}
let page = client.fills_page(&FillsRequest::cna("600519", from_us, to_us)).await?; // 一页
```

- `fills_page(&FillsRequest)` 请求一页并等待；`has_more` 时用该页的 `next_cursor` 请求下一页。
  非 `ok` 的页说明原因（`invalid`：不是 A 股代码、时间范围或游标不合法；`unavailable`；
  `rate_limited`）；被拒绝的请求立即以 `unavailable` 和拒绝码结束（4004 时 `not_served()`）。
- `fills_all(symbol, from_us, to_us, max_pages)` 把整段时间读进 `FillHistory`（`items`；`end`：
  `Complete`、带结果和拒绝码的 `Failed`，或 `PageLimit`）；`rate_limited` 的页 300 ms 后重问。
  最近几秒的成交可能还不在历史里：历史和 `ExecReport` 的成交用 `exec_id` 区分。
- `BlockingClient::fills_page` 和 `fills_all` 会阻塞调用线程；请在工作线程调用。

## The `blocking` feature

```toml
kunlun-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0", features = ["blocking"] }
```

`BlockingClient` (or `ClientBuilder::connect_blocking`) runs the connection on its own runtime
thread for programs without an async runtime, such as GUI event loops. Sends stay synchronous
and non-blocking, queries return their request ID and answer as `Event::QueryResult`, and
events arrive on a `std::sync::mpsc::Receiver`. The market-data calls are the same as on
`Client`; `bars` returns the request ID and answers as `Event::BarsResult`, while `bars_all`,
`instruments_page`, `instruments_head` and `instruments_all` block the calling thread (run them
on a worker thread; `bars_all` and `instruments_all` stop with a cancel flag). An optional waker is
called after each event, for example to request a repaint. Do not call it from inside an async
runtime.

## The `update` feature

```toml
kunlun-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0", features = ["update"] }
```

`kunlun_client::update` is a blocking client of the trading App's update protocol
([`docs/protocols/update-v1.md`](../../../docs/protocols/update-v1.md)): a connection of its own,
without a login, whose first frame is the update hello (`0x03`); the gateway relays it to
kunlun-system's client-update listener (K29).

```rust
use std::sync::atomic::AtomicBool;

use kunlun_client::common::client_update::{ verify_manifest, AppVersion, TrustedKeys };
use kunlun_client::common::wire::update::Hello;
use kunlun_client::update::{ check, Endpoint, UpdateConnection, UpdateTimeouts };
use kunlun_client::TrustAnchor;

fn update(keys: &TrustedKeys) -> Result<(), Box<dyn std::error::Error>> {
    let endpoint = Endpoint::Gateway {
        addr: "gw.example.com:8888".into(),
        trust: TrustAnchor::CaPemFile("ca.pem".into()),
        backup_ports: vec![8889, 8890],
    };
    let hello = Hello::new("kunlun-trading-app", "windows", "x86_64-pc-windows-msvc", AppVersion::new(0, 0, 1));
    let answer = check(&endpoint, &hello, UpdateTimeouts::default())?;
    let Some(latest) = answer.latest.filter(|_| answer.update_available) else {
        return Ok(());
    };
    let mut conn = UpdateConnection::open(&endpoint, &hello, UpdateTimeouts::default())?;
    let reply = conn.manifest(latest.version)?;
    let signature = reply.signature.ok_or("the release is not signed")?;
    let manifest = verify_manifest(reply.manifest.as_bytes(), &signature, keys)?.manifest;
    for file in &manifest.files {
        let mut bytes = Vec::new();
        conn.download(latest.version, &file.path, 0, file.size, &mut bytes, |_pos| {}, &AtomicBool::new(false))?;
        // Compare the SHA-256 of `bytes` with file.sha256 before using them.
    }
    conn.close();
    Ok(())
}
```

- `Endpoint::Gateway` is TLS to the gateway, verified with a `TrustAnchor` and reached exactly as
  the trading connection, its `backup_ports` included (an empty list for none; `addr()` is the
  primary address); `Endpoint::Direct` is plain TCP to kunlun-system's listener, which accepts it
  only from a loopback address (tools on the Middle Office host, tests).
- Every call blocks the calling thread on a current-thread runtime the connection owns; do not call
  it from inside an async runtime. `UpdateTimeouts` bounds the connect (TCP plus TLS) and each wait
  for a frame.
- `download` writes each piece as it arrives and checks that the pieces follow each other from the
  requested offset and that the last one ends at `size`, the file's size in the manifest; a piece
  reaching beyond `size` stops it with `SizeExceeded` before anything of it is written. A set cancel
  flag stops it within about 100 ms. To resume, ask again on a new connection from the number of
  bytes already held.
- Errors are `UpdateClientError`. A refusal of the server is `Server(UpdateError)` with its code,
  slug, reason and `retry_after_ms` (for example `6001 downloads_busy`); the connection stays
  usable. Any other failure leaves the connection unusable; `is_connection_lost()` tells the
  failures a download can be resumed after.
- The client never retries. A gateway that predates update connections counts each one against the
  client's address (five within a minute block it for five minutes, trading logins included): check
  once per user action, and resume a download only a few times with growing pauses. Opening a
  connection moves on to the next backup port only while the connection itself fails (as for the
  trading connection); once TLS is up nothing moves on, so a hello closed without an answer is
  `Closed` and one user action still reaches the server once.
- What arrives is only as good as its checks: verify the manifest's signature with your trusted keys
  (`kunlun_client::common::client_update::verify_manifest`) and every file's size and SHA-256.

## Localisation

Everything on the wire stays English. For users, describe codes and values in their language:

```rust
use kunlun_client::{ Describe, Lang, RejectCode, Side };
use kunlun_client::i18n::describe_reject_code;

assert_eq!(RejectCode::LoginFailed.describe(Lang::En), "Login failed: incorrect account or password");
assert_eq!(Side::Buy.describe(Lang::ZhCn), "买入");
let text = describe_reject_code(5009, Lang::ZhCn); // codes as received on the wire
```

`Describe` is implemented for `RejectCode`, `Side`, `OrdType`, `TimeInForce`, `OrdStatus`,
`ExecType`, `Market`, `NotificationKind`, `MarketState`, `MarketNoticeKind`, `MarketRejectReason`,
`BarsResult`, `RiskRefusalKind`, `TaskStatus`, `GoalKind`, `GoalCmp`, `TaskField`, `TaskInvalidReason`,
`InstrumentsResult`, `DayStatus`, `InstrumentPhase`, `TodayStatus`, `Board`, `InstrumentStatus`, `LimitSource`, `ConnState`,
`DisconnectReason`, `ExecSource` and `ClientError`; codes as received on
the wire have `describe_market_state`, `describe_market_notice_kind`,
`describe_market_reject_reason`, `describe_bars_result`, `describe_instruments_result`,
`describe_instruments_outcome` and `describe_task_invalid_reason` next to `describe_reject_code`;
`instrument_flag_labels` gives the short labels of an instrument's flags. `Lang::En` gives English and `Lang::ZhCn` Simplified Chinese; choose the language
from your configuration (`Lang::parse("zh-CN")`). The SDK never reads the operating system's locale.

## Examples

Every example reads its connection settings from options or environment variables and prints
a usage message when one is missing:

| Option | Variable | Meaning |
|---|---|---|
| `--addr` | `KUNLUN_GATEWAY_ADDR` | gateway address, `host:port`; the host must be in the gateway certificate |
| `--backup-ports` | `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the gateway on the host of the address, comma-separated; `none` for none (default `8889,8890`) |
| `--ca` | `KUNLUN_TLS_CA` | the gateway's `ca.pem` |
| `--account` | `KUNLUN_ACCOUNT` | account, for example `A0010000001` |
| | `KUNLUN_PASSWORD` | password (environment only) |

```bash
export KUNLUN_PASSWORD=...
cargo run -p kunlun-client --example 01_login -- --addr 127.0.0.1:8888 --ca ca.pem --account A0010000001
```

| Example | Shows |
|---|---|
| `01_login` | TLS login, session ID, heartbeat round trip, login failure codes |
| `02_reports` | today's reports by query, live reports, FIX dialect fields, `reply_seq` |
| `03_events` | connection lifecycle events and server notifications |
| `04_new_order` | FX (`EURUSD`) and A-share (`600519`) limit and market orders and their outcome |
| `05_cancel_replace` | price and quantity replaces, cancels, 35=9 cancel rejects, reject codes |
| `06_query_orders` | `Query{Orders}` and `Query{Order}`, awaited and event-driven |
| `07_errors_i18n` | `ClientError`, reject codes, retryability, English and Simplified Chinese descriptions |
| `08_reconnect_gapfill` | reconnect policy, backfill, flagged duplicates |
| `09_template` | a self-contained starting point for a real program |
| `10_positions_pnl` | positions with their established and liquidation cost, account PnL per market and currency, order PnL |
| `11_market_data` | A-share market-data subscription: answers, latest bars, notices, re-subscription after a reconnect |
| `12_bars` | 5-minute bars of a range in Shanghai time, page by page with `bars_all`; the result kinds |
| `13_targets` | cash per currency, targets with their versions, day totals and progress; set a buy target, read it again, clear it |
| `14_fills` | the logged-in account's fill history of one symbol over a range in Shanghai time, page by page with `fills_page` and its cursor; the result kinds and 4004 |

Examples 01 to 08 and 10 to 13 share the settings helper in `examples/support/`; copy it along when you
reuse one of them. `09_template` has no such dependency. Examples 04, 05 and 07 place orders;
example 13 sets and clears a target.
