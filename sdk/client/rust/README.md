**English** | [简体中文](README.zh-CN.md)

# kunlun-client

Rust client SDK for the Kunlun trading gateway, the one Kunlun Trading Terminal
(`kunlun-trading-app`) and `kunlun-cli` are built on.

The SDK connects to the gateway over TLS, logs in with an account and a password, sends
orders, cancels, replaces and queries, subscribes to A-share market data, reads pages of
5-minute bars and the daily instrument master, and delivers everything the server sends as
typed events. It also does the work the protocol leaves to clients:

- **Heartbeats**: sent when the line is quiet (every 15 s by default); no downstream traffic
  for twice the interval counts as a disconnect.
- **Automatic reconnect**: exponential backoff with jitter, kept well below the gateway's
  per-IP limits; a login rejection that cannot succeed on retry stops it.
- **Backup ports**: when the gateway address cannot be connected to, the SDK tries the gateway's
  backup ports on the same host, in order (see [Backup ports](#backup-ports)).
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

## Disclaimer

Kunlun is a simulated trading system for learning, research and simulation: its matching engines
are simulators, and orders sent through this SDK reach no real broker or exchange. Nothing it
returns is investment advice, and prices, bars and PnL may be delayed, wrong or incomplete. The SDK
is provided "as is" under the MIT License; it must not be used to manage other people's money or to
run a regulated business. Kunlun is not affiliated with any exchange, data provider or financial
institution. The full text is in [DISCLAIMER.md](../../../DISCLAIMER.md).

## Install

The SDK is not published on crates.io. Use it as a git dependency on a release tag of this repository
(`v0.1.0` is the first; pick the newest from the repository's releases):

```toml
[dependencies]
kunlun-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

- Minimum supported Rust version: **1.94**.
- Cargo finds the crate inside the repository by its name and resolves its dependencies from
  the kunlun workspace; nothing else needs to be installed. TLS uses rustls with the ring
  backend: no OpenSSL, and the operating system's trust store is never read.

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

## Backup ports

A gateway can listen on backup ports beside its address (`[gateway] backup_ports`, 8889 and 8890
in the deployment templates), each serving exactly as the primary port does. Name them with
`backup_ports`; the host is always the host of the address (an IPv6 host keeps its brackets):

```rust
let (client, events) = Client::builder("gw.example.com:8888")
    .backup_ports([8889, 8890])
    .trust(TrustAnchor::CaPemFile("ca.pem".into()))
    .account("A0010000001".parse()?)
    .password("secret")
    .connect()
    .await?;
```

| Setting | Default | Meaning |
|---|---|---|
| `ConnectOptions::backup_ports` / `.backup_ports(…)` | none | ports tried after the address, in order; at most 4 (`MAX_BACKUP_PORTS`), none of them 0; a port equal to the address's, or listed twice, is tried once |
| `ConnectOptions::tcp_connect_timeout` / `.tcp_connect_timeout(…)` | 4 s | TCP connect of one address when there are backup ports; TCP connect plus TLS handshake of each address stay within `connect_timeout` (10 s) |

- **One attempt, every address.** A connection attempt (the first login's, and each reconnect
  attempt) tries the address, then each backup port, until one completes the TLS handshake. The
  reconnect backoff only follows an attempt in which every address failed, and
  `Event::Reconnecting` comes once per attempt; each address's failure is logged as
  `client.dial: target.failed idx= addr= phase=dns|tcp|tls err=…`.
- **What moves on to the next port**: TCP refused, unreachable or timed out; the TLS handshake
  closed, reset or timed out. **What ends the attempt at once**: a host that cannot be resolved
  (`ClientError::Io`, retried later; every port shares the host) and a certificate that cannot be
  verified (`ClientError::Tls`, not retried; every port shares the certificate, and each try would
  count against the client's address at the gateway). **What never moves on**: anything after the
  TLS handshake. A login the server answered (accepted or refused), or cut off before its answer,
  follows the usual rules on the same port.
- **The error of a failed attempt** is the failure that ended it early, else the first retryable
  error in the order tried, else the first error. `ClientError` and `Event` are the same as
  without backup ports.
- **Start and no switching back.** The first login starts at the address; a reconnect starts at
  the port of the last accepted login, kept in memory only. Nothing probes the other ports, and the
  client never leaves a working backup port for the address: a new client (or a new login after a
  close) starts at the address again.
- **Where it is connected.** `Client::connected_addr()` (and `BlockingClient::connected_addr()`)
  returns the `TargetInfo { index, addr }` of the current connection (0 for the address, 1 for the
  first backup port, …), `None` while not logged in. The log line `client.session: logged_in`
  names it with `addr=` and `target=`.
- **Configuration layers.** The library default is no backup ports, so tests that start a gateway
  on a temporary port never reach a gateway that happens to run on 8889. An application that reads
  a setting such as `KUNLUN_GATEWAY_BACKUP_PORTS` turns it into ports with
  `kunlun_client::parse_backup_ports(Option<&str>)`: unset or blank gives `DEFAULT_BACKUP_PORTS`
  (`[8889, 8890]`), `none` (any case) gives none, and a comma-separated list gives its ports; it
  also returns notes on the items it skipped (not a port, repeated, beyond the fourth), and falls
  back to the defaults when no item is usable. `check_backup_ports` checks a list the way
  `ConnectOptions::validate` does.
- **Other clients of the gateway.** `TlsDialer::to_targets(addr, &backup_ports, &trust, DialTimeouts)`
  is the same dialer for other protocols; the manager SDK and the update client below use it.

## Positions and PnL

Five query kinds are answered by the position service instead of the account service, with
the figures at the time of the query (ask again for fresh ones; late fills and new prices change
them):

| `QueryKind` | Result field | Rows |
|---|---|---|
| `Positions` | `positions: Vec<PositionSnapshot>` | one per symbol and trade class: quantity now and at the start of the day, open lots, cost and average cost including fee and tax, average price, mark and its source, previous close, PnL figures |
| `PositionsIntraday` | `positions`, and `intraday: Vec<Option<IntradayFigures>>` in the same order | the positions, each with the day's fills matched against each other first in, first out: the round trips (shares, buy and sell notionals) and the one-sided rest (signed shares and notional); a server that predates it answers like `Positions` and leaves `intraday` empty |
| `PositionsCosts` | `positions`, `intraday`, and `rounds: Vec<Option<RoundCosts>>` in the same order | the positions as `PositionsIntraday` gives them, each with its round, the position since it last left zero: the day it started (`since_day`, 0 for a position held before tracking started), the liquidation cost of its closes (`lc`: their notional net of their fee and tax for a long round, plus them for a short one, ÷ the quantity closed; with `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`), and the last round that ended on the day (`ended_lc`, `ended_qty`); `None` without a running round or one that ended on the day; the established cost is `avg_cost`; a server that predates it answers like `Positions` and leaves `intraday` and `rounds` empty |
| `PositionsDrawdown` | `positions`, `intraday`, `rounds`, and `drawdowns: Vec<DrawdownTrack>` in the same order | the positions as `PositionsCosts` gives them, each with its drawdown: the window of its running round (`since_day`, the P&L to date `base` when the round started, its highest P&L to date `peak` up to the last close and the largest fall from it `mdd`, each day's low or high and today's so far included) and the round that ended on the day (`ended`: its max drawdown and P&L); a held position without a window is measured from its next close; a server that predates it answers like `Positions` and leaves `intraday`, `rounds`, and `drawdowns` empty |
| `AccountPnl` | `pnl: Vec<PnlSnapshot>` | one per (market, currency): the account's PnL figures |
| `AccountPnlDrawdown` | `pnl`, and `pnl_drawdowns: Vec<Option<DrawdownWindow>>` in the same order | the rows of `AccountPnl`, each with the account's drawdown window since its first close (`peak` up to the last close, `mdd` with each day's low or high of its positions and today's so far; `None` before it); a server that predates it answers like `AccountPnl` and leaves `pnl_drawdowns` empty |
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
- Drawdowns measure the P&L to date `S = cum_realized + unrealized` and come without the point
  of the moment: `track.at(s_now)` / `window.at(s_now)` add it, `.shown(deposits)` gives the max
  drawdown in basis points over the account's deposits (`CashSnapshot::transfers` of the row's
  currency; `None` shows no percentage) and the recovery factor in hundredths (0 when the max
  drawdown rounds to 0.00%), and `bp_pct_text` / `centi_text` their texts. Before each close the
  max drawdown also takes the position at the day's low when long and at its high when short (the
  account: the sum of its positions there); the `mdd` of an answer includes today's low or high
  so far.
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

## Tasks

A manager gives the accounts of a fund tasks (任务) in the manager-app: one symbol, one to three
goals (a quantity, a market value, an average cost, each at least or at most a value) and a
deadline (an Asia/Shanghai date, inclusive). kunlun-system judges every assignment each day at
08:00 Asia/Shanghai on the position at the previous close: every goal met is `achieved`, not
every goal met after the deadline `missed`; both are final until the manager changes the goals
or the deadline. The account only reads its tasks.

```rust
use kunlun_client::{ task_changed, tasks_cover_change, tasks_not_available, Describe, Event, Holding, Lang };

let answer = client.tasks().await?; // query kind 11
match answer.tasks.as_deref() {
    Some(tasks) => {
        for t in &tasks.entries {
            // How the goals stand now, against the live position.
            let now = t.live_checks(&Holding::live(qty, mark, avg_cost));
            println!("{} {} {} deadline {} met now: {}", t.task_id, t.symbol, t.status.describe(Lang::ZhCn), t.deadline, now.all_met());
        }
    }
    None if tasks_not_available(&answer) => println!("tasks are not available"), // status 4004
    None => println!("no answer (status {})", answer.status),
}
// Notification kind 7: read the tasks again.
if let Event::Notification(n) = &event {
    if let Some(changed) = task_changed(n) {
        let again = client.tasks().await?;
        let current = again.tasks.as_deref().is_some_and(|t| tasks_cover_change(t, &changed));
    }
}
```

- **Reading.** `QueryKind::Tasks` (`client.tasks()`, or `submit_query` and `Event::QueryResult`)
  fills `tasks: Option<Box<Tasks>>`: the `TasksHeader` (generation and publication time of the
  `trading` view the account service applied, the newest evaluation day) and one `TaskEntry` per
  task of the account: the current revision `rev` with its goals (`TaskGoals`) and deadline, the
  last trading day on or before it, what the revision changed (`changed`, `substantive`), the
  goals and deadline before a substantive change (`prev`), the assignment's `TaskStatus` and the
  revision it belongs to, the day judging starts after (`judged_from`), the creator, the note, and
  the newest daily judgement (`last_eval`: the figures at the previous close and each goal's
  difference and whether it was met). `TaskEntry::live_checks(&Holding::live(qty, mark,
  avg_cost))` says how each goal stands now. An account without tasks gets the header alone. A
  server that does not serve tasks answers `4004` and no tasks (`tasks_not_available`): show that
  tasks are not available, not that there are none.
- **Changes.** When the account's tasks changed (a task added, a new revision, a status, a new
  daily judgement, a task gone), every session of the account gets notification kind 7
  (`TASK_CHANGED_KIND`, text `tasks changed generation=1234 ids=12,15`); `is_task_changed` and
  `task_changed` recognise it. Read the tasks again; the notification is not meant to be shown.
  `tasks_cover_change(&tasks, &changed)` says whether an answer was read from the announced view
  or a later one.
- **Wording.** `TaskStatus`, `GoalKind`, `GoalCmp` and `TaskField` implement `Describe`
  (`进行中` / `达成` / `未达成`, `数量` / `市值` / `均价`, `≥` / `≤`, `期限`, …).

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

## Instrument master

kunlun-quote builds the A-share instrument master (商品档) every trading day before the open:
one row per listed share with its exchange, board, short name (`*ST`, `C`, `-U` and full-width
characters as the exchange gives them), trading status, flags, base price (the previous close; the
ex-rights reference price on an ex-date), price limits and order sizes. The gateway serves it in
pages (gateway `[instruments]`); a day can get several revisions (`preopen`, then `confirmed`
after the opening auction started, or `manual`).

```rust
use kunlun_client::{ instruments_notice, shanghai_day_number, Describe, Event, Lang, Market, TodayStatus, DEFAULT_MAX_INSTRUMENT_PAGES };

let set = client.instruments_all(Market::CnA, 0, DEFAULT_MAX_INSTRUMENT_PAGES, None, |_| {}).await?;
if set.is_complete() {
    println!("{} of {} rev {}", set.len(), set.trading_day, set.rev);
    println!("{}", set.label("600519")); // 贵州茅台 (600519); the code alone when the master has no name
}
let today = shanghai_day_number(chrono::Utc::now().timestamp_micros());
match set.today_status(today) {
    TodayStatus::Ready => {}
    TodayStatus::NotStarted | TodayStatus::Pending => println!("{}", TodayStatus::Pending.describe(Lang::ZhCn)), // 今日未更新; ask again in 2 minutes
    other => println!("{other:?}"),
}
let show_limits = set.prices_current(today); // false while yesterday's master is held on a trading day
if let Event::MarketNotice(n) = &event {
    if let Some(head) = instruments_notice(n) {
        // A new revision was published: read it again when (day, rev) differs from the one held.
        println!("new master {} rev {}", head.trading_day, head.rev);
    }
}
```

- `instruments_page(&InstrumentsRequest)` asks for one page and waits; `InstrumentsRequest::cna()`
  with `with_day` (0: the newest ready day), `with_rev` (the first page's revision),
  `with_cursor` and `with_limit` (0: the server's choice; a page always fits one frame).
  `instruments_head(market)` asks for the first page with one row: the newest ready day's
  `trading_day`, `rev`, `phase`, `total` and the newest stored day with its state (`latest_day`,
  `latest_status`). Compare `(trading_day, rev)` with what you hold before reading the master
  again.
- `instruments_all(market, trading_day, max_pages, cancel, on_page)` reads a whole day into an
  `InstrumentSet` (rows in code order; `get`, `name`, `label`, `with_prefix`, `price`), every page
  held to the first page's revision. A page answered `changed` (a new revision meanwhile), or a
  reading whose row count differs from the revision's `total`, starts again from the first page
  once; `rate_limited` pages are asked for again after 500 ms. `end` says why the reading stopped
  (`Complete`, `Failed`, `Cancelled`, `PageLimit`); use the set only when `is_complete()`. A row's
  `industry` is `None` while the server does not know it, and from a server that does not send
  industries.
- Every way of not getting rows is an `InstrumentsResult`: `ok`, `unavailable` (the server has no
  readable master), `not_found` (no ready day matches; `latest_*` still say how the newest day
  stands), `changed`, `invalid`, `rate_limited`. A request the gateway rejects ends at once as
  `unavailable` with the code in `reject_code`; `4004` means the server does not provide the
  instrument master (`not_served()`): show codes alone.
- **Is today's master ready**: `today_status(latest_day, latest_status, today)` with today's date
  in Shanghai (`shanghai_day_number`): `Ready`; `NotStarted` (the server has not started today)
  and `Pending` (being fetched): keep the newest ready day and ask again (every two minutes until
  15:00); `Failed`: keep it, no automatic retries; `NonTrading`: the newest ready day is the valid
  one. While the master held is not today's on a trading day, names, boards and flags stay valid
  but the base price and the limits do not (`prices_current(today)` is false).
- **New versions**: every logged-in connection gets the market notice `InstrumentsUpdated` (kind
  6, text `instruments day=20261112 rev=2 phase=confirmed rows=5310`) after each publication;
  `is_instruments_updated` and `instruments_notice` recognise it.
- **Text**: `instrument_label(symbol, name)` and `InstrumentSet::label` give `名称 (代码)`;
  `i18n::instrument_flag_labels` the short flag labels (`ST`, `*ST`, `新股`, `除息`,
  `无涨跌幅限制`, …); `Board`, `InstrumentStatus`, `LimitSource`, `DayStatus`, `InstrumentPhase`,
  `InstrumentsResult` and `TodayStatus` implement `Describe` (`上证主板`, `停牌`, `盘前计算`,
  `今日未更新`, …); `i18n::describe_instruments_outcome(result, reject_code, lang)` says why a page
  has no rows (`服务器未提供商品档` for 4004).

## Fill history

The gateway serves the logged-in account's own A-share fills in one symbol over a time range
(gateway `[fills]`), oldest first, as kunlun-position booked them: ExecID, order, side, trade
class, quantity in shares, price and time. Only the session's account: a request for another one
is rejected with 2206.

```rust
use kunlun_client::{ FillsRequest, DEFAULT_MAX_FILL_PAGES };

let history = client.fills_all("600519", from_us, to_us, DEFAULT_MAX_FILL_PAGES).await?;
if history.not_served() {
    // The server has no fill history (4004): fall back to the execution reports.
}
for f in &history.items {
    println!("{} {:?} {} @ {} at {}", f.exec_id, f.side, f.qty, f.price, f.transact_us);
}
let page = client.fills_page(&FillsRequest::cna("600519", from_us, to_us)).await?; // one page
```

- `fills_page(&FillsRequest)` asks for one page and waits; the next page is asked with the page's
  `next_cursor` while `has_more` is set. A page that is not `ok` says why (`invalid`: not an A-share
  code, a malformed range or cursor; `unavailable`; `rate_limited`); a rejected request ends at once
  with `unavailable` and the reject code (`not_served()` for 4004).
- `fills_all(symbol, from_us, to_us, max_pages)` reads the whole range into a `FillHistory`
  (`items`, `end`: `Complete`, `Failed` with the result and reject code, or `PageLimit`);
  `rate_limited` pages are asked for again after 300 ms. A fill of the last seconds may not be in
  the history yet: tell fills of the history and of the `ExecReport`s apart by `exec_id`.
- `BlockingClient::fills_page` and `fills_all` block the calling thread; call them from a worker.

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
