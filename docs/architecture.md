# kunlun Architecture

kunlun is an open-source, streamlined trading platform covering client connectivity, account services, order routing,
simulated matching, execution-report fan-out, and A-share market data. It supports **FX** and **China A-shares (SSE and
SZSE)**. The target deployment serves up to 300 clients on three hosts and supports development and builds on both
Windows and Linux.

Related documents: [deployment](deployment.md), [configuration](configuration.md), [glossary](glossary.md),
[client protocol](protocols/client-v1.md), [FIX execution-report dialect](protocols/fix-dialect.md),
[internal protocols](protocols/internal.md), and [error codes](error-codes.md).

---

## 1. Services and Responsibilities

| Service           | Host | Responsibilities                                                                                                                                                                                                                                                                                | Primary state                                 |
|-------------------|------|-------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|-----------------------------------------------|
| `kunlun-gateway`  | A    | Internet ingress: TLS termination, connection protection (blocklist, connection/rate limits, handshake deadline), and mandatory Login as the first frame. Opens one dispatch connection per client, sends a RelayHeader with client IP, port, and accept time, then relays frames. With `[market]` / `[bars]` / `[instruments]` / `[fills]` it answers the client market-data family itself: per-connection subscriptions to 5-minute bars, aggregated into one subscription at kunlun-quote (K22) and fanned out, bar pages, pages of the daily instrument master and pages of the logged-in account's fill history read from kunlun-data (K23), and the notice of each new instrument master version to every logged-in connection (§4.14) | In-memory market-data subscriptions per connection and the latest value per symbol; nothing persisted |
| `kunlun-dispatch` | B    | Client sessions: password login for Internet clients through gateway; binds each session to a full_account; envelopes upstream orders to account; fans reports and status out by full_account; applies per-account rate limits and disconnects slow consumers. Its logins come from kunlun-system's daily directory (`auth` view, K25) when `[directory]` is on; a session whose account leaves `active` is closed. With `[announcements]` it takes kunlun-system's system announcements on the same connection and sends them to every session (`Notification` kind 8), again at every login while they last | In-memory session table; last-applied directory file |
| `kunlun-account`  | B    | Account service: order-entry gate, order_id allocation, ClOrdID assignment, sharded risk control (with `[risk]`, one engine of `libs/kunlun-risk` per shard checks every order of a tracked market against the account's daily trading limit per currency and inventory levels per symbol, §4.12; without it every order passes), order forwarding, order/report caches, report deduplication, queries (the risk plan, query kind 10, and the account's tasks, query kind 11, included), and per-market order halts. Account statuses, markets, risk settings, and tasks come from kunlun-system's daily directory (`trading` view, K7) when `[directory]` is on; the cash and positions each risk day starts from come from kunlun-system (`risk_baseline`, K7). The off-hours queue's A-share holidays follow kunlun-quote's trading calendar (K30, §4.11) | OrderCache/ReplyCache WALs and audit files; risk engine logs and snapshots per shard; last-applied directory file; cached trading calendar |
| `kunlun-reply`    | B    | Report ingress: validates FIX, writes the FIX log, resolves the account from tags 57 and 1, allocates reply_seq, wraps the report as Ver=11, and forwards it to dispatch; invalid reports go to the dead-letter file                                                                            | FIX log, dead letters, and range records      |
| `kunlun-system`   | B    | Coordination: allocates order_id and reply_seq ranges, controls per-market order halts from schedules or order signals, maintains the order heartbeat, and launches child services (restarting kunlun-data after a crash). Back end of the manager-app (K24, §4.10): users, managers and funds, trading accounts, fund banks with an append-only ledger and transfers to accounts, the daily directory publication to dispatch, account and position, fund PnL from position (K27), the managers' risk settings of every account and the daily risk baseline the account service asks for (§4.12), the funds' tasks with their revisions and the daily 08:00 evaluation of every assignment (§4.13), the read-only status of quote's trading calendar (K31), the daily instrument master read from kunlun-data (K12, `instrument.days`, `instrument.list`, §4.14), audit, and the emergency suspension of accounts while kunlun-data is down. Serves the trading App's update releases from its update root to the gateway's update connections (K29). System announcements (系统公告): created and ended only on its host (`kunlun-system announce` on the loopback administration interface), pushed to dispatch (K25) for every client session and to the manager-app sessions | Range-distribution log; its domain state in memory, persisted through kunlun-data (K28); emergency journal; announcement journal |
| `kunlun-data`     | B    | Data service and the only holder of the shared `kunlun` database's credentials: stores business log events and audit records from K11 and position records from K17 in MySQL or SQLite, deduplicated by (boot_id, seq) or by natural key; spools batches locally while the database is unavailable, replays them afterwards, and purges old rows. Answers the bar pages of the gateway and kunlun-position (K23) by reading kunlun-quote's bar table read-only, and the instrument master queries of the gateway (K23) and kunlun-system (K12) from kunlun-quote's instrument tables (§4.14). Its system store keeps kunlun-system's domain in the database `kunlun_system` (MySQL on a remote primary with a queryable SQLite buffer while it is unreachable, or a local SQLite file): one transaction per write set (K28), paged reads and queries (K12 `system_*`) | Database tables, spool, and dead letters; system store buffer and watermark |
| `kunlun-position` | B    | Positions and PnL: books every fill reply copies to it (K14) into FIFO lots that carry their fee and tax, computes PnL at five levels (total, fund, account, symbol, order) per market and currency, marks with the bars kunlun-quote pushes (K18) or last trades, recovers missed reports from reply's FIX log, exports every figure to kunlun-data (K17), and answers client position queries (K15), the positions also with each day's fills matched against each other first in, first out (round trips and the one-sided rest; query kind 5 with argument 1, exported on the symbol rows), and also with the round of each position and its liquidation cost (query kind 5 with argument 2, exported on the symbol rows). Keeps the max drawdown of every position's round and of every account, fund, and the total (query kind 5 with argument 3, kind 6 with argument 1, exported on every PnL row), each day also at the positions' daily low or high from the bars pushed by kunlun-quote and read from kunlun-data (K23). Keeps the clients' trading targets (one per account, symbol, and target day; `TargetSet` changes and the targets and cash queries over K15), ends them at the rollover, and exports every change (K17); the target day follows kunlun-quote's trading calendar (K18, §4.11). Books the fund-bank transfers of the directory's `funding` view into each account's cash and lots (K26) and answers kunlun-system's PnL, lot and cash queries within a fund scope (K27) | WAL, snapshots, end-of-day exports; cached trading calendar |
| `kunlun-order`    | C    | Order shell: resolves the market, invokes the FX or A-share simulated matching engine, encodes engine output as FIX 4.4 execution reports, journals them, then sends them to reply. The A-share engine fills on complete 5-minute bars it subscribes to at kunlun-quote (K19, §4.8) and takes its holidays from kunlun-quote's trading calendar on the same link (§4.11)                | Current-day journal by market and trading day; cached trading calendar |
| `kunlun-quote`    | C    | Market data: reads A-share 5-minute bars from a ranked chain of sources on a schedule (by default the `file` source, recorded bars that reach no network; with the cargo feature `cn-vendor-sources` and configured endpoints, HTTP K-line sources over K21) for every symbol its subscribers declared (order K19, position K18, gateway K22), and pushes each new or changed bar; subscriptions are stored and last until the subscriber removes them (§4.7). Owns the A-share trading calendar: from the holiday file, or, with its sites configured, by crawling the SSE holiday notices and checking them against the SZSE calendar, and pushes the calendar to order (K19), account (K30), and position (K18) (§4.11). Builds the daily A-share instrument master on trading days (by default from recorded files; with `cn-vendor-sources` and configured endpoints, from vendor list and ex-dividend endpoints over K21) and announces each version to the gateway (K22, §4.14) | Its own store (MySQL database `kunlun_quote`, or SQLite): subscriptions, subscribers, bars, fetch log, trading calendar versions, the newest three ready days of the instrument master; local buffer while MySQL is unreachable |

The workspace also contains these libraries and tools:

| Name                               | Description                                                                                                                                                                                                    |
|------------------------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `kunlun-common`                    | Shared wire protocols, FIX report dialect, market/account models, `RedundantChannel`, and stub interfaces                                                                                                      |
| `kunlun-sim-core`                  | Common simulated matching core: one actor and order book per market, marketable and partial fills, IOC/FOK, delayed fills, cancel/replace, journal replay, DAY expiry at rollover, and reproducible chaos mode; the bar matching of `fill_mode = "quote_bar"` (touch rule, never worse than the limit, per-bar volume pools) |
| `kunlun-sim-fx` / `kunlun-sim-cna` | FX and China A-share `MarketRules`: price precision, board-lot rules, exchange inference, replace support, and price-limit hooks. Both depend only on `kunlun-sim-core`                                        |
| `kunlun-db`                        | Database access shared by kunlun-data and kunlun-quote: configuration, MySQL/SQLite targets and pools, dialect, migrations with a per-owner bookkeeping table, supervision, `db-check` |
| `kunlun-system-schema`             | Schema of `kunlun_system`: `SCHEMA_VERSION`, the table catalog and the write-set rules shared by kunlun-system (without database code) and kunlun-data (with the MySQL and SQLite migrations, feature `db`) |
| `kunlun-risk`                      | Risk engine of kunlun-account (§4.12): the market-independent core (risk day, limit pools per currency, inventory levels, order table, write-ahead log, snapshots, replay), the `MarketRules` of A-shares (`CnaRules`) and FX (`FxRules`), the setting checks and use estimates kunlun-system shares (`Validator`), and the `risk-wal` tool. No threads, no network |
| `kunlun-manager-client`            | Manager SDK (`sdk/manager/rust`): gateway TLS or direct connection to kunlun-system's manager listener, login and resume tokens, typed operations, pushed events, and the write retry queue that keeps a write's `request_id` across retries and reconnects |
| `kunlun-cli`                       | TLS Internet client through gateway, with REPL and script modes, including position and PnL queries, trading targets and cash (`targets`, `target set|clear`, `cash`), the risk plan (`plan`), market-data subscriptions (`md`), and bar pages (`bars`); `kunlun-cli manager` runs manager operations (funds, users, accounts, banks, transfers, ledger, PnL, risk settings, tasks, trading calendar status, the instrument master, store status, audit); `tasks` reads the account's tasks, `instruments` the instrument master (codes only) |
| `kunlun-trading-app`               | Desktop trading App: orders, reports, the left panel's `交易` and `任务` tabs (the order forms, or the account's tasks as read-only cards: the symbol a link into the order form, the note, each goal as a progress bar over `目标`/`今日`/`当前`/`剩余` with percentages of the goal, from the App's own positions, `已达标（待明日 08:00 确认）` when all are met live, the server's last 08:00 judgement and the revision on the status's hover; finished tasks for 7 days under `已结束`, a fixed span of the App whatever the server's `[tasks] show_closed_days`; new and finished tasks also reach `通知`, §4.13), the positions tab (`持仓`: positions with a quantity, their PnL recomputed from the latest 5-minute closes, and the account's funds, market value, equity and PnL, each label and figure header explaining its formula on hover), the plan tab (`计划`: every position held, every symbol with a trading target and every symbol of the risk plan, the risk columns (baseline, levels, what may still be bought and sold) beside the targets with their completion, the target quantity worked out at the previous close `昨收`; `＋目标` sets one for any A-share symbol typed into the dialog's code field), the funds tab (`资金`: the day's trading limit per currency), a `设置` menu at the top of every tab with a table that ticks its columns on and off (kept per account on the computer in `cache/columns.json` next to the App, read at each login), row buttons `计`/`建`/`平` on both tabs (the `目标` dialog sets or clears a symbol's target, the `建仓`/`平仓` windows send a day limit order on the side of the row's direction, so a short row's `建` sells more and its `平` buys it back, and close on `确定`; one dialog and one order window are open at a time), the live price of the order form's A-share symbol, and its 5-minute bar chart; with the daily instrument master (read at login and reconnect, at 08:10, on each notice, held in memory, its codes and names also saved to `cache/instruments.json` next to the App for the first seconds of the next run, §4.14) every `商品` column and title reads `名称 (代码)`, the order form searches codes by prefix or name and hints the previous close and price limits, and the status bar shows the version held |
| `kunlun-chan`                      | AI trading partner (`apps/kunlun-chan`, 昆仑酱): a desktop App built from the trading App's library (chart, order forms, tables, login) around a character. It keeps a view of the account, decides in rounds (schedule, events, signals from the volume profile) and sends its orders through the trading App's own order path. The model is an agent of the Agent Client Protocol (its tools served by a local MCP server) or an OpenAI-compatible API; every text sent to it passes a filter that hides the account, addresses, keys and paths. Working files per account in `accounts/<account>/kunlun-chan/` next to the App |
| `kunlun-manager-app`               | Desktop manager App (`apps/kunlun-manager-app`, Tauri 2 shell around a shadcn-admin window, a Cargo workspace of its own): funds, managers, accounts, banks, transfers, ledger, PnL, risk control (`风控`: daily limits per currency, inventory levels per market, adjustment log), tasks (`任务`: list, create and edit with a preview of the change, detail with each account's live gap and 08:00 verdict, daily progress, revision history), publications, audit, store status, trading calendar, the instrument master (`商品档`: read-only days and rows, `名称 (代码)` labels across the pages, §4.14), and the pending panel of retried writes |
| `kunlun-secret`                    | Generates the `.env` secrets (argon2 password hashes, ClOrdID master key, database password), writes the `.env` template, creates the gateway's private CA and TLS server certificates (`tls-cert`), and creates the trading-App update signing key, signs version directories and verifies them (`update-key`, `sign-update`, `verify-update`) |

## 2. Deployment Topology

```text
            Internet clients (TLS)
                   │ K1 :8888 (backup ports :8889, :8890)
       ┌─── Gateway host ───┐
       │  kunlun-gateway    │
       └─────────┬──────────┘
                 │ K2 :8080 (one TCP connection per client; RelayHeader + frame relay; K22, K23 not drawn)
 ┌───────────────▼──────────────────────── Middle Office host ─────────────────────────────┐
 │  kunlun-dispatch   relay :8080 / report ingress 127.0.0.1:9102 / http 127.0.0.1:7700   │
 │        │ ▲  K4 127.0.0.1:9101 (up: session events, orders, queries, ReplyForward;       │
 │        ▼ │                    down: OrderStatus, QueryResponse, Reject, Notification)   │
 │  kunlun-account    http 127.0.0.1:9100  ── K11 ──► kunlun-data :9110, admin :9111      │
 │        │ K7 127.0.0.1:7777                              ▲ K6b → 127.0.0.1:9102          │
 │  kunlun-system :7777  ◄──── K10 (reply_seq ranges) ── kunlun-reply intake :4880 ◄──┐   │
 │   ranges, halts, order heartbeat,                          │ K14 (report copies)    │   │
 │   launcher (data → position → account → dispatch → reply)  ▼                        │   │
 │  kunlun-position 127.0.0.1:9120 (K14, K15 from dispatch), admin :9121              │   │
 │        └── K17 ──► kunlun-data :9110        reads reply's FIX log (./logs)          │   │
 └────────┬──────────────────────────────────────────────────────────────────────────┼───┘
          │ K5 :9999 (orders, RESEND)   K8 :9999 (Ver=6 heartbeat, same port)         │ K6a (FIX reports)
 ┌────────▼─────────────────────────── Trading Platform host ─────────────────────────┴───┐
 │  kunlun-order :9999   intake → MarketResolver → engines { FX simulation, A-share simulation } │
 │                       → ExecReport → FIX encoding → journal → reply                    │
 │        │ K19 127.0.0.1:9130 (bars of the symbols with resting A-share orders)          │
 │        ▼                                                                               │
 │  kunlun-quote :9130, admin 127.0.0.1:9131  ◄── K18, K30, K31, K22                      │
 │        │ schedule → K21 → bars (rev) → pushes; store: MySQL kunlun_quote or SQLite     │
 │  K18, K30, K31 come from the Middle Office host, K22 from the Gateway host             │
 └────────────────────────────────────────────────────────────────────────────────────────┘
          ▼ K21 (only when configured; the defaults read recorded files): A-share K-line sources (with cn-vendor-sources: Tencent, Eastmoney, Sina over HTTPS; after the close the SSE's own bars over HTTP) and instrument master sources
```

- Expose only port 8888 of the Gateway host, with the gateway's backup ports 8889 and 8890 (`[gateway] backup_ports`, the same service); ports 8080, 7778 and 7780 of the Middle Office host to the Gateway host (K2, K24, K29); port 4880 of the Middle Office host to the Trading Platform host; port 9999 of the Trading Platform host to the Middle Office host; port 9130 of the Trading Platform host to the Middle Office host and the Gateway host (K18, K30, K31, K22); and port 9110 of the Middle Office host to the Gateway host (K23).
  The Trading Platform host also reaches the data sources configured for kunlun-quote (K21: the K-line sources, the instrument master's
  sources, §4.14, the SSE and SZSE sites of the trading calendar, §4.11, and the exchange's 5-minute bars of the
  after-close revision, §4.7; none with the templates, which read recorded files) and, with a MySQL store, the
  database host. No data-source endpoint has a default ([deployment, Data sources](deployment.md#data-sources)).
- Same-host links K4, K6b, K7, K10, K11, K12, K14, K15, K17, K19, K25, K26, K27, and K28, plus admin ports 7700, 7779,
  9100, 9111, 9121, and 9131, bind to loopback only.
- gateway connects to system only to relay manager-app connections (K24, `[manager] system_addr`) and trading-App
  update connections (K29, `[client_update] system_addr`); its configuration also contains the dispatch address
  and, for market data, the quote (`[market] quote_addr`) and data (`[bars] data_addr`) addresses. Not drawn
  above: K22 from gateway to kunlun-quote, K23 from gateway to kunlun-data, the manager path of §4.10, and the
  update path K29.
- reply, order, data, and quote are singletons; order dispatches internally to two market engines.
- Databases on one MySQL instance, each with its own account: `kunlun` and `kunlun_system` belong to kunlun-data,
  the only service of the Gateway host and the Middle Office host that connects to a database (MySQL on another host, or local SQLite files);
  `kunlun_quote` belongs to kunlun-quote (or a local SQLite file on the Trading Platform host). kunlun-system holds no database
  account: it writes its domain through kunlun-data (K28) and reads it back over K12. The only crossing is read-only: kunlun-data's account may read
  `kunlun_quote.quote_cna_bar` to answer bar pages (§4.9) and the instrument tables to answer instrument master
  queries (§4.14). account and dispatch send kunlun-data log events and
  audit records over K11 (dispatch's arrow is omitted above), and kunlun-position sends it positions and PnL over
  K17. Senders on other hosts are optional: data binds `[ingest]` to `0.0.0.0:9110` with `allowed_peers` (the
  gateway's K23 uses the same listener), and they use two connection slots (see [deployment](deployment.md)).
- kunlun-position runs on the Middle Office host with reply and in reply's working directory: it reads reply's FIX log
  (`./logs/{UTC date}/reply-fix.log`) to recover reports whose copy it missed.
- kunlun-quote runs on the Trading Platform host next to kunlun-order and starts before it; it is not launched by kunlun-system.
  kunlun-gateway is stateful only in memory: market-data subscriptions belong to client connections and end with
  them, so a gateway restart starts empty and tells kunlun-quote so (`sync` of nothing).

## 3. Connection Matrix

| #   | Source → destination            | Hosts        | Default destination                        | Transport                     | Protocol                                         | Channel label / ack model / slots |
|-----|---------------------------------|--------------|--------------------------------------------|-------------------------------|--------------------------------------------------|-----------------------------------|
| K1  | Internet client → gateway       | External → A | `0.0.0.0:8888`; backup ports `8889`, `8890` on the same host (`[gateway] backup_ports`), which clients try in order while the primary port cannot be connected to | TLS over TCP                  | Client frame v1                                  | —                                 |
| K2  | gateway → dispatch relay        | Gateway host → Middle Office host        | `0.0.0.0:8080` (`allowed_peers` = gateway) | One TCP connection per client | 32-byte RelayHeader + frame v1 relay (the market-data family `0x20`–`0x2F` stays at the gateway when `[market]` or `[bars]` is on) | —                                 |
| K4  | dispatch ↔ account              | Same Middle Office host  | `127.0.0.1:9101`                           | Envelope TCP                  | `wire::link`                                     | `account_link` / cumulative / 1   |
| K5  | account → order                 | Middle Office host → Trading Platform host        | `0.0.0.0:9999`                             | Envelope TCP                  | `wire::order` (envelope `Request`)               | `order_forward` / resend / 2      |
| K6a | order → reply                   | Trading Platform host → Middle Office host        | `0.0.0.0:4880` (`allowed_peers` = order)   | Envelope TCP                  | `[0x01][FIX 4.4]`                                | `reply_intake` / cumulative / 2   |
| K6b | reply → dispatch                | Same Middle Office host  | `127.0.0.1:9102`                           | Envelope TCP                  | `[0x06][Ver=11 frame]`                           | `reply_dispatch` / cumulative / 1 |
| K7  | account → system                | Same Middle Office host  | `127.0.0.1:7777`                           | Envelope TCP                  | JSON order_id ranges and halt/resume control; the risk baseline (`risk_baseline`, `0x01`); directory subscription of the `trading` view (`subscribe_directory`, pushes `0x06`, acks `0x07`) | `system` / cumulative / 1         |
| K8  | system → order                  | Middle Office host → Trading Platform host        | `9999` (shared with K5)                    | TCP                           | Ver=6 heartbeat (Start/Alive/Stop)               | —                                 |
| K9  | system → account/dispatch/reply | Same Middle Office host  | `127.0.0.1:9101` / `9102` / `4880`         | TCP connect                   | Launcher readiness probe                         | —                                 |
| K10 | reply → system                  | Same Middle Office host  | `127.0.0.1:7777`                           | Envelope TCP                  | JSON reply_seq ranges                            | `system` / cumulative / 1         |
| K11 | account/dispatch → data         | Same Middle Office host  | `127.0.0.1:9110`                           | Envelope TCP                  | `[0x10][LogBatch JSON]`                          | `data_log` / cumulative / 1       |
| K12 | system → data                   | Same Middle Office host  | `9110` (shared with K11)                   | Envelope TCP, request/reply   | `[0x11][DataQuery JSON]` of the `system_*` kinds (state pages, ledger events and transactions, audit, publications, digest), the instrument master kinds (`cna_instrument_days`, `cna_instruments`), and the days of a fund or of one account (`position_fund_days`); the gateway's bar and instrument pages are K23 | `system_store` / cumulative / 1 (shared with K28) |
| K13 | system → data                   | Same Middle Office host  | `127.0.0.1:9110`                           | TCP connect                   | Launcher readiness probe, also after each restart of kunlun-data | —                                 |
| K14 | reply → position                | Same Middle Office host  | `127.0.0.1:9120`                           | Envelope TCP                  | `[0x06][Ver=11 frame]` (the bytes of K6b)        | `reply_position` / cumulative / 1 |
| K15 | dispatch → position             | Same Middle Office host  | `9120` (shared with K14)                   | Envelope TCP, request/reply   | `[0x12][u64 session_id][client Query]` or `[0x19][u64 session_id][client TargetSet]`; reply: client `QueryResponse` frames (one for a `TargetSet`) | `position_query` / cumulative / 1 |
| K16 | system → position               | Same Middle Office host  | `127.0.0.1:9120`                           | TCP connect                   | Launcher readiness probe                         | —                                 |
| K17 | position → data                 | Same Middle Office host  | `9110` (shared with K11)                   | Envelope TCP                  | `[0x13][PositionBatch JSON]`                     | `position_data` / cumulative / 1  |
| K18 | position → quote                | Middle Office host → Trading Platform host        | `0.0.0.0:9130` (`allowed_peers` = position, gateway, loopback) | Envelope TCP, request/reply + server push | `[0x15][QuoteControl JSON]` (sync/add/remove/list); reply: `QuoteControlAck` JSON; push `[0x16][QuoteEventBatch JSON]`; `[0x14][QuoteRequest JSON]` with `source = "service"` | `position_quote` / cumulative / 2 |
| K19 | order → quote                   | Same Trading Platform host  | `127.0.0.1:9130`                           | Envelope TCP, request/reply + server push | As K18 (subscriber `order-cna`)          | `order_quote` / cumulative / 1    |
| K21 | quote → K-line and instrument master sources | Trading Platform host → external | Only the sources configured: the K-line chain (`[markets.cna.source]`; the vendor sources Tencent, Eastmoney, Sina need the cargo feature `cn-vendor-sources`); the SSE's own bars after the close (`[markets.cna.revise]`); the vendor instrument master sources (`[markets.cna.instruments]`). None by default: the defaults read recorded files | HTTPS GET; plain HTTP GET to the SSE | A-share 5-minute bars, one symbol per request; the instrument master's list pages per board and the day's ex-dividend list | —                                 |
| K22 | gateway → quote                 | Gateway host → Trading Platform host        | `9130` (shared with K18)                   | Envelope TCP, request/reply + server push | As K18 (subscriber `gateway`); with `[instruments]` the `instruments` feature and its version events | `gateway_quote` / cumulative / 1 on one host, 2 across hosts |
| K23 | gateway → data; position → data | Gateway host → Middle Office host; same Middle Office host | `9110` (shared with K11)             | Envelope TCP, request/reply   | `[0x11][DataQuery JSON]` (`cna_bars`, `cna_instruments`; position sends `cna_bars` only, for the daily ranges of its drawdowns, §4.6); reply: `BarsPage` or `InstrumentsPage` JSON | `gateway_data` / cumulative / 2 (gateway); `position_bars` / cumulative / 1 (position) |
| K24 | gateway → system manager listener | Gateway host → Middle Office host      | `0.0.0.0:7778` (`allowed_peers` = gateway) | One TCP connection per manager-app connection | 32-byte RelayHeader + manager frames of client frame v1 (`0x02`, `0x30`, `0x7F` up; `0x82`, `0xB0`, `0xB1`, `0x7F` down) | —                                 |
| K25 | dispatch → system               | Same Middle Office host  | `127.0.0.1:7777`                           | Envelope TCP, request/reply + server push | `subscribe_directory` of the `auth` view; pushes `[0x06]`; acks `[0x07]`; `subscribe_announcements`, pushes `[0x08]` (the announcement set, instant ones), acks `[0x09]` | `system` / cumulative / 1         |
| K26 | position → system               | Same Middle Office host  | `127.0.0.1:7777`                           | Envelope TCP, request/reply + server push | As K25, view `funding`; acks carry `txn_results` | `system` / cumulative / 1         |
| K27 | system → position               | Same Middle Office host  | `9120` (shared with K14)                   | Envelope TCP, request/reply   | `[0x17][PositionAdminQuery JSON]` (`pnl`, `lots`, `cash`, always with a fund scope); reply: `PositionAdminAnswer` JSON | `position_admin` / cumulative / 1 |
| K28 | system → data                   | Same Middle Office host  | `9110` (shared with K11)                   | Envelope TCP, request/reply   | `[0x18][SystemStore JSON]` (`open`, `write` of one write set, `status`); answered after the commit | `system_store` / cumulative / 1   |
| K29 | gateway → system client-update listener | Gateway host → Middle Office host | `0.0.0.0:7780` (`allowed_peers` = gateway) | One TCP connection per update connection of the trading App | 32-byte RelayHeader + update frames of client frame v1 (`0x03`, `0x40`, `0x7F` up; `0x83`, `0xC0`, `0xC1`, `0x7F` down) | —                                 |
| K30 | account → quote                 | Middle Office host → Trading Platform host        | `9130` (shared with K18)                   | Envelope TCP, request/reply + server push | As K18 (subscriber `account`): a `sync` of no symbol with `features: ["calendar"]`; the answer and the pushes carry the A-share trading calendar | `account_quote` / cumulative / 2  |
| K31 | system → quote                  | Middle Office host → Trading Platform host        | `9130` (shared with K18)                   | Envelope TCP, request/reply   | `[0x1A][QuoteAdminQuery JSON]` (`calendar_status`, `fetch_status`, client `system`); reply: `QuoteAdminAnswer` JSON with the trading calendar's status or the fetch status | `quote_admin` / cumulative / 2    |

K4 carries client order frames unchanged, so dispatch and account must agree on the client frame layout. Hello and
HelloAck carry `LINK_PROTOCOL_VERSION` (3): account answers only a Hello of its own version, and dispatch treats the
link as ready only after a HelloAck of its own version. Builds of different releases therefore never exchange
orders; clients receive `6003` "account temporarily unavailable" ([internal protocols §4.3](protocols/internal.md#43-rules)).

Admin endpoints: system at `127.0.0.1:7779` (`/health`, `/ready`, `/metrics`, `/admin/store`, `/admin/directory`,
`/admin/launcher`, `/admin/emergency/*`, `/admin/client-update`, `/admin/announcements*` (callers on loopback only); see §4.10), dispatch at `127.0.0.1:7700` (`/health`, `/ready`, `/metrics`, `/admin/sessions`, `/admin/ban`),
account at `127.0.0.1:9100` (`/healthz`, `/ready`, `/admin/query`), data at `127.0.0.1:9111` (`/health`,
`/ready`, `/metrics`), position at `127.0.0.1:9121` (`/health`, `/ready`, `/metrics`, `/admin/pnl`,
`/admin/positions`, `/admin/lots`, `/admin/orders`, `/admin/marks`, `/admin/quote/watchlist`, `/admin/eod`,
`/admin/export`, `/admin/reconcile`, `/admin/funding`, `/admin/targets`; see [§5.8](#58-positions-and-pnl-kunlun-position)), and quote at
`127.0.0.1:9131` (`/health`, `/ready`, `/metrics`, `/admin/subscriptions`, `/admin/schedule`, `/admin/fetch`, `/admin/source`,
`/admin/bars`, `/admin/snapshot`, `/admin/db`, `/admin/calendar` and its administrator actions; see
[§4.7](#47-market-data-kunlun-quote) and [§4.11](#411-a-share-trading-calendar-kunlun-quote)). The gateway has no admin
endpoint; its market-data counters join its periodic statistics log line.

K14 is a copy: reply sends each report to dispatch first and then offers the same bytes to position with a short
deadline behind a circuit breaker, so position never delays reply's K6a commit; copies it misses are read back
from reply's FIX log. K15 is a request/reply exchange: dispatch forwards a client position query or target change
(`TargetSet`) and delivers the answer frames to the session. K18, K19, and K22 are the symbol subscribers of
kunlun-quote: each declares the symbols it needs with control requests and receives bars and notices as server pushes
on the same channel (§4.7). K30 is a fourth subscriber that holds no symbol: account declares only the `calendar`
feature and receives the A-share trading calendar, which order also declares on K19 and position on K18 (§4.11). The `0x14` query on K18 is an alternative
source of position's marks (`[quote] source = "service"`) and never creates a subscription. The same listener answers
K31, kunlun-system's read-only admin queries (`0x1A`), with the calendar's status and the fetch status for the
manager-app (§4.10).

K12, K23, and K28 share the K11 listener: kunlun-data hands `0x11` payloads to its query module, which answers each on
its own task and never delays log intake; `0x18` payloads and the `system_*` queries go to its system store task,
which serves one request at a time and accepts them only from `[system_store] allowed_peers` (loopback). K13
succeeds as soon as data's listener is bound, before the database is reachable, so the launcher never waits for the
database. The number K20 is not assigned.

K24 carries manager-app connections: the gateway tells a manager login (first frame `0x02`) from a trading login
(`0x01`), connects to kunlun-system's manager listener, writes the same RelayHeader as K2, and relays both
directions unchanged. K7, K25, and K26 share kunlun-system's listener on 7777: each consumer subscribes its view of
the daily directory, receives publications as server pushes (`0x06`), and acknowledges each (`0x07`). K27 shares
position's K14 listener and is routed by its payload kind. Details: [client-v1](protocols/client-v1.md) (manager
frames), [internal protocols](protocols/internal.md), and [`services/system/PROTOCOL.md`](../services/system/PROTOCOL.md).

K29 carries the trading App's update connections the same way: a first frame `0x03 UpdateHello` (no login) makes the
gateway connect to kunlun-system's client-update listener, write the RelayHeader and relay both directions; file
data flows down unchanged, so TCP alone paces a download. kunlun-system offers the version directories under its
`[client_update] root` whose every file matches their signed manifest, and streams only files listed there
([update-v1](protocols/update-v1.md)). It needs neither the store nor kunlun-data.

See [client-v1](protocols/client-v1.md), [internal protocols](protocols/internal.md), and
[FIX dialect](protocols/fix-dialect.md) for wire-format details.

## 4. Order and Execution-Report Lifecycle

### 4.1 New order

```text
Client ─NewOrder (frame v1)→ gateway (K1)──K2──►
  dispatch
    order account = session-bound full_account? (no → Reject 2206)
    field validation (4005) → per-account rate limit (6001) → account readiness (6003)
    LinkUp{session_id, full_account, NewOrder} ──K4──►
  account
    order-entry gate, static checks: quantity/price → fields (nonzero client_ref, symbol) → active account
      → market (request → instrument file → symbol shape) → market entitlement
      → instrument-file readiness → instrument quantity range → per-order quantity/notional limits
      (any failure → downstream K4 OrderStatus{order_id 0, empty ClOrdID, client_ref, Rejected, reject_code})
    off-hours queue decision for the market (direct windows, trading calendar; see below)
      queue → the order waits in account: OrderStatus{PendingNew 'A', "queued release_at=… day=…"}
    order-entry gate, dispatch checks: halt flag → order endpoint connectivity → risk readiness of the order's market
    allocate order_id from system range → assign ClOrdID N+token(order_id) → write OrderCache (PendingNew, WAL)
    → hash full_account to shard → RiskEngine (with [risk]: the shard's risk engine, its records flushed once per
      batch before any verdict leaves, §4.12; PassThrough without it) → RouteTable (single order endpoint)
    ──K5──► OrderNew{order_id, ClOrdID, ...}
    successful K5 enqueue → downstream K4 OrderStatus{order_id, ClOrdID, client_ref, New, "accepted"} (Target::Session)
  order
    intake: global sequencer and order_id idempotency
    → MarketResolver (override table → symbol shape → instrument file) → engine precheck
      (unresolved market or disabled engine → envelope Reject; account returns Rejected and releases exposure)
      (precheck failure → order generates FIX 150=8)
    → journal → engine (FX or A-share simulation) → internal ExecReport
    → report pipeline: assign ExecID and tag 34, journal, group-commit to disk, then transmit
    ──K6a──► [0x01][FIX 35=8]
  reply
    write FIX log → validate (failure → dead letter and commit) → resolve full_account from tags 57 and 1
    → allocate reply_seq → Ver=11 [11][reply_seq][fund][account][FIX]
    ──K6b──►
  dispatch report ingress
    partition lanes by full_account (FIFO within an account, parallel across accounts)
    ├─ client fan-out: downstream ExecReport to every session bound to the account
    └─ account forward: upstream K4 ReplyForward with unchanged Ver=11, whether or not the account is online
  account
    decode Ver=11 → decode_report → deduplicate by (49,56,34) → quantity-consistency validation
    → update OrderCache and ReplyCache (including reply_seq) → risk apply_report → commit K4
```

**Off-hours queue** (`[offhours_queue]`, [configuration §4.13](configuration.md#413-offhours_queue-off-hours-order-queue);
`services/account/src/queue/`). For a market with a queue schedule, account itself takes the orders that arrive
outside the market's direct intervals and releases them shortly before the venue opens:

```text
account, after the static checks
  decide(market, now)
    ├─ direct: inside a direct interval of a trading day and nothing of the market waiting → the path above
    ├─ queue: elsewhere, or inside an interval while queued orders still wait (the order joins their tail)
    │    operational halt (5009) → day limit order only (IOC, FOK, market orders: 5009) → lot size and price tick (5004/5005)
    │    → per-account and total limits (6001) → order_id, ClOrdID of the release day
    │    → shard RiskEngine::check_queued with the account's other queued orders (reserves nothing; refusal: its code)
    │    → store QUEUED in {data_dir}/queue/offhours.wal (synced) → OrderCache (PendingNew, account_wide)
    │    → K4 OrderStatus{PendingNew 'A', client_ref, "queued release_at=<RFC 3339> day=<YYYYMMDD>"} (Target::Session)
    └─ beyond max_wait_days → OrderStatus Rejected 5009 "market closed: next release beyond queue horizon"
  release task, at open − release_lead_s (A shares 09:29), FIFO by arrival, paced by release_rate_per_sec
    dispatch checks fail (operational halt, order link, risk) → wait and retry every tick_ms; at the interval's end → Expired
    → store RELEASING → static checks again (failure → Rejected "release: …")
    → shard RiskEngine → forwarding queue → K5 OrderNew (same order_id; order deduplicates a resend)
    → store RELEASED → K4 OrderStatus{New, "accepted"} (Target::Account, client_ref 0) → reports as above
```

- **A-share schedule** (Shanghai time): on trading days (weekdays that are not holidays of the trading calendar,
  §4.11) orders from 09:29 to
  14:55 are direct, the lunch break included; before 09:29 (the opening auction included), from 14:55, and on
  non-trading days they wait for 09:29 of the next trading day. An order accepted by order at 09:29 meets the
  09:30–09:35 bar (§4.8). The queue never freezes funds or positions: risk pre-checks the order as it is queued and
  checks it with authority at its release (§6).
- **Statuses**: the queued status answers the session that sent the order; every later status of a queued order
  (`'A'` again when its release moves or it is amended, `'0'` accepted, `'8'` rejected at release, `'4'` canceled in
  the queue, `'C'` expired) goes to every session of
  the account with `client_ref` zero, since the sending session may be gone by the release. Queries show a queued
  order as `PendingNew` ([client protocol §5.3](protocols/client-v1.md)).
- **Release rejections** affect only that order (`'8'`, `release: <reason>`, the risk or gate code); the release
  goes on with the next. A rejection of the order service after the release arrives as for any order.
- **Missed windows**: a release that waits until the end of its direct interval (order link down, halt, account
  stopped all day) expires the orders still waiting (`'C'`, `expired in queue: not_released_in_window`), as day orders.
  An account that starts inside the interval releases at once (`release.late`); operators may retry a blocked
  release at once (`POST /admin/queue/release`) or expire one waiting order (`POST /admin/queue/expire`,
  `expired in queue: operator`).
- **Holidays**: with `[calendar] source = "quote"` the A-share holidays are kunlun-quote's trading calendar (K30,
  §4.11), swapped in whenever it changes, with the holiday file for the years the calendar does not cover; otherwise
  account reads the holiday file of each queue market at startup. `POST /admin/queue/reload` (and `SIGHUP` on Unix)
  reads the holiday files again. After either, a queued order whose day stopped being a trading day moves to the next
  direct interval (`'A'` with the new release); at that release its ClOrdID is assigned again for the service trading
  day of the moment.

### 4.2 Cancel and replace

The client names the original order by its `order_id`. account finds it within the account (5006) and verifies that
it is not terminal (5012), has been forwarded to order, is not in a halted market, and has a connected downstream.
For replaces, the new price must be positive and new quantity must exceed cumulative filled quantity; either price or
quantity must change. The request then receives its own order_id from the same range as new orders and its own
ClOrdID (`C` or `R` plus the token of that ID), is written to the request record, and is sent as `OrderCancel` or
`OrderReplace` over K5 with the original order's `N` ClOrdID as OrigClOrdID. A refusal returns `Reject` with the
request's `client_ref`. order returns 35=9 for terminal orders. A-share order replacement is not supported and always
returns 35=9 with `434=2`, `102=99`, and `58=K5008 ...`. Success returns 150=4 for cancel or 150=5 for replace.

An order waiting in the off-hours queue (§4.1) never reaches order before its release, so account answers for it:

| Request | Queued order waiting | Release in progress |
|---|---|---|
| Cancel | account stores `CANCELED` (synced), closes the order, and sends `OrderStatus{Canceled '4', client_ref 0, "canceled in queue"}` to every session of the account; no request ID, no ClOrdID, nothing on K5 | `Reject` 6000 `order is being released; retry`; a retry after the release takes the path above |
| Replace | By the market's `replace` policy: `Reject` 5008 (cancel and submit again) for A shares, as after the open; where the policy amends (`allow`, or a market with replace under `follow_market`), account checks the new terms (halt, content, trading units, risk pre-check), stores `AMENDED` (synced), updates the order, and sends `OrderStatus{PendingNew 'A', client_ref 0, "queued release_at=… day=… replaced"}` to every session of the account; a new price or a larger quantity moves the order to the tail of its release, a smaller quantity keeps its place | `Reject` 6000 as for a cancel |

A cancel of a queued order is not refused for a halted market or a disconnected order link; an amendment in place
is refused (`5009`) while the market is under an operational halt.

### 4.3 Queries

Client `Query` requests—every order, one order, reports after a reply_seq, or reports after a timestamp (kinds
1–4)—travel to account over K4. account returns chunked `QueryResponse` messages within row and byte limits, marks
the final chunk with `is_last = 1`, and routes them downstream over K4 to the requesting session via
`Target::Session`. The risk plan (kind 10) takes the same path: account answers it from the read-only view of the
shard that owns the account (§4.12), without waiting for the shard; with no tracked market it answers `4004`. The
account's tasks (kind 11) are answered from the applied `trading` view (§4.13); without the directory, or before a
view is applied, account answers `4004`.

Position queries—positions (kind 5), account PnL (6), order PnL (7), trading targets (8), and account cash
(9)—go to kunlun-position instead. dispatch checks the query's account against the session as for every query, then
sends it over K15 on its own task and delivers position's answer frames to the session unchanged. position computes
the answer inside its engine when the query arrives, from the same state as its admin interface; nothing is cached.
If position is disabled, down, or does not answer in time, dispatch answers with one empty `QueryResponse` carrying
status `4004` or `6003` ([client protocol §4.5](protocols/client-v1.md)); orders and the other queries never depend
on position.

A target change (`TargetSet`, `0x14`) takes the same path with two more checks first: dispatch refuses another
account's change with `Reject 2206` and takes a token of the account's order rate limit (`Reject 6001` when none is
left; new orders, cancels, and replaces share the bucket), then sends `[0x19][session_id][TargetSet]` over K15.
position decides and writes the change in its engine and answers with exactly one `QueryResponse`: the target row
after the change, or the current row with `5013` when the client's version is stale
([client protocol §4.10](protocols/client-v1.md#410-targetset-0x14)). Account readiness plays no part: targets
depend on position alone.

### 4.4 Per-market order halts

- Triggered when system's `[markets.*]` weekday/session schedule indicates a closed market (cause `schedule`), or
  order returns `Stop` over K8 (cause `order_stop`).
- system pushes `stop_sending{market, reason, causes}` over K7 when a market halts and again when the causes of a
  halted market change. account records the market's causes, sends `MarketHalted` to every session when the
  market's halt starts (`MarketResumed` when it ends), drains shard and forwarding queues, then returns
  `ready{market}`.
- New, cancel, and replace orders for a halted market return `5009`. On recovery, system pushes `resume_sending` and
  account emits `MarketResumed`.
- account resubscribes after every system connection. system immediately sends a full snapshot: `stop_sending` with
  reason `state_sync` and each halted market's causes, and `resume_sending` for all others. Halt causes therefore
  converge even when account connects after the halt or system restarts.
- **Off-hours queue** (§4.1): the queue keeps the session schedule of its markets itself, so account ignores a
  scheduled halt of such a market (`schedule.halt.ignored`; keep the market open all day in system,
  [configuration §8.1](configuration.md#81-checklist)). An operational halt (`order_stop`, any other cause, or a push
  naming none, as an earlier system's `state_sync`) refuses its new orders (`5009`, nothing queued) and holds its
  release (`release.blocked rsn=halted`); orders still waiting at the end of the direct interval expire.

### 4.5 Order identifiers

| Identifier              | Assigned by                                    | Scope and use                                                                                                                       |
|-------------------------|------------------------------------------------|-------------------------------------------------------------------------------------------------------------------------------------|
| `client_ref` (`u32`)    | The client, per new order, cancel, and replace | Nonzero correlation number, echoed in the answering `OrderStatus` or `Reject`; never interpreted, not FIX, not persisted by account |
| `order_id` (`u64`)      | account, from a system range                   | One per new order and one per cancel/replace request, never reused; FIX Tag 37 is always the order's own                            |
| ClOrdID (12 characters) | account, right after ID allocation             | `N`, `C`, or `R` plus 11 base-62 digits; FIX Tags 11 and 41                                                                         |

- The ClOrdID token is a Feistel format-preserving permutation over `[0, 62^11)` of the order or request ID. Its round
  keys derive (Blake3 keyed hash) from the 32-byte master key `KUNLUN_CLORDID_KEY` of account, salted with the account
  service trading day. Unique IDs and a bijection make ClOrdIDs unique within the trading day without any duplicate
  check or ClOrdID index; without the key they can be neither predicted nor decoded.
- account writes each ClOrdID into the order or request record and its WAL; a restart restores it and never
  regenerates it. Cancels and replaces find the original order by `order_id` only.
- An order of the off-hours queue (§4.1) gets the ClOrdID of the service trading day of its planned release, so on
  that day it shares one permutation with the orders assigned then. The queue keeps that day and a fingerprint of the
  master key with the order; a release on another service trading day or under another key assigns a new ClOrdID
  (`clordid.reassigned`), which the accepted status and the reports carry. A release resent after a restart keeps the
  ClOrdID it was first sent with.
- The key must stay the same for a whole trading day (two keys on one day are two permutations whose outputs could
  collide), so it is rotated only between trading days, and every account instance that serves the same accounts uses
  the same key. Implementation: `common/src/clordid.rs`, `common/src/feistel/`, `services/account/src/clordid.rs`;
  configuration in [configuration §4.12](configuration.md#412-clordid-clordid-master-key).

### 4.6 Positions and PnL

```text
reply ─K14 copy─► position intake ─► engine actor (one task owns all state)
  (49,56,34) dedup ─► fee and tax per fill (per-market rules, rounded up to the minor unit)
  ─► FIFO lots of the track (account × symbol × trade class) in ExecID order ─► WAL ─► commit K14
  figures of any level = f(additive quantities, mark M, previous close M_prev), computed when read
marks: manual file → fresh quote (pushed by kunlun-quote, K18) → last trade → previous close
```

- **Levels**: total, fund, account, symbol (a position track: account × instrument × trade class), and order
  (the carry row of lots opened on earlier days, plus each order of the day). Every level is kept per (market,
  currency); currencies are never converted or added up. Fund and total are maintained incrementally and checked
  against a recomputation from the accounts every `verify_interval_ms` (`rollup_mismatch_total` must stay 0).
- **Cost**: FIFO lots carry their unreleased opening fee and tax. `realized` is net of the fee and tax of both the
  opening and the closing fill; `unrealized = Q × M − C` against that cost, without anticipating closing charges.
- **Established and liquidation cost**: each track has a round, the position since it last left zero. Its
  established cost (EC) is the FIFO average cost `avg_cost` (`C ÷ Q` of the lots still open, opening fee and tax
  included). Its liquidation cost (LC) is the average of the round's closes, net of their charges: a long round
  `(Σ px × q − fee − tax) ÷ Σ q` over its sells, a short round `(Σ px × q + fee + tax) ÷ Σ q` over its buys,
  truncated like `avg_cost`. A fill that crosses zero is split as FIFO splits it: the closing part ends the round,
  the rest opens the next one on the fill's day. Back at zero the LC and the start day reset; the round that ended
  is kept (`ended_lc`, `ended_qty`, the last one when several end on one day) until the market rolls. A position
  held before tracking started has start day 0 and counts its closes from then on; lots booked without a fill (an
  opening file, a transfer in) start a round when the track was flat and never enter the LC. A recall of shares at
  a cost basis enters the LC like a sale at the basis without charges; a recall without a cost basis closes the
  round at the cost of the lots taken, their fee and tax included, with no realized PnL. LC is not a PnL figure:
  `(LC − EC) × q` is not the realized PnL, since EC is the cost of the lots left. Only symbol rows have a round;
  account, fund, and total rows do not add rounds up.
- **Shares moved at a cost basis**: two primitives move shares without a fill, whoever is on the other side
  (`open_at_basis`, `close_at_basis` of the engine's ledger; they know nothing of banks, so a move from one account to
  another can pair them in one WAL record at one price). `open_at_basis` books lots at the basis per share, fee and
  tax 0, opened on the previous trading day; from flat they start a round, and EC is the basis. `close_at_basis`
  takes the oldest lots out at the basis, before the day's first fill of the track: LC gains basis × q without
  charges, the realized PnL `basis × q − cost of the lots taken` goes to the realized PnL of earlier days
  (`cum_realized`, 至昨已实现) of the symbol, carry row, and every level above, not to the day's `realized`, and one
  FIFO match per lot taken is written with closing ExecID `RECALL-{txn_uid}` (closing order 0, `close_px` = basis,
  no closing fee or tax). A bank allocation of shares with a cost basis uses `open_at_basis` (lots
  `XFER-{txn_uid}-{n}`), a recall with one `close_at_basis`; a transfer without a cost basis books and removes lots
  at their own cost as before. Cash is never touched by a transfer of shares: the recall's realized PnL does not
  become recallable cash. The day's closes at a basis are part of the track's day start, so a rebuild of the day
  replays them and rewrites their matches at the new `fifo_rev`.
- **Day figures**: `carry = Q_open × (M − M_prev)`, `trading` (the day's fills against the mark),
  `day_pnl = carry + trading` (gross), `fee` and `tax` (the day's totals), `day_net = day_pnl − fee − tax`.
  `day_net = realized + unrealized − U_start` holds exactly at every symbol (`U_start = Q_open × M_prev − C_open`).
  **Do not subtract fee and tax from `realized` or `unrealized` again.**
- **Order rows**: an order's `realized` belongs to the order that closed the lots; its `day_pnl` measures its own
  fills against the mark. Both sets of figures add up exactly to the symbol row.
- **Trading day and rollover**: each market rolls when its trading date moves (after `[rollover] grace_ms`): the
  close is frozen (manual → the quote's official close → the current mark), lots carry over as the next day's
  opening lots, the end-of-day export is written, and its final figures go to the database.
- **Day summary**: every row carries `market_value`, and the rows of the total, a fund, and an account carry the
  summary of their day, computed when read like the figures: `cash`, the sums over the node's accounts of their cash
  in the row's currency (`transfers`, the fill `flows`, and `cash` with the realized FX PnL: K27's `cash` rows added
  up); `intraday_sum`, the day's fills of the node's tracks matched against each other (the `intraday` of the symbol
  rows) added up, the round trips (`realized`) and the unmatched rest at each track's mark (`unrealized`), gross of
  fee and tax, `partial` when a track that traded no longer keeps every fill of its day; and `session`, whether the
  row's trading day is a trading day of its market by the calendar of the target day (a trading weekday that is not a
  holiday; weekends and holidays roll too, with `session` false). The end-of-day lines carry them at the closes and
  the summary of the export carries `session`; K17 sends them with the live, sampled, and final records to the day
  summary columns of `position_pnl` and `position_pnl_history` (§5.8), so the final rows of a fund are its day-by-day
  history. An end-of-day revision of a kept day takes the cash the later days' fills moved out of the flows, so its
  `cash` is that of the end of the day (with the transfers as they are when it is written). A K27 symbol query with
  `active_only` answers the tracks that hold a quantity, booked a fill, a fee, or a tax on their day, or ended a
  round on it: the flat positions of earlier days stay out, the rows above still add up every track.
- **Order of fills**: fills of a track are applied in ExecID order. A fill that arrives after one with a higher
  ExecID sequence, or a late fill of an earlier kept day (`keep_fill_days`), rebuilds the track's day (and the
  following days) in ExecID order with a new FIFO revision `fifo_rev`; a rebuilt ended day gets a new end-of-day
  revision. A late fill beyond the kept days is dead-lettered (`late_fill_expired`) and needs a manual correction.
  Each track keeps its round at the start of the day next to its opening lots, so a rebuild replays the round from
  there in ExecID order too: the round, its LC, and a reset at zero do not depend on the order the fills arrived in.

**Max drawdown and recovery factor.** position measures how far each node's P&L to date fell from its high. The
series of a node is `S = cum_realized + unrealized` (fee and tax included, marked to market; the trading App's
`至今盈亏`), per market and currency. Each node keeps a window `(since_day, B, P, M)`: its start day, `S` at the start,
the highest `S`, and the largest fall `P − S` (never below 0). The functions are in `kunlun_common::position::drawdown`
and the service's state in `services/position/src/engine/drawdown.rs`.

```text
start   position leaves zero (fill, opening part of a fill that crosses zero, lots booked from flat):
        B = P = S before the opening part, M = 0, since_day = the day
adverse every rollover of the market, before the close, on a window that existed before that close:
        M = max(M, P − S_adv), P unchanged (S_adv: the day's adverse value, below)
close   every rollover of the market, at the frozen closes: P = max(P, S_close), M = max(M, P − S_close)
end     position back at zero (fill, closing part, lots taken out): the point S_end, then the round that
        ended = (M, S_end − B) and no window until the next start
read    without changing the window: M' = max(M, P − S_adv of today's range so far), then at S_now
        M_now = max(M', max(P, S_now) − S_now), R = S_now − B
```

- **Adverse point.** `S_adv` of a track is `S` computed as `S_close` is, with the quantity at the close and the day's
  low as the price when `qty > 0`, the day's high when `qty < 0`; a flat track has none. The day's range is the low
  and the high of the symbol's 5-minute bars of that trading day, the latest revision of each bar; a day without bars
  (weekend, holiday, suspension) has none. Only the fall uses the range: the high `P` still takes the closes only.
  A window that starts at a close takes no adverse point that day: a held track without a window that starts at its
  next close, and an account, fund, or total whose window starts at that close. A track opened during the day has
  its window from the fill on, so it takes the whole day's range at the quantity of the close: the measure has a
  daily granularity, and the day's low may come before the opening fill.
- **Sampling.** The window changes only at those points: the adverse point and the close of each rollover (weekends
  and holidays roll with the previous close and have no range, so they move nothing) and a round's start and end.
  Prices between them never change it (quotes are not in the WAL). Every read folds in the adverse point of today's
  range so far, with the track's current quantity (a node: the sum below), and then adds the point of the moment. A
  position opened and closed on the same day has no close: only its end counts. Client answers carry the state with
  today's range folded in but without the moment's point (query kind 5 with argument 3, kind 6 with argument 1;
  [client-v1 §5.4](protocols/client-v1.md#54-queryresponse-0x92)) and a client extends it with `S` at its own price,
  so at the same price it shows what `/admin/positions`, `/admin/pnl`, K27, and K17 show with the row's own point at
  the server's mark.
- **Today's range.** position keeps, per symbol and trading day, the newest low and high of each 5-minute bar: from
  the bars kunlun-quote pushes (K18), and from kunlun-data's bars of the day (K23 `cna_bars`) at startup and when a
  symbol joins the subscriptions; a read that fails is logged as a warning and leaves the day's range without those
  bars. At the rollover the ranges of the day that ended are frozen into the `Rollover` record and kept with the kept
  day, so a replay, a late fill, and a corrected close take the same adverse points again; the end-of-day lines and
  the final rows at the close use the frozen ranges, live reads (client answers, K27, `/admin`, K17 live rows and
  history samples) today's so far.
- **Reset at zero.** A position's window is its round, like its EC and LC: it ends when the position is back at zero,
  and the round that ended on the trading day (`ended_mdd`, its P&L `ended_round_pnl`; the last one) stays until the
  market rolls; the next opening, also the opening part of a fill that crosses zero, starts a new window at the `S` of
  that moment. A held position without a window (none was kept for it yet) starts one at its next close.
- **Accounts, funds, total.** Drawdowns do not add up, so each account, fund, and the total keeps a window of its own
  series per (market, currency): `S` of an account is the sum of its positions' `S` (a flat position's `S` stays at
  its end value), a fund's the sum of its accounts', the total's of every account. These windows take the closes
  and the adverse points, start at the node's first close, and never reset: neither a position going flat nor a
  transfer ends them. `S_adv` of a node is the sum of its tracks' `S_adv`, a track without a range (held without
  bars that day) and a flat one counting with its `S` at the close (at the mark in a live read); as its positions
  need not touch their lows at the same moment, the adverse point is an upper bound of the node's fall that day.
- **Percentage and recovery factor.** The max drawdown in percent is `M_now ÷ deposits`, the deposits being the
  account's net cash allocations (`transfers`) in the row's currency, their sum over the accounts of a fund or of the
  whole book; basis points rounded half away from zero, shown with two decimals, none without deposits above 0 (an
  account funded only with shares). The recovery factor is `R ÷ M_now` (a position: the round's P&L; an account,
  fund, or the total: the P&L since the window's start), hundredths rounded half away from zero, `0.00` when
  `M_now` is 0 or the percentage shows `0.00%`. Both are integer arithmetic on the amounts; position sends the amounts
  and the deposits (`mdd_capital`), and every consumer computes the two figures with the same functions.
- **State and recomputation.** The track windows live in the books next to the round (with the state at the start of
  the day and the steps of the day), the account, fund, and total windows in the ledger; the snapshot keeps them and a
  snapshot without them loads with none (held positions and the nodes then start at the next close, unless the
  backfill below measures them). Apart from the backfill and the rebase there is no WAL record of their own: starts
  and ends come from fill and transfer records, the closes and the day's ranges from the `Rollover` record, so a
  replay rebuilds them exactly, and the rollover applies the same function live and in a replay. A kept day keeps
  its closes, its ranges, and the account, fund, and total windows before its close. A fill out of ExecID order
  replays the day's steps; a late fill rebuilds its day and the following days with their adverse and close points;
  a corrected close takes the adverse point and the close of its day again (the track windows from their saved
  steps, the node windows from that day on). Both revise
  the end-of-day rows of the changed day and every kept day after it. `Ledger::verify` checks that a position has a
  window only while it is open, `P ≥ B`, and `M ≥ 0`.
- **Backfill at the first start.** A state written by a release without drawdown has its kept days without closes.
  At startup, after recovery, the catch-up rollovers, the opening lots, and the manual marks, every market that still
  has such a kept day is backfilled once from position's own end-of-day exports (`services/position/src/engine/backfill.rs`):
  the newest revision of every export before the oldest kept day `K0` gives, day by day, the steps and close points
  of every track (symbol lines: `q_open`, `qty`, `S`, and `cum_realized − realized` as `S` at the start of the day) and
  the close points of every account, fund, and the total (their lines' `S`); the kept days without closes take the
  closes of their newest summary and steps derived from their books; then every kept day and the current day take
  their drawdown again from what the day before carries (the existing rebuild). The inputs go to the WAL as one
  `DrawdownBackfill` record (`0x0D`) per market, which a replay applies the same way; filling the closes makes the
  backfill one-shot. An export that cannot be read or parsed leaves the market as it is (a warning; its windows then
  start at its next close), never startup. The accounts, funds, and total take their closes exactly; the tracks are
  measured at a daily granularity, from the position at the start and the end of each day:

  | Day | Steps |
  |---|---|
  | flat → held | a window starts at `S` of the start of the day (`cum_realized − realized`) |
  | held → flat | the window ends at `S` of the end of the day |
  | held → held on the other side | ends, and starts again, both at `S` of the end of the day |
  | flat → flat with a running window (lots taken out at the start of the day) | the window ends at `S` of the end of the day |
  | a round that starts and ends within the day | not seen |

  So a round started after a close on the same day starts at the realized P&L of the start of the day, and a fill
  that crosses zero is taken at the close. A late fill on a backfilled kept day rebuilds that day from its kept fills
  with exact steps. A track held on the first day of the exports starts its window at that day's close. No end-of-day
  revision is written: the stored final rows before `K0` keep no drawdown; the live K17 rows carry it from the first
  flush.
- **Rebase with the daily ranges.** The state records its `drawdown_basis`: 0 for windows measured at the closes
  only (a snapshot without the field), 1 for windows with the adverse points. At startup a state at basis 0 is
  measured again once: position reads the daily ranges of every symbol of its end-of-day history from kunlun-data's
  5-minute bars (K23 `cna_bars`, the bars kunlun-quote stored in `quote_cna_bar`), from the first day of the history
  to the last day rolled; it recomputes the windows day by day from the end-of-day exports up to `K0`, as the
  backfill does, with each day's adverse point added; it fills the ranges of the kept days; then every kept day and
  the current day take their drawdown again (the existing rebuild). The computed inputs (per market the oldest kept
  day, the kept days' ranges, what the tracks carry into it, the node windows before its close) and the new basis go
  to the WAL as one `DrawdownRebase` record (`0x0E`), so a replay applies the same result, and the basis becomes 1.
  The rebase runs after the backfill and before the startup verification and snapshot; the bars are read before the
  engine task starts (`/ready` still `recovering`), each page bounded by `[bars] request_timeout_ms`. The log lines
  are `position.drawdown: rebase market=… days=… symbols=… ranges=… tracks=… nodes=…`; `rebase.skipped` with its
  reason at every start at basis 1, for a market without bars (FX), and with `[bars] enabled = false`; and
  `rebase.failed` (a warning) when an export, a kept day, or the bars cannot be read. A state without history starts
  at basis 1. When the bars cannot be read, the state stays at basis 0 with a warning and is measured again at the
  next start; startup never fails for it. No end-of-day revision is written: the final rows of ended days keep what
  their export carried, the live rows carry the measured windows from the first flush. The measure keeps the daily
  granularity of the history: each day's adverse
  point takes the quantity of the close, so a fill during the day is valued as if held all day (the day's low may
  precede an opening fill), and a day without bars (before the bar history starts, a suspension) takes its close
  alone.
- **Outputs.** `/admin/positions`, `/admin/pnl`, K27 rows, and the end-of-day lines carry `dd_since_day`, `dd_base`,
  `dd_peak`, `mdd`, `mdd_capital`, and on symbol rows `ended_mdd`, `ended_round_pnl` (an end-of-day line at the close,
  the window as the rollover leaves it, the day's adverse point included; a live row with today's range so far); the
  end-of-day summary lists the day's ranges (`extremes`: `symbol`, `low`, `high`). K17 sends them as `drawdown` to the
  drawdown columns of `position_pnl` and `position_pnl_history` (§5.8). Order rows have none; a `total` row of a
  limited fund scope (K27) has none either. The bars are read from kunlun-data at position's `[bars]` address
  ([configuration](configuration.md)); nothing else is configured.

**Trading targets.** A client may set, per A-share symbol, a target for one trading day (the target day): a side and
an amount to trade. position owns them ([configuration §13.16](configuration.md); off by default, on in the
templates; off, a change and the targets query are answered `4004`).

```text
client 0x14 TargetSet ─► dispatch (account 2206, rate limit 6001) ─K15 [0x19]─► position engine
  ─► target day ─► version rules ─► WAL TargetRec 0x0C, synced ─► one QueryResponse (one target row)
rollover of the market ─► expire record per target of an earlier day, with the day's buy and sell totals
late fill of an ended day ─► revise record when those totals change
every record ─K17 target_events─► kunlun-data position_target_event
```

- **One target per key and day.** A key is account × market × symbol; it has a version `rev`, raised by every set,
  clear, and expiry and never reset. A change names the version the client saw (`base_rev`): a stale one is answered
  `5013` with the current row, the same change sent again is a replay (status `0`, nothing written), and a market
  other than A-shares, an amount above `[targets] max_amount`, or an active target beyond `max_per_account` for the
  account and target day is answered `5014`. A change is synced to the WAL before it is answered; the snapshot keeps
  every key, so versions and targets survive restarts.
- **Target day.** A change on a trading day before the end of the market's latest session (A-shares 15:00) belongs to
  that day; a later one, or one on a weekend or holiday, to the next trading day; never to a day before the
  engine's trading day of the market. Trading days follow kunlun-quote's trading calendar (`[calendar] source =
  "quote"`, §4.11), with `[targets] holidays_file` for the years it does not cover; the day is decided once and
  recorded with the change.
- **Reading.** The targets query (kind 8) gives a row per symbol the account holds (any trade class, flat ones
  included) or has an active target for, with the symbol's buy and sell totals of the day (every trade class,
  notional without charges); while the target day has not begun the totals are 0. The cash query (kind 9) gives the
  account's cash per currency, the figures of kunlun-system's `cash` query (K27). Targets are never pushed: a client
  asks again (the trading App after fills, every minute, and once the day changed), and computes the completion and
  the gap itself ([glossary](glossary.md)).
- **End of the day.** When the market rolls to a later trading day, every target of an earlier day ends with an
  `expire` record that carries the buy and sell totals of its day, read before the books roll (0 when the service was
  down through that day). A late fill that changes the totals of an ended day writes a `revise` record (the same
  `rev`, revision 1, 2, …). Replaying the WAL applies these records as written and never consults the clock; recovery
  writes one a crash left out.
- **History.** Every set, clear, expiry, and revision is exported over K17 with the fills and kept for good in
  `position_target_event` (§5.8), with the session and request that made it.

### 4.7 Market data (kunlun-quote)

```text
default: file (recorded bars in bars_dir, no network) ─► kunlun-quote (Trading Platform host): schedule ─► normalize ─► …
with cn-vendor-sources and configured endpoints, for example:
Tencent (rank 0) ────┐
Eastmoney (rank 1) ──┤
Sina (rank 2) ───────┴K21 HTTPS─► kunlun-quote (Trading Platform host): schedule ─► normalize ─► bar state (rev per bar) ─► push hub
SSE (exchange, after the close, Shanghai symbols) ─K21 HTTP─► revise ─┘ (above the chain: no chain source changes its bars)
subscribers on the allowlist: order-cna (K19), position (K18), gateway (K22); account (K30, the calendar only)
  [0x15] sync | add | remove | list ──► registry (stored; a subscription lasts until removed) ──► answer
  ◄── [0x16] bars and notices, numbered per subscriber session; a gap ─► sync + catch-up after since_us
store: MySQL kunlun_quote (local SQLite buffer while MySQL is unreachable, replayed afterwards) or SQLite
```

- **Schedule.** Inside the A-share sessions (09:30–11:30, 13:00–15:00 Shanghai time) a round starts `settle_s` after
  every cycle boundary (`cycle_s` 300, 600, or 900) and fetches each active symbol once, spread over the cycle with
  jitter and never faster than one request per `min_interval_ms`; a sweep after 11:30 and after 15:00 collects the
  last bars. Too many symbols stretch the effective cycle. Within a round the symbols go by tier, the smallest tier of
  their subscribers (`[registry.subscribers.<name>] tier`: order-cna 1, position 2, the gateway 3; the watchlist 4,
  lingering symbols 5), the most behind first within a tier, so resting orders get their bars first. Each source has a
  breaker that opens on blocking statuses or repeated anomalies and backs off. Holidays come from the trading
  calendar (§4.11; `cna_holidays.txt` alone when it is off), with a detection for unlisted ones. `/admin/fetch` shows
  every round's time use, the sources' durations and failures, and each symbol's tier, subscribers, and last and next
  fetch.
- **Sources.** The sources form a ranked chain (`[markets.cna.source] kind`, then `fallback`), each with its own
  breaker, request timeout, and clock. By default the primary is the `file` source: recorded bars read from
  `bars_dir`, with no network access. The vendor HTTP sources (Tencent, Eastmoney, Sina) are compiled only with the
  cargo feature `cn-vendor-sources` and connect only once their endpoints are configured; a deployment that uses
  them ranks them, for example, Tencent, Eastmoney, Sina. Tencent's and Eastmoney's 5-minute bars match the
  exchange's; Sina builds bars from periodic snapshots, so each bar's open, high, and low include the price at the
  bar's start (about the previous close) and the first bar after the midday break includes the 11:30 price,
  which makes fills on high and low slightly too generous, so it ranks last. Eastmoney refuses many connections
  from the order hosts, so it has a short timeout and long breaker pauses. A request goes to the first source whose
  breaker lets it; one it fails (transport, HTTP status, blocking, unreadable answer) goes on to the next in the same
  slot; open breakers are skipped without a request, and a paused source is probed only by a request that reaches it
  in chain order. Changes of the active source are logged. Bars, the store, and the fetch log name the source that
  answered; a complete bar changes only by the primary or by a source ranked before the one that gave it. After a
  change of source, `kunlun-quote bars-reset` (service stopped) makes the next start fetch the stored history again
  ([configuration](configuration.md) §14.10).
- **After-close revision.** The chain serves the session; the exchange revises the Shanghai bars after the
  close. With it enabled (`[markets.cna.revise]`, off by default; the exchange's endpoint configured), on every
  trading day at 15:20, after the close sweep, the day's bars of every Shanghai-listed symbol are fetched from the
  SSE's own 5-minute bars (`sse`, one request per symbol at the schedule's pace) and become the exchange's: a bar that differs is revised, an identical one relabeled (the next revision under
  `source = "sse"`), a missing one inserted, each pushed as an ordinary higher revision and stored. Such a bar ranks
  above the whole chain, so no vendor source changes it afterwards. The SZSE publishes no intraday bars: SZ bars stay
  as the chain gave them. Failed symbols are retried every `retry_s` until `give_up_at`; `/admin/fetch` and the K31
  fetch status show the day's state and counts. `kunlun-quote bars-refetch --source sse` revises past days the same
  way ([configuration](configuration.md) §14.18).
- **Bars.** One request returns a symbol's recent 5-minute bars; a bar is complete (`final`) 30 seconds after its end
  by the source's clock (HTTP `Date`). Every new or changed bar gets a higher `rev` and is pushed once; volume is in
  shares. Every value carries `fresh_until_us`, and `market_state` notices extend it through the lunch break, the
  night, and non-trading days; `session_closed` follows the day's last bar, `source_degraded` / `source_recovered`
  report that every source is paused / one serves again.
- **Subscriptions.** A subscription is keyed by (subscriber, market, symbol), stored, and lasts until the subscriber
  removes it (`remove`, or a `sync` that leaves it out) or an operator does; a disconnect is not a removal. Every
  subscriber computes its complete set from its own state and declares it with `sync` after each connect, each
  restart of kunlun-quote, each gap, and every `resync_ms`. A symbol is fetched while at least one subscription holds
  it. Subscribers absent for days are reported as orphans and removed only by an operator. Queries (`0x14`) never
  subscribe.
- **Restart.** kunlun-quote restores every stored subscription and the recent bars before it listens, fetches the
  restored symbols at once, and pushes nothing a subscriber already had (same `rev`). Pushes never wait for the store.
- **Subscribers.** order subscribes the symbols of its resting `quote_bar` orders (§4.8); position its poll list
  (marks, §4.6); the gateway the union of its client connections' subscriptions (§4.9). All three use the common
  `SubscriptionClient` ([internal protocols](protocols/internal.md)). With kunlun-quote stopped, orders, reports,
  and positions keep working: resting A-share orders wait, position marks with last trades once quotes go stale,
  and clients receive a `quote unavailable` notice.

### 4.8 A-share fills on bars (`fill_mode = "quote_bar"`)

With `[engine.cna] fill_mode = "quote_bar"` (the development and Compose templates; the program default is
`instant`), the A-share simulation fills on the complete 5-minute bars of kunlun-quote instead of at once:

- A Day order rests after acceptance; order subscribes its symbol (K19) from the acceptance time. Every complete bar
  that **starts at or after the acceptance** is checked once: a buy is touched when `low ≤ limit`, a sell when
  `high ≥ limit` (`rule = "conservative"` needs the whole range inside the limit). A limit order fills at the bar's
  open when the bar opened better than the limit (it was marketable then), otherwise at its limit, never worse.
- The quantity is capped by the bar's volume (shares, times `max_participation_pct`): each bar has one pool per
  side, shared by all orders by price, then acceptance time; buys round down to 100 shares. The remainder waits for
  the next touching bar. Every fill is one `150=F` report with TransactTime = the bar's end, so a journal replay
  after a restart rebuilds each order's progress and the pools and never fills twice.
- IOC and FOK decide at once on the latest complete bar no older than `ioc_max_bar_age_ms` (`limit` against its
  close, at which they fill; FOK only when the pool covers the whole quantity, otherwise 150=C). Day market orders
  take the bar's least favourable price (buy high, sell low).
- New orders are accepted from 09:15 to 14:55 (`entry_window`) on trading days, whose holidays come from
  kunlun-quote's trading calendar over K19 (§4.11); Day orders expire with `session_closed` after the
  15:00 bar, at the latest at `expire_deadline` (15:30). A symbol without resting orders is removed from the
  subscription. Cancels win over bars processed later.
- The simulation is coarse by design: fills follow 5-minute bar touches at the limit or the bar's open, and the
  quantity is limited by the bar's whole volume, not by the volume at the limit. FX orders always use the instant
  simulation.

### 4.9 Market data for clients (gateway)

```text
client ─0x20 / 0x21─► gateway session ─► MarketHub: connection × symbol, refs per symbol
                                            first ref ─K22 add─► quote     last ref ─K22 remove─► quote
quote ─[0x16] push─► gateway ─► one MarketData frame per symbol ─► every subscribing connection (latest only)
client ─0x22 one page─► gateway (login, limits) ─K23 [0x11]─► data ─► kunlun_quote.quote_cna_bar ─► BarsResponse
client ─0x23 one page─► gateway (login, limits) ─K23 [0x11]─► data ─► kunlun_quote.quote_cna_instrument ─► InstrumentsResponse
client ─0x24 one page─► gateway (login, own account only, limits) ─K23 [0x11]─► data ─► position_fill ─► FillsResponse
quote ─[0x16] instruments event─► gateway ─► MarketNotice kind 6 ─► every logged-in connection
```

- **Per connection.** A subscription belongs to the client connection and ends with it (logout, close, network
  error, slow consumer, dispatch ending the session, TCP keepalive). The gateway counts references across
  connections and accounts: the first connection on a symbol adds it at kunlun-quote, the last one leaving removes
  it. Nothing is stored; a restarted gateway sends `sync` of the empty set, and clients subscribe again. The SDK keeps
  the desired set and re-sends it after every reconnect and login.
- **Delivery.** A subscription answer is followed by the symbol's current value. Values are conflated per symbol
  (only the latest is queued) and dispatch's frames always go first, so market data never delays reports. While
  kunlun-quote is unreachable the gateway keeps answering subscriptions locally, sends `quote unavailable`, and
  re-declares its whole set when the link is back.
- **Bar pages.** The client asks one page at a time with an exclusive keyset cursor (UTC minutes, bars wholly
  inside the range, 5-minute bars only); the gateway checks login and per-session limits, kunlun-data reads the
  page from kunlun-quote's bar table (`[bars] source = "mysql_cross_db"`, or `sqlite_file` on a single host) and
  answers why when it cannot (`unavailable` and the other results of [client-v1](protocols/client-v1.md)).
- **Instrument master pages and notices** (`[instruments]`): pages of one day and revision with a keyset cursor on
  the code, and the notice of each version to every logged-in connection (§4.14).
- **Fill history pages** (`[fills]`): the logged-in account's A-share fills in one symbol over a time range, oldest
  first, with a keyset cursor on `(transact_us, exec_id)`; kunlun-data reads them from `position_fill`, which
  kunlun-position's records fill (§4.6). A request for another account is rejected with 2206. The trading App draws
  them as arrows on its chart as far back as the chart has bars.
- With `[market]`, `[bars]`, `[instruments]` and `[fills]` off the gateway relays every frame unchanged and dispatch rejects the
  market-data family with 4004; DMA clients, which connect to dispatch directly, always get 4004.

### 4.10 Manager functions (kunlun-system)

kunlun-system is the back end of the manager-app: users (one or more admins, who act for the community, and the
managers of funds), the community's funds, trading accounts, fund banks with their ledger, the daily directory that hands accounts to the trading
services, and fund PnL. It keeps the authoritative state in memory and holds no database account: every change is
one write set that kunlun-data stores in `kunlun_system` before kunlun-system applies it and answers.

```text
manager-app (kunlun-manager-client) ─K1 TLS :8888, first frame 0x02─► gateway ─K24 :7778 RelayHeader + relay─►
  kunlun-system: manager listener ─► session and authorization ─► operation ─► store actor (one writer)
        │ K28 [0x18] write set ─► kunlun-data ─► kunlun_system (remote MySQL primary, SQLite buffer while it is unreachable,
        │                                         or a local SQLite file) ─► committed{durable} ─► apply, answer, events
        │ K12 [0x11] system_* ─► kunlun-data (load at start, ledger and audit pages, publications, digest)
        │ directory ─0x06 push─► dispatch (auth, K25), account (trading, K7), position (funding, K26) ─0x07 ack─►
        │ K27 [0x17] ─► kunlun-position (PnL, lots, cash of the asking session's funds; the tasks' day-open figures)
        │ K31 [0x1A] ─► kunlun-quote on the Trading Platform host (status of the A-share trading calendar and of the bar fetching, read only)
        └ launcher: kunlun-data restarted after a crash; emergency journal while it is down (§5.9)
```

- **Manager path.** The manager-app (and `kunlun-cli manager`) connects to the gateway like a trading client; a
  first frame `0x02` makes the gateway relay the connection to kunlun-system's manager listener (K24) instead of
  dispatch. Requests (`0x30`) carry one JSON operation; answers (`0xB0`) may span several frames; events (`0xB1`)
  announce store modes, transfers, publications, emergency suspensions, risk and task changes, and revoked sessions
  ([client-v1](protocols/client-v1.md)). A tool on the Middle Office host may also connect directly from loopback.
- **Users and authorization.** Logins check argon2id hashes held in memory; repeated failures lock the username for
  a while; a resume token lets the SDK reconnect without the password. An admin may do everything; a manager only
  works inside the funds assigned to them (accounts, transfers, ledger, PnL, audit), and the fund scope is
  enforced by kunlun-system on every request, including the queries it forwards to kunlun-data and
  kunlun-position. Creating a fund may also create its first manager and fund its bank in the same write set. Accounts are the
  fund code followed by a 7-digit number that is never reused.
- **Idempotent writes.** Every write carries a `request_id`; kunlun-system remembers the answer per
  `(user, request_id)` (also across its restarts, from the audit trail) and answers a repeat with the original result
  marked `replayed`, so the SDK retries a write with the same id until it is settled.
- **Database ownership.** Only kunlun-data holds database credentials. kunlun-system sends one write set at a time
  over K28 (`epoch`, `write_set_uid`, contiguous store sequence numbers, inserts into append-only tables, whole-row
  upserts of the projections, deletes); kunlun-data checks it against the table catalog of
  `kunlun-system-schema`, commits it in one transaction to the remote primary (or to its SQLite buffer while the remote primary is
  unreachable, replayed in order later), and answers `committed`, `duplicate`, or `rejected`. Every write set has
  one audit row. At start kunlun-system opens the store (a new epoch fences any earlier writer) and loads the whole
  state with K12 `system_state` pages; until that succeeds it is degraded and refuses manager logins (E6100).
- **Daily directory.** At the publication times (`[directory] publish_times`, 08:00 Asia/Shanghai), at start for a
  missed time, or when an admin publishes, kunlun-system builds three views from memory: `auth` (logins and
  password hashes) for dispatch, `trading` (status, markets, name, risk settings, tasks) for account, and `funding` (pending
  transfers) for position. The publication is stored through kunlun-data first and only then pushed (`0x06`) to every
  subscriber; each consumer validates the digest, applies the view at once (dispatch and account swap their client
  data; dispatch closes sessions of accounts that left `active`), writes its last-applied file, and acknowledges
  (`0x07`). Generations only grow; a publication with markedly fewer accounts needs an admin's confirmation
  (E4104). New accounts, renames and widened markets wait for the next publication; suspensions, password resets
  and narrowed markets go out at once as a security publication; a change of risk settings goes out within a second
  as a `risk` publication of the `trading` view alone (§4.12), and a change of tasks as a `task` one (§4.13). Without
  kunlun-data no publication is made and
  the consumers keep their last-applied one.
- **Fund banks and ledger.** A bank holds cash per currency and A-share batches with their cost. Admins
  fund and defund it; admins and the fund's managers allocate to accounts and recall from them. Every movement is
  a transaction in the append-only ledger (`ledger_txn`, `ledger_event`, `ledger_posting`, `ledger_lot`; the
  postings of each event add up to zero) with projections for the balances; corrections are reversing
  transactions. An allocation reserves the bank amount, travels in the next full publication's `funding` view,
  and is booked by kunlun-position, whose acknowledgment carries one result per transfer (`txn_results`): applied
  allocations move to the account, recalls bring back what the account can give (a shortfall is recorded as cut
  and never becomes a new request). Share transfers are published only before `stock_transfer_cutoff` (09:00). A
  daily reconciliation (`[store] reconcile_at`) compares the projections with kunlun-data's totals of the ledger
  tables and blocks the store on a difference.
- **Cost basis of a transfer of shares.** Every allocation and recall of shares names a cost basis (`cost_basis`,
  成本计价: a price per share without fee or tax, above 0 with at most four decimals; cash takes none). It is stored
  as `ledger_txn.basis_px` and published with the transfer in the `funding` view, and the shares move at it:
  - An applied allocation takes the shares out of the bank's batches at the batches' cost (lot movements and
    postings as for any allocation), while the account books them at the basis. The difference, basis × shares
    minus the cost of the batches that left (price × shares plus their part of the batch fee and tax), is the bank's
    transfer PnL (银行转移损益): written as `transfer_pnl` on the `applied` event and kept on the transaction's state
    (`ledger_txn_state.transfer_pnl`). It may be negative.
  - An applied recall (in full or in part) brings the shares back into one new bank batch `ACQ-{txn_seq}-1` at the
    basis, without fee or tax, never into the batches they came from; its `transfer_pnl` is 0, because the account
    realizes the difference to the cost of its lots (§4.6). The account side of its lot movements lists
    kunlun-position's lots at their own cost.
  - The trading day of a transfer PnL and of an `ACQ` batch is the A-share trading date (`[markets.cna]`,
    Asia/Shanghai, `day_cutoff`) at the moment kunlun-system writes kunlun-position's result: the batch's
    `origin_day`, and the day `pnl.fund` counts the PnL for. A result written late (kunlun-data down past midnight)
    takes the day of the write.
  - Conservation: a fund's total PnL is the sum of its accounts' PnL plus its bank transfer PnL, and a transfer at
    any basis leaves that total unchanged; only the split between the bank and the account moves.
  - A transfer of shares stored without a cost basis (requested before transfers carried one) moves at the original
    cost: `transfer_pnl` stays `null`, and a recall returns each lot from one of the bank's batches into that batch
    with the fee and tax kunlun-position reports, any other lot into a batch `ACQ-{txn_seq}-{n}`.
- **Fund PnL.** `pnl.*` operations ask kunlun-position over K27 for rows per market and currency of the session's
  funds (never summed across currencies); closing an account also asks it whether lots or cash remain. These
  reads do not use the store and keep working while kunlun-data is down; without kunlun-position they fail with
  E6102. `pnl.fund` adds to each fund's A-share CNY row the bank transfer PnL from the ledger in memory,
  `transfer_pnl {day, cum}`: the PnL counted for the row's trading day, and all of it.
- **Fund board and its days.** `pnl.fund_board` reads one fund in one market in three parallel K27 reads within that
  fund: its fund rows (with the day summary of §4.6 and `transfer_pnl`), its symbol rows (the active tracks only,
  `active_only`, unless `all_symbols`), and the cash of its accounts, added up per currency; `session` tells whether
  today is a trading day (the fund row's, else Monday to Friday without the A-share holidays kunlun-quote named).
  `pnl.fund_days` reads the fund's ended days from kunlun-data (K12 `position_fund_days`, every page; at most three
  years): one row per calendar day the position service ended, weekends and holidays included, from the final fund
  rows of `position_pnl`. A day stored without a day summary is completed where it is read: kunlun-data works out its
  market value (`Σ qty × mark` of the fund's symbol rows), its matched fills (the symbol rows' intraday columns) and
  its cash flows (the fund's `position_fill` rows up to the day), kunlun-system its transfers (the ledger's cash
  transfers applied up to the day) and its `session` (Monday to Friday). The derived cash is used only while every
  account's flows of all its fills and its ledger transfers equal kunlun-position's cash of today; kunlun-system keeps
  a match in memory until the next A-share trading day and checks a mismatch again on the next call, and the parts
  that disagree are `null`. The manager-app draws today from `pnl.fund_board` and the history from `pnl.fund_days`.
  `pnl.account_days` reads one account's ended days the same way (the same K12 kind with `full_account`): the final
  account rows of `position_pnl`, a day without a day summary completed from the account's own symbol rows, fills and
  ledger transfers and checked against kunlun-position's cash of that account alone (kept apart from the fund's
  check), without the bank transfer PnL, which belongs to the fund; the manager-app's account PnL page draws an
  account's daily trend from it.
- **Risk settings.** `risk.*` operations read and change each account's trading limits and inventory levels, which
  stay in force from one risk day to the next until they are changed or reset (admins and the fund's managers); every
  write names the settings version it is based on (E4103
  otherwise), is checked with the account service's market rules (E4105, E5103), recorded per limit or symbol in
  `risk_setting_event`, and published at once (§4.12). The use shown (`used_est`, 已用（估）) is estimated from
  kunlun-position's fills and working orders (K27); the exact figures are the account service's (query kind 10).
- **Tasks.** `task.*` operations create, change, and remove the funds' tasks and read them with each account's
  live position (K27) and their history (K12 `system_task_revisions`, `system_task_evals`); kunlun-system judges
  every assignment each morning at 08:00 and publishes the tasks to the account service (§4.13). Off unless
  `[tasks] enabled`.
- **Trading calendar status.** `calendar.status` asks kunlun-quote over K31 for the status of its A-share trading
  calendar (§4.11) and answers it as it came, to admins and managers alike: it names no fund or account. Nothing is
  cached or audited, and the page has no write: the calendar is changed on quote's own admin port. Without
  kunlun-quote it fails with E6103; the calendar and every trading decision are unaffected.
- **Quote subscriptions (fetch status).** `quote.fetch_status` asks kunlun-quote over K31 how it fetches the A-share
  bars (§4.7: settings, capacity, rounds, sources, every symbol with its tier and subscribers) and answers it as it
  came, to admins only: the symbols tell which instruments every fund holds or has orders in. Nothing is cached or
  audited; kunlun-quote answers from memory. A kunlun-quote without the query answers E4004 `not_available`; without
  kunlun-quote it fails with E6103.

### 4.11 A-share trading calendar (kunlun-quote)

```text
kunlun-quote (Trading Platform host), [calendar] enabled
  schedule (monthly, daily in December, at startup, retries, POST /admin/calendar/check)
    → SSE holiday list page → annual and single-holiday notices → parse → checks V1–V6
    → SZSE month calendar (V7, day by day) → decision → versions in kunlun_quote (quote_calendar_*)
  effective calendar = applied version of each year + emergency changes + provisional 1 January
    → its own A-share module (fetch days, non_trading_day)
    → {data_dir}/calendar/cna.json and cna_holidays.generated.txt
    → K19 order-cna, K30 account, and K18 position (subscribers declaring the `calendar` feature): in every answer, pushed on change
    → 0x14 queries with calendar: true; 0x1A admin queries (read-only status)
order (Trading Platform host): K19 → engine holidays swapped at once → data/order/calendar/ (cache)
account (Middle Office host): K30 → off-hours queue schedule swapped at once, queued orders moved → data/account/calendar/ (cache)
position (Middle Office host): K18 → target-day calendar swapped at once → data/position/calendar/ (cache)
holiday file cna_holidays.txt: imported once per year by quote; the fallback for the years the calendar does not cover
```

- **Owner.** kunlun-quote keeps the A-share holidays: it reads the SSE annual holiday notice of each year from last
  year to next year, checks the parsed dates (stated weekdays, reopening days, count of closures), and compares them
  day by day with the SZSE month calendar. A new year that passes and agrees is applied without anyone; a year that
  waits for SZSE to publish is tried again at every run; a difference, an unreachable SZSE, or a change to an applied
  year waits for an administrator (a year imported from the holiday file is replaced by its notice without anyone when
  the notice only adds dates and SZSE agrees). Every version and every request is stored in kunlun-quote's database
  (append-only rows), so a restart or a MySQL outage changes nothing.
- **Effective calendar.** The applied version of every year, the emergency changes in force (a day closed or reopened
  by an administrator), and 1 January of a year without an applied version when it is a weekday (provisional, so New
  Year's Day never trades even before the notice is out). Each change raises its `version`; its `sha256` covers the
  dates, `years` names the years it decides.
- **Distribution.** The calendar travels on the existing subscription protocol: a subscriber that declares the
  `calendar` feature gets it in every control answer and as a pushed event on every change; others never see it.
  order (K19) replaces its A-share engine's holidays, account (K30, a subscription without symbols) its off-hours
  queue's schedule; both apply the next entry check or release at once, without a restart, and cache the calendar
  for their next start. position (K18, `[calendar] source = "quote"`) does the same with the calendar of the target
  day of new trading targets (§4.6): its subscription declares the feature, and with `[quote] source = "service"`
  its `0x14` queries ask for the calendar once a minute. A consumer uses kunlun-quote's calendar whatever its version once kunlun-quote answers (a
  rebuilt database counts versions again); before that, its cache.
- **Fallback.** Each user merges the calendar with its holiday file: the calendar decides the years in `years`, the
  file the others. With the calendar off (`[calendar] enabled = false` in quote, `source = "file"` in order,
  account, or position), the holiday file alone decides, as before. kunlun-quote imports each year of its holiday file once, when
  its calendar has no version of that year, and the crawler later replaces such a version with the SSE notice.
- **Operations.** Status, alerts (next year missing from 15 December, pending decisions, mismatches, failed
  fetches, changed page layouts), and the administrator's actions (run now, apply or reject a pending version, close
  or reopen one day, import a year) are on quote's loopback admin port (`/admin/calendar`); the gauges are in
  `kunlun_quote_calendar_*` ([configuration §14.15](configuration.md)). Admin queries (`0x1A`) return the same status
  read-only to kunlun-system (K31), whose `calendar.status` shows it on the manager-app's trading calendar page
  (§4.10).

### 4.12 Risk control (kunlun-account, `libs/kunlun-risk`)

```text
manager-app ─risk.* (K24)─► kunlun-system: Validator (kunlun-risk) ─K28─► risk_setting_event, sys_account.risk
                              └─ risk publication (trading view only, changes within 1 s together) ─K7 0x06─► account
08:00 scheduled (or catch_up) publication G ─K7─► account: risk day D due → tracked markets refuse new orders (6000)
account ─K7 0x01 risk_baseline{D, G, markets, modes}─► kunlun-system
          waits for position's funding ack ≥ G ─K27 cash + symbol rows─► position
          ─K28 risk_baseline rows + system.baseline events─► data ─► answer ok
account ─ShardMessage::RiskBaseline─► every shard: engine DayStarted{D} → markets ready
shard batch: check_new_order … → WAL OrderHeld/OrderRejected … → one flush → verdicts → K5 or OrderStatus '8'
          → read-only view (query kind 10, /admin/query?type=risk) → Notification kind 6 (settings, new day)
```

**What is checked.** Per account, a **trading limit per currency** (the limit pool, 额度池) shared by every market
whose orders use that currency (A-shares CNY; FX the pair's quote currency, so EURUSD and GBPUSD share USD), and per
market and symbol an **inventory level**: the lowest and the highest position allowed (库存水平). Defaults: the
limit is 100 % of the effective baseline cash; the levels are the baseline position ±50 % of its size (lower
`base + ceil(|base| × −0.5)`, upper `base + floor(|base| × 0.5)`); a symbol neither held at the baseline nor set
has `[0, 0]`, so nothing can be opened in it until a manager sets a level (`unlisted_symbol = "allow"` lifts this
per market). A level a manager gives as 0 (a quantity of 0 or 0 %) sets none on its side: the engine holds it as
`i64::MIN` (0 where short positions are not allowed) or `i64::MAX`, so no order is refused on that side. The checks, in this order: the market's own refusal of a market order (5019) → the pool,
`used + usage ≤ limit` (5015) → a buy against the upper level, `qty_now + working_buy + q ≤ upper` (5016), a sell
against the lower level, `qty_now − working_sell − q ≥ lower` (5017) → the market's sellable rule (5018). Working
orders count as if they filled. Use is gross: a fill of the other side never gives use back; a lower limit or level
stops only new orders, working ones are never cancelled.

**Modes per market** (`[risk.markets.<market>] mode`, [configuration §4.16](configuration.md#416-risk-risk-engine)):
`off` (orders pass untracked, as without `[risk]`), `shadow` (the engine runs in full, writes its log, holds the
pool, answers query kind 10 and sends notifications, but a refusal passes and is logged `account.risk:
shadow.would_reject`), `enforce`. A missing baseline or an engine error refuses a tracked market's new orders with
6000 in both tracking modes. A market without a table is `off`; `engine = "passthrough"` makes every market `off`.

**Risk day.** One per account, shared by every market: the Asia/Shanghai date of the first `scheduled` or
`catch_up` publication of the day (08:00 every day, weekends and holidays included). When its baseline arrives
(`DayStarted`) every pool's use returns to zero, the baseline cash and positions are replaced, and the engine applies
the settings published for the new day: kunlun-system carries each account's limits and levels into it, stamped with
the day at the same version, so a manager's setting stays until it is changed or reset (the funding adjustments of the
day before are not carried); settings of an earlier day are never applied; working orders follow their market's rule (A-share day
orders ended the day before and are dropped; FX orders still working are carried into the new day with the use of
their open part). `manual`, `security`, `emergency`, and `risk` publications only bring settings. Within 60 s after a
start any publication of a later date makes the day due provisionally (account may have missed the scheduled one
while down); the due day is kept in `{data_dir}/risk/day.json`.

**Baseline** (K7 `risk_baseline`, [internal protocols §7.5](protocols/internal.md#75-risk-baseline-0x01-risk_baseline)).
kunlun-system waits until kunlun-position applied the `funding` view of the day's publication (so the morning's
transfers are in the cash), reads the cash and the cash-class positions of the tracked markets of every fund over
K27, stores them (`risk_baseline`, one row per account and day) with one `system.baseline` event per account and
currency, and answers; a later request of the same day gets the stored answer, and a market tracked later in the
day gets its positions read then (`MarketBaselineAdded`). Until the baseline arrives the tracked markets refuse new
orders with 6000 (`risk engine not ready: baseline pending`), the off-hours queue's release waits, and its pre-check
uses the latest state. The market rules pick their figures from the rows: A-shares the position at the open
(`max(0, q_open)`, also the T+1 sellable base), FX the signed position at the read, with the fills applied after the
position service's report mark (`reply_seq_hwm`) added, and the quote currency's cash less the unrealized loss of the
FX positions (`deduct_unrealized_loss`).

**Settings belong to kunlun-system.** A manager's `risk.*` write is checked by kunlun-system with the same market
rules (`kunlun_risk::Validator`), stored (`risk_setting_event`, one row per changed limit or symbol; the projection
`sys_account.risk`), and published within `[risk] publish_merge_ms` as a `risk` publication: the newest `trading`
view with only the `risk` of the changed accounts replaced, pushed to account alone. Each shard's engine applies an
account's settings when their `version` is above the one applied and their `day` is the current risk day (a later
day is kept until it starts) and writes the converted figures (`SettingsApplied`): a percentage limit
`floor(effective × bp / 10000)`, an amount `min(amount, effective)` (`clamped` when cut), where the effective
baseline is `max(0, base_cash − adj_margin + adj_funding)`. Transfers booked by kunlun-position after the baseline
come back the same way (`system.funding_adj`, the settings' `funding_adj`; a recall counts at once).

**Engine.** `libs/kunlun-risk` splits a market-independent core from one `MarketRules` per market:

| Core (every market) | `MarketRules` (per market) |
|---|---|
| Risk day; limit pools per account × currency; inventory levels per account × market × symbol; order table; deduplication of reports (`(order_id, reply_seq)`) and of resent orders (`order_id`); write-ahead log, snapshots, replay; modes; read-only views | Which pool an order uses and how much (`usage`), its open and close parts, the effect of fills, releases, and replaces, what a new day keeps, the baseline figures, the market's own refusals, and the rules of a level |

| | A-shares (`CnaRules`) | FX (`FxRules`) |
|---|---|---|
| Pool | CNY | Quote currency of the pair |
| Use | Buy: limit × quantity (plus `fee_reserve_bp`); sell: 0 | Open part only: open × limit × margin (`margin_bp`, 5 %); the close part 0 |
| Open and close | Buy opens, sell closes | Buy closes a short first, sell a long, working orders included |
| Fill | The open part's use is recomputed at the fill price | As A-shares, with the margin |
| Replace | Not supported (passes to the order service, which answers 5008) | New price and quantity checked; the held price only rises; a smaller quantity gives use back once replaced |
| Short positions | No: the lower level is at least 0 | Allowed |
| Sellable rule | T+1: at most the position at the open less the day's sells and working sells (5018) | None |
| Market orders | Buy refused, sell checked for its quantity (`reject_buy`) | Refused (5019) |
| New risk day | Working orders dropped | Working orders carried |

The rules are pure functions. Every record of the log carries what they computed and their `rules_version`, and a
replay never calls them, so a change of a market's rules applies from the next order and never changes history.

**Shards, log, checkpoints.** Each shard owns one engine (the `PlanEngine` behind the shard's `RiskEngine`), used only
on the shard's thread without locks; an account always maps to the same shard. Each engine keeps its directory
`{data_dir}/risk/shard-{n}/`: the log `risk-{gen}.wal` (the `cache_wal` frame with magic `ACCRSK01`, each payload an
8-byte LSN and a JSON record of 11 kinds: `day_started`, `market_baseline_added`, `settings_applied`, `order_held`,
`order_rejected`, `filled`, `released`, `replaced`, `replace_settled`, `queue_checked`, `checkpoint`), `snapshot.bin`
(`RSKSNP01`, generation, last LSN, CRC), and `archive/`. A checkpoint moves to the next generation without a window:
the new log with its checkpoint mark is flushed first, then the snapshot is written to a temporary file, synced and
renamed, and only then is the old log moved to `archive/` (kept `retain_days`); a crash after any step recovers.
Checkpoints follow `snapshot_every_records` and `snapshot_interval_ms` on the shard timer, and every `DayStarted`. At
start the engine loads the snapshot and replays the log after its LSN; a torn tail is cut, while damage in the
middle or a gap of LSNs keeps the engine closed (`account.risk: engine.open.failed`; the shard is not ready, so the
order gate refuses every order, cancel, and replace with 6000) until an operator repairs the directory with
`risk-wal` or sets the markets `off` ([deployment §2.11](deployment.md#211-risk-control-kunlun-account)).

**Group commit.** A shard takes up to 64 changes at a time; the engine writes their records, and the log is flushed
once before any verdict of the batch leaves (`fsync_before_forward`), so no order reaches kunlun-order before its
hold is on disk. A failed write or flush latches the engine: the batch's approved new orders and replaces are refused
with 6000 (`risk engine error: …`), in every market, cancels still pass, and the engine stays failed until account restarts and
reopens it from its log.

**Read-only views and notifications.** After every batch a shard publishes the plans of the accounts it changed
through an `ArcSwap`; query kind 10 and `/admin/query?type=risk` read them without touching the shard. Settings
applied and risk days started send Notification kind 6 to every session of the account, and the trading App reads
the plan again.

**Restart.** The engine reopens from its snapshot and log, the last-applied directory is applied again (settings are
idempotent by version), the due day comes from `day.json`, and a missing baseline is requested again. The engine's
order table is compared with the order cache: every difference is logged `account.risk: reconcile.mismatch` and
counted; nothing is corrected.

**Adding a market.**

1. The `Market` value, its `MarketParams`, and its symbol shape (`kunlun_common::market`).
2. `libs/kunlun-risk/src/rules/<market>.rs`: an implementation of `MarketRules` with its test vectors, registered in
   `Rulebook`.
3. A `[risk.markets.<market>]` table in account (start with `mode = "shadow"`), and system's `[risk.estimate]` when its
   use estimate needs parameters.
4. The baseline: the position service's cash currency and positions of the market; a currency that already has a pool
   (USD of FX for US shares) is shared with the markets using it.
5. Interfaces: a market tab of inventory levels in the manager-app, the quantity unit in the trading App; refusals keep
   5015–5019, and only a condition none of them describes gets a new code ([error codes](error-codes.md)).
6. A market that needs another risk day than the shared one needs a change of the core; the log records already name
   their market.

### 4.13 Tasks (kunlun-system)

```text
manager-app ─task.create|update|remove (K24)─► kunlun-system: checks (E4005, E4106, E5104, E4103 on rev)
      ─K28─► task, task_account (whole rows), task_revision (one row, the full content), audit_log
      └─ task publication (trading view only, changes within 1 s together) ─K7 0x06─► account: TaskBook
                                                     └─ Notification kind 7 ─► every session of each changed account
every day at 08:00 Asia/Shanghai ─► evaluator: due assignments grouped by (fund, market, symbol)
      ─K27 pnl level=symbol (day-open figures)─► position
      ─K28─► task_eval rows, task_account rows, task row when closed ─► task.changed (evaluated) ─► task publication
trading App ─Query kind 11─► dispatch ─K4─► account: the tasks of the applied trading view (body kind 10)
```

**What a task is.** A manager (or an admin) asks one or more accounts of one fund (1–64) to reach, in one symbol of
one market (A-shares by default, `[tasks] markets`), by a **deadline**, one to three **goals**, each with a
comparison (`gte` ≥ or `lte` ≤): a **quantity** (A-shares a whole number of lots of 100 shares), a **market value**
(quantity × the previous close), an **average cost** (the position's carried cost per share). A task has an optional
symbol name and note. Each account has its own **assignment** with its own status: `in_progress`, then `achieved` or
`missed` (final). The task is `open` while an assignment is in progress, `closed` once all are final, and `removed`
when a manager withdraws it. An account has at most one unfinished task per symbol (E4106 `overlap`); a fund at most
`max_open_per_fund` open tasks.

**Ownership and revisions.** kunlun-system owns the tasks: it checks every write (E4005 for shapes; E4106 with a
`reason` for the state: `deadline_past`, `account_not_in_fund`, `account_not_active`, `market_not_allowed`, `qty_lot`,
`overlap`, `too_many`, `no_goal`, `fund_closed`; E5104 for a removed task; E4103 when the write's `rev` is not the
current one), stores it through kunlun-data as one write set, and publishes it. Every content can change; each write
that changes something raises the task's revision `rev` by one and stores one `task_revision` row with the full
content after it (a write that changes nothing writes nothing). A **substantive** change (market, symbol, goals,
deadline) needs a deadline of today or later and puts every staying account under the new revision, in progress and
judged from that day (the final ones are reopened); a note or name change keeps every status. Removing an account ends its assignment; closing an account or a fund removes its
assignments with a revision of kunlun-system itself (`op = system`). The newest revision and, after a substantive
change, the previous goals and deadline travel with the task.

**Daily evaluation.** At `[tasks] evaluate_at` (08:00 in `[directory] timezone`, every day, weekends and holidays
included) on day E, kunlun-system judges every assignment that is in progress, not judged on E, and assigned before
E (`judged_from`, the day of its assignment or of its reopening, is never judged) with the goals and deadline of the
revision its status belongs to. The figures are those of E's open, as kunlun-position holds them at 08:00: quantity
`q_open`, value `q_open × prev_close`, average cost `carry_cost ÷ carry_qty` of the account's cash-class symbol row
(no row: flat). All goals met: `achieved`; otherwise, E after the deadline: `missed`; otherwise it stays in progress.
So a task is judged for the last time on the morning after its deadline: what the account held at the close of the
deadline day decides. The groups are read with at most 16 K27 queries at once; a group that fails is tried again
every `retry_ms` until the day ends. Every judgement is one `task_eval` row (append-only, with its figures) and
updates the assignment's `last_eval`; a judgement is guarded by the stored state, so a repeated run (a restart,
`POST /admin/tasks/evaluate`) judges only what the day has not. A day kunlun-system was down for is not judged
afterwards.

**Distribution.** Each account's tasks travel in its entry of the `trading` view (`TradingEntry.tasks`, [internal
protocols §18.3](protocols/internal.md#183-tasks-in-the-trading-view)): the open assignments and those final for less
than `show_closed_days`, at most `max_per_account_view`. A change goes out within `publish_merge_ms` as a `task`
publication of the `trading` view alone (like a `risk` one), and every full publication carries the tasks too. The
account service keeps the applied tasks (`TaskBook`, restored from its last-applied file), answers query kind 11 with
them (body kind 10), and sends Notification kind 7 to every session of an account whose tasks changed (assigned,
revised, judged, finished, removed) ([client-v1 §7.11](protocols/client-v1.md#711-tasks)). The tasks are read-only for
clients; the trading App computes the live differences from its own positions and shows the 08:00 judgement as the
binding one.

**Compatibility.** The `tasks` field is left out when empty, so a view without tasks has the same digest as before.
An account service that predates the field drops it, cannot match the digest, and refuses every view that carries
tasks: every account service runs the release before `[tasks] enabled = true`, and turning it off and publishing once
comes before an account goes back ([deployment §2.12](deployment.md#212-tasks-kunlun-system)).

### 4.14 Daily instrument master (kunlun-quote)

```text
trading day, Asia/Shanghai     kunlun-quote (Trading Platform host, [markets.cna.instruments])
00:00 / start ── day header (pending | non_trading)
default: source = "file" (recorded list and ex-dividend files, no network); with cn-vendor-sources, for example:
08:00 fetch_at ─K21─► Eastmoney list pages per board (Sina hs_a as the fallback) + the day's ex-dividend list
                 ─► normalize, compute limits from the previous close ─► publish rev 1 (pre-open) ─┐
09:20 confirm_at ─K21─► Eastmoney again, the source's base prices and limits ─► publish rev 2 ─────┤
retries 1, 2, 4, 8, 15 min until 15:00; then the day is failed                                    │
16:30 industries_at, every 7 days ─► the industries of the shares ─► publish the day's next rev ──┤
publish: one transaction (header + rows) in kunlun_quote, keep the newest 3 ready days ◄──────────┘
         └─ MarketEvent::Instruments ─K22─► gateway ─► MarketNotice kind 6 ─► every logged-in client

client ─0x23 pages─► gateway ─K23─► kunlun-data [instruments] ─► kunlun_quote.quote_instrument_day / quote_cna_instrument
manager-app ─instrument.days / instrument.list (K24)─► kunlun-system ─K12─► kunlun-data (same tables)
```

The instrument master (商品档) is the A-share reference data of one trading day: code, name, exchange, board,
status, flags, base price (the previous close, or the ex-dividend reference price), price limits, order sizes,
listing date, share counts and industry of every share of the configured boards (the four traded ones; the BSE
optionally). Before the opening auction the sources still show the previous day, so the pre-open version computes
the limits itself from the previous close and the exchanges' rules (`[markets.cna.instruments.limits]`); the
confirmation takes the source's own values and counts the differences. The industries come from a source of their own
(`industries`), read after the close and carried from version to version, so a list without them loses none. Every publication of a day raises its
revision and replaces its rows and header in one transaction of the primary store (never the MySQL buffer, which
kunlun-data cannot read; an attempt fails and is retried instead). Older rows are deleted only after a new day is
ready, so the newest three ready days stay through failures. kunlun-quote's admin interface and command line are the
only places that fetch by hand.

- **Readers.** kunlun-data answers `cna_instrument_days` (the newest headers, with `latest_day` and
  `latest_status`) and `cna_instruments` (keyset pages of one day and revision; `changed` when the revision moved
  between pages) from the quote database read-only, header and rows of a page in one read transaction. The gateway
  serves them to clients as `0x23`/`0xA4` within a 48 KiB byte budget; kunlun-system to the manager-app as
  `instrument.days` and `instrument.list` (prices as decimal strings), caching nothing.
- **Clients.** The trading App reads the head at login and reconnect, at 08:10 Shanghai time, on each notice of a
  version it does not hold, and on a click of its status bar's instrument count, every 2 minutes between 08:10 and 15:00
  while today's master is not ready, and holds the master in memory; it also saves the codes, names, boards, units
  and industries of every complete master read on the computer (`cache/instruments.json`) and starts a run's first login, or a login to
  another server, with them, without prices, status or flags, until it has read the whole day. Against a gateway
  without the master (4004) it shows codes alone and asks again only after the next login or reconnect, or that
  click. The manager-app
  reads at sign-in, at 08:10, and every 2 minutes between 08:10 and 15:00 while today is not ready; its `重新读取`
  only reads again.
  Both name instruments `名称 (代码)` under `商品` headers and fall back to codes without a master. While the master
  held is not today's on a trading day, names and flags stay and the previous close and limits are hidden.
- **Not an order check.** The account gate and order's market resolution keep using the instrument file
  (`instruments.toml`, `StaticSymbolRepository`); no order is refused because of the daily master (§6).
- **Compatibility.** Every part can be upgraded alone: an older App never asks and ignores notice kind 6; a newer App
  against an older gateway gets 4004 and shows codes; an older gateway skips the `instruments` events; an older
  kunlun-data answers the new query kinds with an error, which the gateway turns into `unavailable`
  ([deployment §2.13](deployment.md#213-instrument-master-kunlun-quote-kunlun-data-gateway)).

## 5. Reliability Design

### 5.1 RedundantChannel

K4, K5, K6a, K6b, K7, K10, K11, K12, K14, K15, K17, K18, K19, K22, K23, K25, K26, K27, K28, K30, and K31 use `kunlun_common` `RedundantChannel` on the client side and
`redundant_tcp_server` on the server side, providing:

- A monotonically increasing sequence per channel. The server retains its sequencer by channel ID across reconnects and returns NACK on gaps.
- HandshakeAck and CumulativeAck always report the highest contiguous committed sequence for the channel. Commit
  progress is keyed by channel ID and shared across connections. After reconnect, the client retransmits unacknowledged
  frames and the server sequencer deduplicates them. Server pushes move to the newest live connection for the channel.
- A client outbox that retains frames until acknowledgment and retransmits after reconnect. Its byte limit applies backpressure.
- Multiple connection slots: cross-host K5, K6a, K18, K22, and K23 use one active and one standby connection and fail over on disconnect.
- Three acknowledgment models: `cumulative` advances only after server processing; `resend` on K5 permits replay of
  unacknowledged frames during retention, deduplicates by business idempotency key, and returns envelope Reject through
  `RejectNotifier`; and
  `fire_and_forget`.

### 5.2 Acknowledgment points: end-to-end at-least-once delivery to account

Each hop commits upstream only after downstream processing and acknowledgment complete:

| Hop            | Commit point                                                                                                                             |
|----------------|------------------------------------------------------------------------------------------------------------------------------------------|
| account ← K4   | After applying the report to OrderCache, ReplyCache and its WAL, and the dedup set, then enqueueing it to the shard                      |
| account ← K4 (queued order, cancel of a queued order) | After the `QUEUED` or `CANCELED` record is synced to `{data_dir}/queue/offhours.wal` and the order cache is written           |
| account → K5 (release) | `RELEASING` is stored before the order enters its shard; `RELEASED` once forwarded. A restart sends a `RELEASING` order again with the same order_id and ClOrdID, and order ignores the duplicate |
| account risk engine → K5 | With `[risk] fsync_before_forward` (the default) the records a shard batch wrote to `{data_dir}/risk/shard-{n}/` are flushed before any order of the batch is forwarded; a resent order of the off-hours queue is recognized by its order_id and holds nothing twice (§4.12) |
| dispatch ← K6b | After account's K4 acknowledgment for the corresponding `ReplyForward` arrives                                                           |
| reply ← K6a    | After dispatch's K6b acknowledgment for the Ver=11 frame arrives; dead-letter reports remain ordered behind earlier unacknowledged items |
| order journal  | After a K6a acknowledgment covers the report, advance and journal the acknowledged high-water mark                                       |
| data ← K11     | After the payload's rows are committed to the database or written to the local spool (bad items: to the dead-letter file)                |
| position ← K14 | After the report is applied and appended to position's WAL; reply does not wait for it (it is not part of the K6a commit)               |
| data ← K17     | As for K11; position advances its export cursor only over acknowledged fills                                                             |
| data ← K28     | After the write set's transaction committed (remote MySQL primary, SQLite buffer, or local SQLite primary); kunlun-system applies a change only after that answer |
| system → K7/K25/K26 push | A publication is pushed only after its write set committed; a consumer acknowledges (`0x07`) after applying the view and syncing its last-applied file (position: after syncing the transfers' WAL records) |
| emergency journal | A suspension is pushed and answered only after its journal line is synced                                                 |

Malformed payloads and payloads from disallowed sources are also committed so they cannot block cumulative acknowledgments.

### 5.3 Order journal

- One append-only file per market and trading day at `{data_dir}/{fx|cna}/{YYYYMMDD}.journal`. Every record has a CRC;
  a partial tail is truncated on open.
- Journal and group-commit to disk **before** sending over K6a.
- Replay the current-day journal at startup to rebuild the order index and engine book and restore tag 34, ExecID sequence,
  and the acknowledged high-water mark. Retransmit unacknowledged reports with `43=Y`, preserving tags 49, 56, 34, 17,
  and 60 while updating only tag 52.
- Tag 34 increments from 1 per (49,56) each trading day, calculated using each market's time zone and rollover time.

### 5.4 Deduplication

- account keys one dedup set per trading day by (49,56,34), rebuilt from the ReplyCache WAL at startup. Duplicates are acknowledged but not reapplied.
- order uses `order_id` as the idempotency key for new orders and each cancel/replace request's own `order_id`; K5 replays are silently ignored.
- Client reports are **best effort** and may be duplicated by `43=Y` replay, K6b replay, or multiple sessions for one account.
  Clients must deduplicate by trading day plus (49,56,34), not reply_seq, which may change on replay. `kunlun-cli` implements this.

### 5.5 Client-facing semantics

- Slow consumers are disconnected if the session downstream queue remains full through the grace period. After reconnect,
  use `Query` with `RepliesSinceSeq` or `RepliesSinceUs` for recovery.
- `OrderStatus` from account and `ExecReport` from reply have independent sources and no cross-stream ordering guarantee;
  a fill may reach the client before account state is updated.
- Statuses of off-hours queue orders exist only as `OrderStatus` and in `Query Orders`; `RepliesSinceSeq` and
  `RepliesSinceUs` carry reports of order only, so a client that reconnects learns of queued orders from `Query Orders`.
- system allocates reply_seq ranges with step 1 by default. Values are contiguous within a range and reveal gaps, but a
  reply restart always switches ranges. Use `RepliesSinceUs` to recover across range boundaries.
- The gateway serves K1 on its primary port and its backup ports alike (one process, one connection limit and one
  blocklist). The SDKs (trading, manager, update) try the primary address and then each backup port while one cannot
  be connected to (refused, unreachable, timed out, closed during the TLS handshake); an unresolvable host or an
  unverifiable certificate ends the attempt at once, and a connection whose login was answered or cut off never moves
  to another port. A reconnect starts at the port of the last accepted login. Moving to another port is an ordinary
  reconnect: new login, backfill, deduplication by FIX key, market data subscribed again, no order resent. The
  backup ports protect against a blocked path to one port, not against a stopped gateway or the Gateway host.

### 5.6 Sequence ranges

system stores allocated ranges in one append-only distribution log and **responds only after write and fsync**. On restart,
it scans the file and continues after the maximum, preventing reuse across trading days and restarts. account prefetches
the next range below `prefetch_ratio`, writes ranges and issued IDs to its WAL, and resumes after the highest issued ID.

### 5.7 Log and audit storage (K11)

```text
account / dispatch: record() ── try_send ──► bounded queue ──► reporter task ── LogBatch ──K11──►
  kunlun-data: intake worker ─► writer queue ─► batched INSERT ─► log_event / audit_event ─► ack
                                    │ database failing past [writer] max_retry_ms
                                    └► spool ({data_dir}/spool, JSONL + fsync) ─► ack
                                         └► replayer, once the database is ready again
```

- The business path never waits for kunlun-data: `record()` only enqueues and drops (counting) when the queue is
  full. A stopped kunlun-data delays nothing; senders keep unacknowledged payloads in their outbox and resend them.
- Each reporter process draws a random `boot_id` and numbers items with one `seq` counter. kunlun-data keeps one row
  per `(boot_id, seq)`, so resends and repeated spool replays are skipped as duplicates.
- While the database is unavailable, batches go to the size-capped spool and are acknowledged; the spool is replayed
  oldest file first once the database is ready. Only a full spool holds acknowledgments, which pushes back to the
  senders.
- Rows and payloads that can never be stored go to the dead-letter file and are acknowledged, so bad input never
  stalls the channel. Retention purges old `log_event` rows in batches; `audit_event` rows are kept by default.

### 5.8 Positions and PnL (kunlun-position)

```text
reply ─K14─► position ─► WAL {data_dir}/{FX trading day}/position.wal + position.snapshot
                      ─► end of day {data_dir}/eod/{market}/{day}.jsonl (+ .r{N}.jsonl revisions)
reply FIX log ─► reconciler (startup, every interval_ms, and whenever a copy shows a gap) ─► same booking path
position ─K17 PositionBatch─► kunlun-data ─► position_fill, position_fifo_match, position_pnl,
                                             position_pnl_history, position_mark, position_lot_eod,
                                             position_target_event
dispatch ─K15─► position ─► answer computed from the engine at query time
dispatch ─K15 0x19─► position ─► target change: WAL TargetRec 0x0C (synced) ─► one answer
quote ─K18 calendar─► position ─► target-day calendar ─► {data_dir}/calendar/cna.json (cache)
```

- **Never in the order path.** reply's copy is bounded by `[position_link] send_deadline_ms` and a circuit
  breaker; a stopped or slow position costs reply nothing. The intake commits K14 only after the WAL append.
- **Recovery.** At startup position loads its newest snapshot, replays the WAL after it, rolls the markets whose
  day moved while it was down, reads reply's FIX log after its saved offsets, and only then binds K14/K15 and
  reports ready. While running, a reply_seq gap or a cumulative-quantity gap holds the report until the missed ones
  are read back from the FIX log (at most `gap_wait_ms`), so tracks keep ExecID order.
- **Export.** Fills and FIFO matches follow the WAL with a cursor that moves only over what kunlun-data
  acknowledged; the latest figures of changed nodes are flushed every `pnl_flush_ms` (fill-driven) or
  `mark_refresh_ms` per level (price-driven); history samples are taken every `history_interval_ms`; final figures,
  lots, and closes follow each rollover. Every reconnect resends the current day in full. Writes are idempotent, so
  resends are always safe; position never waits for kunlun-data. Target events (`TargetRec`, WAL record `0x0C`) are
  read from the WAL in order with the fills and move the same cursor, so a day that held only target changes is
  acknowledged and its WAL directory removed like any other.
- **Targets.** The target book (every key ever changed, with its version, active target, last event, and last
  expiry) is part of the snapshot and is rebuilt by replaying `TargetRec` records; a change is answered only after
  its record is synced (otherwise `6000`). At each rollover the targets of earlier days end with `expire` records
  written after the `Rollover` record; replaying `Rollover` ends nothing. The target day is decided with
  kunlun-quote's calendar (`[calendar] source = "quote"`: pushed over K18, or asked by `0x14` queries with
  `[quote] source = "service"`), its cache at `{data_dir}/{[calendar] cache_dir}` until kunlun-quote answers, and
  `[targets] holidays_file` for the years neither covers; `GET /admin/targets` shows the settings, the calendar in use
  (`origin` `quote`, `cache`, `file`, or `weekdays`), the target day a change would get now, and every key
  ([configuration §13.16, §13.17](configuration.md)).

Reading the tables (amounts are `DECIMAL(38,10)` on MySQL and exact decimal `TEXT` on SQLite; read them with
`CAST(col AS CHAR)`):

| Table | Natural key | Written | How to read |
|---|---|---|---|
| `position_fill` | `exec_id` | insert-ignore | one row per fill, with `fee`, `tax`, `ch_source` (`config`), and `source` (`live`, `fix_log`, `seed`) |
| `position_fifo_match` | `(close_exec_id, open_exec_id, rev)` | insert-ignore, every revision kept | the matches of a track and day are the rows with `rev` = `fifo_rev` of that track's symbol row (`level` 3) in `position_pnl` for the same `trading_day`, market, account, symbol, and trade class; other revisions are superseded |
| `position_pnl` | `(trading_day, market, level, node_key, ccy)` | upsert, only by a greater `version` | the latest figures of each node; `is_final = 1` once the day ended; a correction after the end of the day replaces the final row with a greater `version` and `revision` N; symbol rows carry `fifo_rev`, the day's matched fills (`intraday_*`), and the round (`round_since_day`, `lc`, `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`, `ended_lc`, `ended_qty`; NULL on other rows); rows of the total, funds, accounts, and symbols carry the drawdown (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`, and on symbol rows `ended_mdd`, `ended_round_pnl`; NULL on order rows and while a node has none); every row carries `market_value`, and the rows of the total, funds, and accounts the summary of their day (`cash_transfers`, `cash_flows`, `cash`, `intraday_realized`, `intraday_unrealized`, `intraday_partial`, `session_open`, §4.6; NULL on symbol and order rows) |
| `position_pnl_history` | the `position_pnl` key and `as_of_us` | insert-ignore, purged after `[retention] position_history_days` | intraday samples of the configured levels, symbol rows with the same columns |
| `position_mark` | `(trading_day, market, symbol)` | upsert, only by a greater `ts_us` | the mark the figures used (`kind`: 1 last trade, 2 manual, 3 previous close, 4 close, 5 quote, 6 seed) and the close |
| `position_lot_eod` | `(trading_day, market, full_account, symbol, trade_class, open_exec_id, revision)` | insert-ignore | open lots at the end of each day; take the newest `revision` per (trading_day, market, account, symbol, trade class) |
| `position_target_event` | `(full_account, market, symbol, rev, revision)` | insert-ignore, kept for good | one row per change of a target: `action` `set` or `clear` (`source` `client`, with `session_id`, `request_id`, `base_rev`, and the replaced target in `prev_side`/`prev_amount`), `expire` at the rollover (`source` `rollover`, with the day's totals `day_buy_qty`, `day_buy_amt`, `day_sell_qty`, `day_sell_amt`), and `revise` when a late fill corrects those totals (the `rev` of its `expire`, `revision` 1, 2, …); the final totals of an ended target are those of the row with the highest `revision` of its `rev`; `side` 1 buy, 2 sell; `trading_day` is the target day |

`node_key` is `T` (total), `F|{fund}`, `A|{account}`, `S|{account}|{symbol}|{class}` (symbol), `O|{order_id}`
(order), or `C|{account}|{symbol}|{class}` (carry row). Fund and total rows are stored as well (`accounts` = the
number of accounts), so reports need no aggregation in SQL. The current matches of one account and day:

```sql
SELECT m.close_exec_id, m.open_exec_id, m.qty, CAST(m.realized AS CHAR) AS realized
FROM position_fifo_match m
JOIN position_pnl p ON p.level = 3 AND p.trading_day = m.trading_day AND p.market = m.market
  AND p.full_account = m.full_account AND p.symbol = m.symbol AND p.trade_class = m.trade_class
  AND m.rev = p.fifo_rev
WHERE m.full_account = 'A0010000001' AND m.trading_day = 20261030;
```

Their `realized` adds up to the symbol row's `realized` of that day, except the rows of a recall at a cost basis
(`close_exec_id` `RECALL-{txn_uid}`, `close_order_id` 0, `close_px` = the basis, no closing fee or tax): their
`realized` goes to `cum_realized` instead, so on the recall's day `cum_realized` grows by more than the previous day's
`realized`; count the `RECALL-` rows apart when reconciling the two.

A track's established and liquidation cost of a day are `avg_cost` and `lc` of its symbol row with `is_final = 1`;
`position_pnl_history` shows how they moved during the day. `round_since_day` is the start day of the running round
(`0`: held before tracking started; also `0` on a flat row that only carries a round ended that day), `lc_qty`,
`lc_amt`, `lc_fee`, and `lc_tax` its closes, `ended_lc` and `ended_qty` the round that ended that day. `lc` and
`ended_lc` are stored cut toward zero beyond ten decimal places and may be negative. The closes of a running round
that started on a known day can be checked against the track's FIFO matches from `round_since_day` on (each day at
its `fifo_rev`); the query and its preconditions are in the module documentation of
`services/data/src/store/position.rs` (section "Rounds").

A node's drawdown of a day (§4.6) is that of its row with `is_final = 1`, taken at the day's close: `dd_since_day`
the window's start day, `dd_base` the P&L to date (`cum_realized + unrealized`) then, `dd_peak` and `mdd` its high and
largest fall with the row's own point included (live rows and history samples at their mark, today's range so far
folded into `mdd`), `mdd_capital` the denominator of that row (the deposits, so a later transfer does not change a
stored percentage `mdd / mdd_capital`), and on symbol rows `ended_mdd` and `ended_round_pnl` the round that ended
that day. A symbol row's window is the running round of its track (`dd_since_day` its start, NULL while the track is
flat); the window of an account, a fund, or the total never resets. `dd_peak` follows the closing P&L to date, while
`mdd` also takes each day's adverse point (the positions at the day's low or high, §4.6), which the table does not
hold: the largest fall of the closing P&L to date below its running high since `dd_since_day` is a lower bound of
the `mdd` of the last final row. The percentage query and that closing-only recomputation are in the module
documentation of `services/data/src/store/position.rs` (section "Drawdown").

### 5.9 kunlun-system's store and kunlun-data outages

Trading never depends on kunlun-system's store: logins and order checks use the last applied directory, reports
and PnL flow as before. An outage of kunlun-data only pauses manager writes.

| Store mode | When | Manager writes | Emergency suspension | Publications |
|---|---|---|---|---|
| `normal` | kunlun-data's system store open | Stored, then answered | As a normal write with a security publication | As scheduled |
| `data_unavailable` | K28 not connected, or the launcher saw kunlun-data exit | E6100 `data_unavailable`, nothing sent | Emergency channel | Postponed; caught up afterwards |
| `data_starting` | kunlun-data answers `not_ready`, or journaled suspensions are being written | E6100 `data_starting` | Emergency channel | Postponed |
| `in_doubt` | A write set got no answer; it is resent with the same id until kunlun-data answers | E6100 `in_doubt` (with the write set for the request concerned) | Emergency channel | Postponed |
| `degraded` | The state has not been loaded since start | E6100 `degraded`; logins refused | Not available | None |
| `blocked` | E9201/E9202 from kunlun-data, a storage-check mismatch, a reconciliation difference, a refused emergency write, or a damaged emergency journal | E9200 (E9204 for the journal) | Not available | None |

- **Retries.** E6100 is retriable: the manager SDK keeps the write in its retry queue with the same `request_id` and
  sends it again (1 s doubling to 15 s, at least `retry_after_ms`, for at most 10 minutes), so a write is applied
  once whatever the number of attempts.
- **Launcher restart.** With `[launcher.data] restart = "on-failure"`, kunlun-system starts kunlun-data again after
  a crash: not after exit codes 0, 2 (configuration) and 6 (migration or schema), first after 2 s, each next wait
  doubling up to 60 s; after 5 restarts within 10 minutes the next exit gives up. The launcher tells the store at
  once, so writes stop being sent without waiting for K28 to time out, and the restarts reach the manager-app in
  `store.mode` events. After a restart the K13 probe only shows that the listener is bound; the store reopens over
  K28 and waits for `ok`.
- **Emergency channel.** While kunlun-data is unavailable or a write is in doubt, an admin can still suspend an
  account (`account.emergency_suspend`, or `kunlun-system emergency suspend` on the Middle Office host). kunlun-system appends the
  suspension with a complete emergency publication (the newest pushed `auth` and `trading` views with the account
  suspended, `reason = emergency`, the next generation) to its local journal, syncs it, pushes it to dispatch and
  account, and answers "suspended, pending database write". Once kunlun-data is back, the pending suspensions are
  the first write set (account row, publication, audit row, acknowledgments), before any other write; the journal
  is then archived. The journal is the only local persistence of kunlun-system's domain and holds password hashes
  (mode 0600; [deployment](deployment.md)).

## 6. Stub Interfaces and Future Database Integration

The following interfaces default to file-backed or fixed-behavior implementations. They can be replaced with production implementations, such as database-backed implementations, without changing their callers:

| Interface                            | Location                          | Default Implementation                                                                                     | Purpose                                                                                                                  |
|--------------------------------------|-----------------------------------|------------------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------|
| `SymbolRepository`                   | `kunlun_common::product`          | `StaticSymbolRepository` (`instruments.toml`)                                                              | Instrument file: market, exchange, price precision, trading unit, quantity limits, and trading status (the daily instrument master of §4.14 is not behind it) |
| `ClientRepository`                   | `kunlun_common::customer`         | `FileClientRepository` (`clients.toml`); `SwappableClients` replaced by each applied directory publication (`[directory]`) | Client data: status and market permissions                                                                               |
| `Authenticator`                      | `kunlun_common::customer`         | `FileClientRepository` (argon2 password hashes); `AllowAll` is also available under the `dev-stub` feature | Internet login                                                                                                           |
| `RiskEngine` / `RiskEngineFactory`   | `kunlun-account` `risk::engine`   | `PlanEngine` / `PlanFactory` (`risk::plan`, the engine of `libs/kunlun-risk`) with `[risk]` and a tracked market; `PassThroughRisk` (approves every request) otherwise; `UnavailableRisk` (refuses with 6000) when an engine cannot open | Risk managements: evaluate new, replace, and cancel requests; pre-check off-hours queued orders (`check_queued`) and hear of their withdrawal (`release_queued`); apply execution reports; release limits; apply directory settings and risk baselines (`on_directory`, `on_baseline`); report readiness per market (`ready`); flush and publish after each batch (`after_batch`); and persist state |
| `MarketRules`                        | `kunlun-risk` `rules`             | `CnaRules` (A-shares), `FxRules` (FX), registered in a `Rulebook`                                          | One market's risk rules: limit pool and use of an order, open and close parts, fills, releases, replaces, carry-over to a new risk day, baseline figures, market-specific refusals, level rules (§4.12) |
| `OrderSignatureVerifier`             | `kunlun-account` `gate`           | `NoopSignatureVerifier`                                                                                    | Order-signature verification                                                                                             |
| `MarketResolver`                     | `kunlun-order` `router::market`   | `OverrideTable` → `SymbolShapeResolver`; `ProductDbResolver` can use a `SymbolRepository`                  | Market resolution                                                                                                        |
| `TradingEngine`                      | `kunlun_common::engine`           | `SimEngine` from `kunlun-sim-core`, with market rules from `kunlun-sim-fx` / `kunlun-sim-cna`              | Matching engine                                                                                                          |
| `AccountResolver`                    | `kunlun-reply` `resolve`          | `InlineTagResolver` (Tag 57 + Tag 1)                                                                       | Resolve the account from a FIX execution report                                                                          |
| `TradingCalendar` / `TradingSession` | `kunlun_common::market::calendar` | `AlwaysOpen`, `HolidayCalendar`, `SwappableCalendar` (a `HolidayCalendar` replaced while running; quote, order, and account swap in kunlun-quote's trading calendar), and `ScheduledSession` | Trading-day and session validation                                                                                       |
| `AuditSink`                          | `kunlun_common::audit`            | `FileAuditSink` (JSON Lines), `DataAuditSink` (kunlun-data, K11), `TeeAuditSink` (both), `NoopAuditSink`  | Audit records for logins, rejected orders, order halts, and other events                                                 |
| `DispatchRouter` / `AccountRouter`   | gateway / dispatch                | `SingleDispatch` / `SingleAccountLink`                                                                     | Multi-instance routing                                                                                                   |
| `ChargeModel`                        | `kunlun-position` `engine::charges` | `ConfigCharges` (per-market fee and tax rates, rounded up to the minor unit)                             | Fee and tax of each fill                                                                                                 |
| `QuoteSource`                        | `kunlun-position` `quote`         | `QuoteSubscriber` (K18 subscription, pushed bars), `QuoteServiceClient` (K18 `0x14` polling), `FileQuoteSource` (quotes file), `NullQuoteSource` (disabled) | Prices for marks and official closes                                                                                     |
| `MarketModule`                       | `kunlun-quote` `core::module`     | `CnaModule` (A-shares); FX has the interface only                                                          | One market's schedule, fetching, bar state, snapshots, and catch-up behind the shared registry and push hub             |
| `CnaBarSource`                       | `kunlun-quote` `markets::cna::source` | `TencentKline` (Tencent's K-line endpoint), `EastmoneyKline` (Eastmoney's), `SinaKline` (Sina's), `SseMink` (the SSE's own bars, Shanghai symbols only, the after-close authority, never in the chain), `FileBars` (files in Sina's format), `ScriptedBars` (tests); a ranked chain of them | Where A-share 5-minute bars come from                                                                                    |

**Risk hooks of the off-hours queue** (§4.1). A queued order meets the account's risk engine on its shard three times:

| Moment | Hook | Default | Effect of a refusal |
|---|---|---|---|
| Queued or amended in place | `check_queued(account, order, queued)`: `queued` sums the account's other queued orders per side (count, quantity, limit notional) | Pass | The order is not queued (or not amended): the engine's code and text |
| Canceled or expired in the queue | `release_queued(account, order_id, reason)` (`canceled`, `expired`) | Nothing | — |
| Released | `check_new_order`, as every new order | Pass | `'8'` `release: <text>`, the next order goes on |

The pre-check runs as `Change::QueueCheck` on the account's shard, in order with the account's other changes, and
answers the queue; it reserves nothing. An engine that reserves capacity when an order is queued keeps the
reservation by order ID: `release_queued` gives it back, and `check_new_order` at the release turns it into the
order's hold idempotently, since a release interrupted by a restart checks the same order ID again. The risk engine
of §4.12 reserves nothing at the pre-check: it checks the order against the latest state (with the A-share buy
amount of the account's other queued orders added to the CNY pool's use), records only a refusal
(`queue_checked`), and holds the order at its release.

### 6.1 Database Integration

- **kunlun-data**: the only service that holds the credentials of the shared `kunlun` database and connects to it.
  It selects MySQL or SQLite at run time (`[database] backend`, one sqlx `Any` pool), applies the embedded migrations
  at startup (or only verifies them with `run_migrations = false`), and stores K11 log events and audit records. It
  starts and keeps running while the database is unreachable (`/ready` answers 503, batches go to the spool).
  Database-backed business data follows the snapshot rule below, with kunlun-data as the source of the snapshots.
  For bar pages it reads `kunlun_quote.quote_cna_bar`, for the instrument master `quote_instrument_day` and
  `quote_cna_instrument`, with its own connection and a `SELECT` grant (`mysql_cross_db`), after checking kunlun-quote's
  schema version; it never writes there.
- **kunlun-quote**: owns the market-data database `kunlun_quote` with its own account (same MySQL instance, separate
  database, migrations recorded in `_quote_migrations`; the trading calendar's append-only tables and the instrument
  master's tables included), or a
  local SQLite file where no MySQL is available. While
  MySQL is unreachable it writes to a local SQLite buffer with the same schema and replays it idempotently
  afterwards. Its credentials (`KUNLUN_QUOTE_DB_*`) exist only on the Trading Platform host. No other service writes to it.
- **kunlun-system's domain (`kunlun_system`)**: also owned by kunlun-data (`[system_store]`, account `kunlun_sys`,
  credentials `KUNLUN_SYSTEM_DB_*` only on the Middle Office host). With `backend = "mysql"` a remote MySQL server is the primary and a
  local SQLite buffer with the same schema takes writes while it is unreachable, readable by queries and replayed
  in sequence afterwards, followed by a storage check against a local watermark; with `sqlite` a local file is the
  primary. kunlun-system sends write sets (K28) and queries (K12) and never connects to a database; the schema and
  its catalog live in `libs/kunlun-system-schema`.
- **Shared code**: `libs/kunlun-db` holds the configuration types, targets, pools, dialect, migration runner (one
  bookkeeping table per owner), supervision, the SQLite buffer component, and `db-check` used by both services.
- **Client data from kunlun-system**: with `[directory]` on, dispatch and account take their client data from the
  daily directory instead of `clients.toml`: each publication is a complete snapshot applied by replacing an
  `ArcSwap` value, and the last applied one is restored from a local file at start. kunlun-system imports
  `clients.toml` once into an empty store (`[bootstrap] import_clients`).
- **Instrument file and the daily instrument master**: two sources with separate jobs. `instruments.toml` behind
  `SymbolRepository` holds the trading settings the account gate and order's market resolution rely on (enabled
  symbols, quantity bounds, FX instruments, exchange overrides); the daily instrument master kunlun-quote fetches
  (§4.14) is A-share reference data (names, status, previous close, price limits) for the Apps' display and hints,
  read through kunlun-data, and refuses no order. A database-backed `SymbolRepository` that merges both (published by
  kunlun-quote as the calendar is, and swapped in with an `ArcSwap`) would let the gate refuse unknown, suspended, or
  out-of-limit orders; it needs a policy for days whose fetch failed first.
- **Instrument file and client data**: Implement the corresponding traits and load a complete database snapshot into memory, for example by atomically replacing an `ArcSwap` value. Query paths should read memory only and must not query the database on the hot path. Reload the snapshot periodically in the background or in response to notifications. `is_ready()` returns `false` until the first snapshot has loaded, and the account service's order-entry gate rejects orders with `6000 ServiceNotReady`. `FileClientRepository` implements both `ClientRepository` and `Authenticator`; database-backed versions may implement them together or separately.
- **Authentication**: `Authenticator::authenticate` is asynchronous and may query a database or external identity service directly. Run CPU-intensive work such as argon2 verification through `spawn_blocking`.
- **Risk managements**: `RiskEngineFactory::create` creates one engine per shard and receives `&dyn SymbolRepository` and `&dyn ClientRepository`. The same account always maps to the same shard, so the engine does not require internal locking. `checkpoint()` / `fsync()` are called periodically to persist limit state, and `after_batch()` after every batch. The risk settings are kunlun-system's (`kunlun_system.risk_setting_event`, the projection `sys_account.risk`) and reach the engines through the `trading` view; each risk day's baseline is stored in `kunlun_system.risk_baseline` before account receives it (§4.12).
- **Audit**: `AuditSink::record` must not block. `DataAuditSink` hands each event to the service's `DataLogReporter` (bounded queue and background task), and kunlun-data stores it in `audit_event`. account picks its sink from `[account] audit` (JSON Lines files) and `[data_log] enabled` (kunlun-data); with both on, `TeeAuditSink` writes to both. dispatch records login, failed login, and session close events when `[data_log]` is enabled. Other sinks replace the default where each service is constructed.
- **Trading calendar**: `HolidayCalendar::load_file` reads a holiday file containing `YYYY-MM-DD` dates. The A-share holidays are database-backed already: kunlun-quote keeps their versions in `kunlun_quote` (`quote_calendar_*`) and serves snapshots (§4.11), which quote, order, and account merge with their holiday files (`trading_calendar::cache::merge_with_fallback`) and swap into a `SwappableCalendar` without changing its callers.
- The current replacement points are where default implementations are created in each service's startup code: account `app.rs`, dispatch `bootstrap.rs`, order `background_services.rs`, and reply `app`.

## 7. Codebase Structure

```text
common/            kunlun-common
  src/wire/        Client Frame v1 (client), K4 (link), K5 (order), and shared codecs
  src/fix_protocol/  FIX 4.4 utilities and execution-report dialects (dialect, decimal)
  src/market/      Market, Exchange, Price, MarketParams, trading calendars, and symbol patterns; trading_calendar/:
                   the A-share calendar snapshot, the SSE and SZSE parsers, checks V1–V9, the consumers' cache
  src/redundant_*  Reliable channels (client, server, envelope, and configuration)
  src/data_log/    K11 protocol, [data_log] configuration, DataLogReporter, and DataAuditSink
  src/position/    Amount and position types, K17 PositionBatch (data), client position query codec (wire)
  src/quote/       quote contracts: query (0x14) and mark-price rule, subscription control and pushes (0x15, 0x16),
                   A-share bars, admin queries (0x1A), and the SubscriptionClient shared by order, position,
                   gateway, and account
  src/data_query.rs  K23 data queries (bar pages) and the K12 system_* kinds (data_query/system.rs); the instrument
                   master kinds (data_query/instrument.rs)
  src/instrument/   The daily instrument master: boards, flags, statuses, price-limit rules, the `名称 (代码)` label,
                   rows and day headers, the client wire row, GB2312 coverage
  src/manager/      Manager protocol JSON: operations, answers, errors, events, models, field rules
  src/wire/manager.rs  Manager frames 0x02, 0x30, 0x82, 0xB0, 0xB1
  src/directory.rs  Directory views, publications (0x06), acknowledgments (0x07), consumer runtime (directory/consumer.rs)
  src/risk/         Risk settings (TradingEntry.risk), K7 risk_baseline, the risk plan (query kind 10, body kind 8),
                    Notification kind 6
  src/task/         Tasks: goals, content, revisions, the pure evaluation (eval.rs), TradingEntry.tasks, query
                    kind 11 with body kind 10 and Notification kind 7 (wire.rs)
  src/system_store.rs  K28 write sets and answers; src/position/admin.rs: K27 queries
  src/customer.rs, product.rs, engine.rs, audit.rs, account_id.rs, order_types.rs, etc.
services/{gateway,dispatch,account,order,reply,system,data,position,quote}/
services/data/migrations/  Embedded schema migrations, one directory per backend (mysql, sqlite)
services/quote/migrations/ kunlun-quote's schema migrations (mysql, sqlite)
libs/{kunlun-sim-core,kunlun-sim-fx,kunlun-sim-cna,kunlun-db,kunlun-system-schema,kunlun-risk}/
sdk/client/rust/   kunlun-client: trading SDK
sdk/manager/rust/  kunlun-manager-client: manager SDK (retry queue, events)
tools/{kunlun-cli,kunlun-secret}/
apps/kunlun-trading-app/  Desktop trading App (egui)
apps/kunlun-manager-app/  Desktop manager App (Tauri 2 + shadcn-admin; workspace of its own in src-tauri/)
tests/e2e/         End-to-end tests (kunlun-e2e: assembles the full chain from production binaries)
configs/dev/       Development configuration templates and shared data
deploy/            systemd units, Docker Compose configuration overrides, and deployment guide
scripts/           Local lifecycle and packaging scripts
docs/              Documentation
```
