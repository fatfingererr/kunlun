# Client Protocol v1 (K1)

This document defines Client Frame v1, the binary protocol between clients and kunlun. Internet clients connect through gateway over K1. Orders, queries, and reports travel between the client and dispatch; the market-data family (subscriptions to the latest bars, pages of historical bars, and pages of the daily instrument master) is answered by the gateway itself. A connection whose first frame is a manager login (`0x02`) carries the manager protocol of kunlun-manager-app instead and is relayed to kunlun-system (§11); one whose first frame is an update hello (`0x03`) carries the update protocol of kunlun-trading-app, defined in [`update-v1.md`](update-v1.md), and is relayed to kunlun-system's client-update listener. The implementation is in `kunlun_common::wire::client`, with shared encoding rules in `kunlun_common::wire::codec`; the manager frames are in `kunlun_common::wire::manager` and their JSON in `kunlun_common::manager`.

Related documents:

- Report content (FIX 4.4 dialect): [`fix-dialect.md`](fix-dialect.md)
- Error-code catalog: [`../error-codes.md`](../error-codes.md)
- Internal inter-service protocols: [`internal.md`](internal.md)

---

## 1. Transport

| Link | Client          | Destination      | Default Address                                 | Transport                                                               | Login Method                        |
|------|-----------------|------------------|-------------------------------------------------|-------------------------------------------------------------------------|-------------------------------------|
| K1   | Internet client | gateway (Gateway host) | `0.0.0.0:8888` (for example, `192.0.2.10:8888`); backup ports `8889`, `8890` | TLS (`[tls] enabled` by default; plaintext is for local debugging only) | Account + password (`Login kind=1`) |
| K1, K24 | kunlun-manager-app, `kunlun-cli manager` | gateway (Gateway host), relayed to kunlun-system (Middle Office host, `0.0.0.0:7778`) | `0.0.0.0:8888`; backup ports `8889`, `8890` | TLS to the gateway; the gateway relays to kunlun-system with a RelayHeader | Username + password, or a resume token (`ManagerLogin`, §11.3) |
| K1, K29 | kunlun-trading-app (updates) | gateway (Gateway host), relayed to kunlun-system (Middle Office host, `0.0.0.0:7780`) | `0.0.0.0:8888`; backup ports `8889`, `8890` | TLS to the gateway; the gateway relays to kunlun-system with a RelayHeader | None (`UpdateHello`, [`update-v1.md`](update-v1.md)) |

```text
Internet client ──TLS──► gateway :8888 ──K2 relay──► dispatch :8080        orders, queries, reports
                            ├──────────K22──────────► kunlun-quote :9130  market-data subscriptions
                            ├──────────K23──────────► kunlun-data :9110   bar and instrument master pages
Manager client ──TLS──► gateway :8888 ──K24 relay──► kunlun-system :7778  manager protocol (first frame 0x02, §11)
Trading App    ──TLS──► gateway :8888 ──K29 relay──► kunlun-system :7780  update protocol (first frame 0x03, update-v1.md)
```

- gateway forwards order, query, and heartbeat frames unchanged to dispatch; it validates only frame length and first-frame type, not content. Frames from dispatch reach the client unchanged and whole.
- The market-data family (`0x20..=0x2F` upstream, `0xA0..=0xAF` downstream) never reaches dispatch when the gateway serves it: subscriptions with gateway `[market]` enabled (§7.7), bar pages with `[bars]` enabled (§7.8), instrument master pages with `[instruments]` enabled (§7.12), fill history pages with `[fills]` enabled (§7.14). The gateway writes its own frames between dispatch's whole frames, dispatch's first. A market-data request the gateway does not serve is answered with `Reject 4004` echoing its `request_id`, by the gateway or by dispatch, which never serves market data; DMA connections, which go to dispatch directly, therefore have no market data.
- From TCP accept, the TLS handshake and complete first Login frame must finish within `handshake_timeout_ms` (10000 ms by default in gateway and dispatch), or the connection closes.
- The gateway serves the same protocol on its primary port and on each backup port (`[gateway] backup_ports`, 8889 and
  8890 in the shipped configuration), one process behind all of them: one TLS certificate (the TLS name is the host, the
  port plays no part), one connection limit and blocklist across the ports. A client may connect to any of them.
- Client failover: the kunlun clients (the Rust SDKs, the Apps, `kunlun-cli`) try the primary address and then the
  same host on each backup port in order while one cannot be connected to (TCP refused, unreachable or timed out, the
  TLS handshake closed, reset or timed out); with backup ports each TCP connect is limited to 4 s. A host that does not
  resolve or a certificate that does not verify ends the attempt at once. A connection whose login was answered
  (accepted or rejected), or that closed after the login was sent, never moves to another port. A reconnect starts at
  the port of the last accepted login; nothing probes the primary port meanwhile. Switching ports is an ordinary
  reconnect (§7.5).
- Connections are persistent. A successfully authenticated connection becomes a session bound to exactly one account.
- The gateway decides per connection by the first frame: `Login` (`0x01`) goes to dispatch, `ManagerLogin` (`0x02`) to kunlun-system's manager listener (§11.1), `UpdateHello` (`0x03`) to kunlun-system's client-update listener ([`update-v1.md`](update-v1.md)). A manager connection is bound to one manager-app user, not to an account; an update connection to nobody (it only reads releases).

---

## 2. Frame

```text
[u32 BE len][u8 msg_type][payload]
```

| Offset | Length    | Type     | Field      | Description                                                                |
|--------|-----------|----------|------------|----------------------------------------------------------------------------|
| 0      | 4         | `u32` BE | `len`      | Bytes in `msg_type` plus payload, excluding `len`; valid range `1..=65536` |
| 4      | 1         | `u8`     | `msg_type` | Message type, below                                                        |
| 5      | `len - 1` | bytes    | payload    | Parsed according to `msg_type`                                             |

- Frame limit is `MAX_FRAME_LEN = 65536` (64 KiB), with `HEADER_LEN = 5`. `len = 0` or `len > 65536` is a protocol error that closes the connection. gateway enforces `[gateway] max_frame_bytes`, also 65536 by default.
- The payload must be consumed exactly; undefined trailing bytes are a format error.

| Direction     | `msg_type` | Message             | Section    |
|---------------|------------|---------------------|------------|
| Upstream      | `0x01`     | `Login`             | §4.1       |
| Upstream      | `0x10`     | `NewOrder`          | §4.2       |
| Upstream      | `0x11`     | `Cancel`            | §4.3       |
| Upstream      | `0x12`     | `Replace`           | §4.4       |
| Upstream      | `0x13`     | `Query`             | §4.5       |
| Upstream      | `0x14`     | `TargetSet`         | §4.10      |
| Upstream      | `0x20`     | `MarketSubscribe`   | §4.7       |
| Upstream      | `0x21`     | `MarketUnsubscribe` | §4.8       |
| Upstream      | `0x22`     | `BarsRequest`       | §4.9       |
| Upstream      | `0x23`     | `InstrumentsRequest` | §4.11     |
| Upstream      | `0x24`     | `FillsRequest`      | §4.12      |
| Bidirectional | `0x7F`     | `Heartbeat`         | §4.6, §5.7 |
| Downstream    | `0x81`     | `LoginResponse`     | §5.1       |
| Downstream    | `0x90`     | `ExecReport`        | §5.2       |
| Downstream    | `0x91`     | `OrderStatus`       | §5.3       |
| Downstream    | `0x92`     | `QueryResponse`     | §5.4       |
| Downstream    | `0x93`     | `Reject`            | §5.5       |
| Downstream    | `0x94`     | `Notification`      | §5.6       |
| Downstream    | `0xA0`     | `SubscribeResponse` | §5.8       |
| Downstream    | `0xA1`     | `MarketData`        | §5.9       |
| Downstream    | `0xA2`     | `BarsResponse`      | §5.10      |
| Downstream    | `0xA3`     | `MarketNotice`      | §5.11      |
| Downstream    | `0xA4`     | `InstrumentsResponse` | §5.12    |
| Downstream    | `0xA5`     | `FillsResponse`     | §5.13      |
| Upstream      | `0x02`     | `ManagerLogin`      | §11.3 (manager connections) |
| Upstream      | `0x30`     | `ManagerRequest`    | §11.4 (manager connections) |
| Downstream    | `0x82`     | `ManagerLoginResponse` | §11.3 (manager connections) |
| Downstream    | `0xB0`     | `ManagerResponse`   | §11.4 (manager connections) |
| Downstream    | `0xB1`     | `ManagerEvent`      | §11.6 (manager connections) |
| Upstream      | `0x03`     | `UpdateHello`       | [`update-v1.md`](update-v1.md) §3 (update connections) |
| Upstream      | `0x40`     | `UpdateRequest`     | [`update-v1.md`](update-v1.md) §4 (update connections) |
| Downstream    | `0x83`     | `UpdateHelloResponse` | [`update-v1.md`](update-v1.md) §3 (update connections) |
| Downstream    | `0xC0`     | `UpdateResponse`    | [`update-v1.md`](update-v1.md) §4 (update connections) |
| Downstream    | `0xC1`     | `UpdateData`        | [`update-v1.md`](update-v1.md) §4.2 (update connections) |

The manager types appear only on a manager connection, which carries nothing else besides `Heartbeat`; on a trading
connection `0x02` and `0x30` are undefined types. Likewise the update types appear only on an update connection; on a
trading or manager connection `0x03` and `0x40` are undefined types.

Sending a downstream or undefined type upstream returns `Reject 4004` (§8.4). The market-data family is upstream
`0x20..=0x2F` and downstream `0xA0..=0xAF` (upstream + `0x80`); the gateway recognizes it by `msg_type & 0xF0 == 0x20`.

---

## 3. Shared Encoding Rules

| Item              | Rule                                                                                                                                                                                                                                         |
|-------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| Integers          | Always big-endian (`u16`, `u32`, `u64`, `i64`)                                                                                                                                                                                               |
| `str8`            | `[u8 length][bytes]`, UTF-8, maximum 255 bytes                                                                                                                                                                                               |
| `str16`           | `[u16 BE length][bytes]`, UTF-8, maximum 65535 bytes and still subject to the frame limit                                                                                                                                                    |
| `full_account`    | Fixed 11 bytes: four case-sensitive ASCII alphanumeric fund characters plus seven ASCII account digits including leading zeros. Example `A0010000001` = `41 30 30 31 30 30 30 30 30 30 31`. Client messages must always include an account |
| Price             | `[i64 mantissa][u8 scale]`, value = `mantissa × 10^-scale`, scale ≤ 18. Example: 1.08345 = `(108345, 5)`. Scale is significant and determines FIX decimal places                                                                             |
| `client_ref`      | `u32`, nonzero correlation number of an order request, assigned by the client (§3.1). `0` is a format error (`Reject 4005`)                                                                                                                  |
| `client_order_id` | `str8`, the ClOrdID assigned by account (§3.2): exactly 12 ASCII characters; empty in an `OrderStatus` for a new order rejected before an ID was assigned. Downstream only: no upstream message carries a ClOrdID                            |
| `symbol`          | `str8`, 1–16 printable ASCII characters (`0x21..=0x7E`) excluding `=` (`0x3D`) and `\|` (`0x7C`)                                                                                                                                             |
| `password`        | `str16`, maximum 256 bytes                                                                                                                                                                                                                   |
| Boolean           | `u8`; transmit 0/1, decode any nonzero value as true                                                                                                                                                                                         |
| Time              | Field suffix gives units: `_ms` is Unix milliseconds and `_us` is Unix microseconds, UTC                                                                                                                                                     |

Enum values:

| Field                             | Values                                                                                                                                                                                                                                                                 |
|-----------------------------------|------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `market`                          | `0` auto for upstream `NewOrder`, or all markets in downstream `Notification` and `MarketNotice`; `1` FX; `2` China A-shares. Market-data items and `BarsRequest` need `1` or `2`                                                                                     |
| `side`                            | `1` buy, `2` sell, matching FIX 54                                                                                                                                                                                                                                     |
| `ord_type`                        | `1` market, `2` limit, matching FIX 40                                                                                                                                                                                                                                 |
| `tif`                             | `0` DAY, `3` IOC, `4` FOK, matching FIX 59                                                                                                                                                                                                                             |
| `ord_status`                      | ASCII FIX 39: `0x30` `'0'` New, `0x31` `'1'` Partially Filled, `0x32` `'2'` Filled, `0x33` `'3'` Done for Day, `0x34` `'4'` Canceled, `0x36` `'6'` Pending Cancel, `0x38` `'8'` Rejected, `0x41` `'A'` Pending New, `0x43` `'C'` Expired, `0x45` `'E'` Pending Replace |
| `reject_code` / `status` / `code` | `RejectCode` u16; `0` means no error (§9)                                                                                                                                                                                                                              |

### 3.1 Identifiers

| Identifier                  | Type                | Assigned by                                               | Carried in                                                            | Purpose                                                                 |
|-----------------------------|---------------------|-----------------------------------------------------------|-----------------------------------------------------------------------|-------------------------------------------------------------------------|
| `client_ref`                | `u32`               | The client, once per `NewOrder`, `Cancel`, and `Replace`  | Upstream order messages; echoed in `OrderStatus` and `Reject`         | Matches an answer to the request that caused it                         |
| `request_id`                | `u32`               | The client, once per `Query`, `TargetSet`, and market-data request | `Query`, `TargetSet`, `MarketSubscribe`, `MarketUnsubscribe`, `BarsRequest`; echoed in `QueryResponse`, `SubscribeResponse`, `BarsResponse`, and `Reject` | Assembles query chunks and matches an answer or a rejection to its request |
| `order_id`                  | `u64`               | account, from a system range                              | `OrderStatus`, `OrderSnapshot`, `Cancel`/`Replace` target, FIX Tag 37 | Identifies an order; cancels and replaces name the original order by it |
| ClOrdID (`client_order_id`) | 12 ASCII characters | account, for every new order, cancel, and replace request | `OrderStatus`, `OrderSnapshot`, FIX Tags 11 and 41                    | FIX identity of each order message (§3.2)                               |

`client_ref` rules:

- It must not be zero. dispatch refuses a `NewOrder`, `Cancel`, or `Replace` with `client_ref = 0`, and a `Cancel` or `Replace` with `order_id = 0`, while it parses the frame: `Reject{code=4005, client_ref=0}`.
- The server only echoes it. It is not a FIX field and not a ClOrdID, and it is not checked for uniqueness; a client that reuses a value cannot tell the answers apart. The Rust SDK draws `client_ref` and every `request_id` (queries, target changes, and market-data requests) from one per-client counter that starts at 1, skips 0, and continues across reconnects.
- `OrderStatus.client_ref` is the `client_ref` of the `NewOrder` the status answers, or `0` when the status answers no request of this session: account keeps `client_ref` in memory only, so a status produced after an account restart carries `0`.
- `Reject.client_ref` is the `client_ref` of the rejected `NewOrder`, `Cancel`, or `Replace`, the `request_id` of a rejected `Query`, `TargetSet`, or market-data request, and `0` for a frame that could not be parsed and for `Login` and `Heartbeat`. A `TargetSet` must carry a nonzero `request_id` (`Reject 4005` otherwise). Market-data requests must carry a nonzero `request_id` (`Reject 4005` otherwise), and a gateway that rejects one as malformed still echoes the `request_id` it finds at payload offset 11.

### 3.2 Server-Assigned ClOrdID

The ClOrdID (FIX Tag 11, wire field `client_order_id`) of every new order, cancel request, and replace request is assigned by account. Clients can neither generate nor set one.

```text
[1 prefix][11 base-62 digits]          exactly 12 ASCII characters, for example Nrcrr9idbTdz
```

| Prefix | Message         | Source ID                            |
|--------|-----------------|--------------------------------------|
| `N`    | New order       | The order's `order_id`               |
| `C`    | Cancel request  | The cancel request's own request ID  |
| `R`    | Replace request | The replace request's own request ID |

- The token is the source ID passed through a Feistel format-preserving permutation of `[0, 62^11)` and written as 11 base-62 digits (`0-9A-Za-z`, case-sensitive, fixed width with leading zeros). Its round keys derive (Blake3 keyed hash) from account's 32-byte master key `KUNLUN_CLORDID_KEY`, salted with the account service trading day (`YYYYMMDD`; the day boundary follows `[account] trading_day_market`).
- Order IDs and request IDs come from one allocator that never reuses a value, and the permutation is a bijection, so ClOrdIDs are unique within the trading day; account performs no duplicate check.
- Without the key a token can be neither predicted nor decoded to its ID. Treat ClOrdIDs as opaque, case-sensitive strings.
- account stores each ClOrdID in its WAL; a restart never regenerates one.
- `OrderStatus` and `OrderSnapshot` carry the order's `N` ClOrdID. FIX reports carry the ClOrdID of the message that triggered the report in Tag 11 and the original new order's ClOrdID in Tag 41 ([`fix-dialect.md` §4](fix-dialect.md#4-358-executionreport-body)). The `C` and `R` ClOrdIDs therefore reach the client only in FIX reports (150=4, 150=5, 35=9).

---

## 4. Upstream Messages

All offsets below are relative to the payload start (frame offset 5).

### 4.1 `Login` (`0x01`)

This must be the first frame and may be sent only once (§6).

`kind = 1` (password):

| Offset | Length | Type    | Field              | Description                                    |
|--------|--------|---------|--------------------|------------------------------------------------|
| 0      | 1      | `u8`    | `kind`             | `1`                                            |
| 1      | 11     | Account | `full_account`     | Account to bind                                |
| 12     | 2      | `u16`   | `password_len` (N) | `0..=256`                                      |
| 14     | N      | UTF-8   | `password`         | Plaintext password protected in transit by TLS |

Any other `kind` value is rejected: the server answers with a `LoginResponse` whose `reject_code` is `2200` or `4005` and closes the connection (§6.3).

### 4.2 `NewOrder` (`0x10`)

| Offset | Length | Type    | Field            | Description                                                       |
|--------|--------|---------|------------------|-------------------------------------------------------------------|
| 0      | 11     | Account | `full_account`   | Must equal the session-bound account                              |
| 11     | 4      | `u32`   | `client_ref`     | Nonzero; echoed in the answering `OrderStatus` or `Reject` (§3.1) |
| 15     | 1      | `u8`    | `market`         | `0` auto, `1` FX, `2` China A-shares                              |
| 16     | 1      | `u8`    | `symbol_len` (S) | `1..=16`                                                          |
| 17     | S      | ASCII   | `symbol`         | For example, `EURUSD` or `600519`                                 |
| 17+S   | 1      | `u8`    | `side`           | `1` buy, `2` sell                                                 |
| 18+S   | 1      | `u8`    | `ord_type`       | `1` market, `2` limit                                             |
| 19+S   | 1      | `u8`    | `tif`            | `0` DAY, `3` IOC, `4` FOK                                         |
| 20+S   | 8      | `i64`   | `price_mantissa` | Must be positive for a limit order; zero for a market order       |
| 28+S   | 1      | `u8`    | `price_scale`    | `0..=18`; zero for a market order                                 |
| 29+S   | 8      | `u64`   | `qty`            | Must be positive; FX base-currency units or A-share shares        |

Payload length = `37 + S`.

- Wire validation checks a nonzero `client_ref`, `qty > 0`, positive limit price, nonnegative market-order mantissa, and the symbol format. Failure returns dispatch `Reject 4005`.
- The message carries no ClOrdID. account assigns the order's `order_id` and its `N` ClOrdID after its gate; both arrive in the answering `OrderStatus` (§5.3).
- Market orders must use `(0, 0)`; account rejects a priced market order with `OrderStatus` code `5005`.
- With `market = 0`, resolve through override table, instrument master, then symbol pattern. Unresolved orders receive `5002`; no market is assumed.

### 4.3 `Cancel` (`0x11`)

| Offset | Length | Type    | Field          | Description                                                  |
|--------|--------|---------|----------------|--------------------------------------------------------------|
| 0      | 11     | Account | `full_account` | Must equal the session-bound account                         |
| 11     | 4      | `u32`   | `client_ref`   | Nonzero; echoed in a `Reject` of this request (§3.1)         |
| 15     | 8      | `u64`   | `order_id`     | `order_id` of the original order to cancel; must not be zero |

Payload length = 23.

### 4.4 `Replace` (`0x12`)

| Offset | Length  | Type             | Field          | Description                                                  |
|--------|---------|------------------|----------------|--------------------------------------------------------------|
| 0      | 11      | Account          | `full_account` | Must equal the session-bound account                         |
| 11     | 4       | `u32`            | `client_ref`   | Nonzero; echoed in a `Reject` of this request (§3.1)         |
| 15     | 8       | `u64`            | `order_id`     | `order_id` of the original order to modify; must not be zero |
| 23     | 10 or 9 | `replace_change` | `change`       | Either new price or new quantity                             |

Cancel and Replace name the original order only by its `order_id`, looked up within the session's account; an unknown `order_id` returns `Reject 5006`. account gives each accepted request its own request ID and a `C` (cancel) or `R` (replace) ClOrdID (§3.2), which appear in FIX Tag 11 of the resulting report; Tag 41 carries the original order's `N` ClOrdID.

`replace_change` substructure:

| Form            | Bytes                                       | Description                                                                        |
|-----------------|---------------------------------------------|------------------------------------------------------------------------------------|
| Change price    | `[u8 1][i64 mantissa][u8 scale]` (10 bytes) | New price must be positive; rejected with `5005` for a market order                |
| Change quantity | `[u8 2][u64 qty]` (9 bytes)                 | New **total order quantity**, positive and greater than cumulative filled quantity |

Markets that do not support replacement return `5008`.

### 4.5 `Query` (`0x13`)

| Offset | Length | Type    | Field          | Description                                  |
|--------|--------|---------|----------------|----------------------------------------------|
| 0      | 11     | Account | `full_account` | Must equal the session-bound account         |
| 11     | 4      | `u32`   | `request_id`   | Client-defined and echoed in `QueryResponse` |
| 15     | 1      | `u8`    | `kind`         | Query type                                   |
| 16     | 8      | `u64`   | `arg`          | Interpreted by `kind`                        |

`QueryKind`：

| `kind` | Name              | `arg`             | Response Content                                                             |
|--------|-------------------|-------------------|------------------------------------------------------------------------------|
| `1`    | `Orders`          | 0 (unused)        | `OrderSnapshot` for every current-day order in the account                   |
| `2`    | `Order`           | `order_id`        | One `OrderSnapshot`; if absent, `status = 5006` with empty content           |
| `3`    | `RepliesSinceSeq` | `reply_seq`       | Current-day reports whose `reply_seq` is **greater than** `arg`; 0 means all |
| `4`    | `RepliesSinceUs`  | Unix microseconds | Current-day reports received by account **after** `arg`                      |
| `5`    | `Positions`       | 0 (unused)        | `PositionSnapshot` for every position of the account (symbol × trade class), flat ones included |
| `5`    | `PositionsIntraday` | 1               | The same positions, each with the day's fills of the position matched against each other (body kind 9, `PositionIntraday`); a server that predates it answers like `arg` 0 |
| `5`    | `PositionsCosts`  | 2                 | The positions of `arg` 1, each also with its round: the position since it last left zero, the liquidation cost of the round's closes, and the last round that ended on the trading day (body kind 11, `PositionCosts`); a server that predates it answers like `arg` 0 |
| `5`    | `PositionsDrawdown` | 3               | The positions of `arg` 2, each also with its drawdown window: the start day, the P&L to date when the round started, its highest value up to the last close and the largest fall from it, each day's low or high and today's so far included, and the round that ended on the trading day (body kind 12, `PositionDrawdown`); a server that predates it answers like `arg` 0 |
| `6`    | `AccountPnl`      | 0 (unused)        | `PnlSnapshot` per (market, currency) of the account                          |
| `6`    | `AccountPnlDrawdown` | 1              | `PnlSnapshot` per (market, currency) of the account, each with the account's drawdown window (body kind 13, `PnlDrawdown`); a server that predates it answers like `arg` 0 |
| `7`    | `OrderPnls`       | `order_id`, 0 = all | `OrderPnlSnapshot`: with 0, per position the carry row and every order of the current trading day; otherwise that order only, or `status = 5006` with empty content |
| `8`    | `Targets`         | 0 (reserved)      | `TargetSnapshot` for every symbol the account has a position in (any trade class, flat ones included) or an active target for (§7.9) |
| `9`    | `AccountCash`     | 0 (reserved)      | `CashSnapshot` per currency in which the account has cash booked from transfers or A-share fills, or FX positions |
| `10`   | `RiskPlan`        | 0 (reserved)      | The account's risk plan of the risk day (body kind 8): the header, the mode of each market, the trading limit per currency, and the inventory levels per symbol (§7.10) |
| `11`   | `Tasks`           | 0 (reserved)      | The account's tasks as the `trading` view the account service applied carries them (body kind 10): the header, every task with its goals and newest daily judgement, and the previous goals of a task whose newest revision changed them (§7.11) |

Queries do not count toward the order-entry rate limit. Kinds 1–4, 10, and 11 are answered by the account service; kinds
5–9 by the position service, with the figures at the time of the query (ask again for fresh ones: late fills,
corrected closes, new prices, and target changes of other connections change them). When the position service is
unavailable, a kind 5–9 query is answered with one empty `QueryResponse` and `status = 6003` (`4004` on a server
without it, `6001` when too many position requests are pending); orders and kinds 1–4 are not affected. A server
that keeps no targets answers kind 8 with `status = 4004` and an empty body (§7.9) and still answers kind 9. A server
without risk control (no tracked market) answers kind 10 with `status = 4004` and an empty body (§7.10). An account
service that applies no directory views, or has not applied a `trading` view yet, answers kind 11 with
`status = 4004` and an empty body: tasks are not available, which is not the same as an account without tasks (a
Header alone, §7.11). Kinds 5 and 6 take any other `arg` as 0. The `arg` of kinds 8–11 must be 0; an unknown
`kind` or another `arg` is rejected (`Reject 4005`), also by a dispatch built before kind 10 or 11 existed.

### 4.6 `Heartbeat` (`0x7F`, Upstream)

| Offset | Length | Type  | Field   | Description                           |
|--------|--------|-------|---------|---------------------------------------|
| 0      | 8      | `u64` | `ts_ms` | Client send time in Unix milliseconds |

The server immediately returns a downstream `Heartbeat` (§5.7).

### 4.7 `MarketSubscribe` (`0x20`)

Subscribes the connection to the latest bars of some symbols (§7.7).

| Offset | Length | Type       | Field          | Description                                                                        |
|--------|--------|------------|----------------|------------------------------------------------------------------------------------|
| 0      | 11     | Account    | `full_account` | Must equal the session-bound account                                               |
| 11     | 4      | `u32`      | `request_id`   | Nonzero; echoed in `SubscribeResponse` or `Reject` (§3.1)                          |
| 15     | 1      | `u8`       | `flags`        | Bit 0 `replace`: the items become the connection's whole set; other bits must be 0 |
| 16     | 2      | `u16`      | `count` (N)    | `0..=50` (`MAX_MARKET_ITEMS`)                                                      |
| 18     | …      | `item` × N | `items`        | Symbols to subscribe                                                               |

`item` is `[u8 market][str8 symbol]`: `market` `1` FX or `2` China A-shares (`0` and undefined values are a format
error), `symbol` as in §3. Payload length = `18 + Σ(2 + S_i)`.

- Answered by one `SubscribeResponse` (§5.8) listing the connection's whole set, followed by the current value
  (`MarketData`, §5.9) of every accepted symbol the gateway has a value for, including symbols the connection already
  had. A symbol no other connection subscribes gets its value as soon as kunlun-quote delivers it.
- With `replace`, symbols of the connection that are not listed are unsubscribed; `replace` with `count = 0`
  unsubscribes everything.
- Items the gateway does not accept are listed in `SubscribeResponse.rejected` with a reason; the rest of the request
  still applies.
- Format errors (`Reject 4005`): `request_id = 0`, more than 50 items, undefined flag bits, an invalid market or
  symbol, missing or trailing bytes.

### 4.8 `MarketUnsubscribe` (`0x21`)

Unsubscribes the connection from some symbols, or from all.

| Offset | Length | Type       | Field          | Description                                                                         |
|--------|--------|------------|----------------|-------------------------------------------------------------------------------------|
| 0      | 11     | Account    | `full_account` | Must equal the session-bound account                                                |
| 11     | 4      | `u32`      | `request_id`   | Nonzero; echoed in `SubscribeResponse` or `Reject` (§3.1)                           |
| 15     | 1      | `u8`       | `flags`        | Bit 0 `all`: every symbol of the connection, with `count = 0`; other bits must be 0 |
| 16     | 2      | `u16`      | `count` (N)    | `0..=50` (`MAX_MARKET_ITEMS`)                                                       |
| 18     | …      | `item` × N | `items`        | Symbols to unsubscribe                                                              |

`item` is `[u8 market][str8 symbol]`: `market` `1` FX or `2` China A-shares (`0` and undefined values are a format
error), `symbol` as in §3. Payload length = `18 + Σ(2 + S_i)`.

- Answered by one `SubscribeResponse` with the symbols the connection keeps. A listed symbol the connection does not
  have is reported in `rejected` with `not_subscribed`; unsubscribing is otherwise idempotent.
- `all` together with items is a format error (`Reject 4005`), like the errors of §4.7.
- Closing the connection unsubscribes everything; no request is needed before a logout.

### 4.9 `BarsRequest` (`0x22`)

Asks for one page of historical bars of one symbol (§7.8).

| Offset | Length | Type    | Field            | Description                                                                                                 |
|--------|--------|---------|------------------|-------------------------------------------------------------------------------------------------------------|
| 0      | 11     | Account | `full_account`   | Must equal the session-bound account                                                                        |
| 11     | 4      | `u32`   | `request_id`     | Nonzero; echoed in `BarsResponse` or `Reject` (§3.1)                                                        |
| 15     | 1      | `u8`    | `market`         | `2` China A-shares (`1` is answered `unknown_symbol`; `0` and undefined values are a format error)          |
| 16     | 1      | `u8`    | `symbol_len` (S) | `1..=16`                                                                                                    |
| 17     | S      | ASCII   | `symbol`         | For example, `600519`                                                                                       |
| 17+S   | 4      | `u32`   | `period_s`       | Bar period in seconds: `300` (5-minute bars)                                                                |
| 21+S   | 8      | `i64`   | `from_us`        | Start of the range, UTC Unix microseconds on a whole minute                                                 |
| 29+S   | 8      | `i64`   | `to_us`          | End of the range, UTC Unix microseconds on a whole minute                                                   |
| 37+S   | 8      | `i64`   | `cursor_us`      | Only bars ending after it (exclusive); `0` from the start of the range, otherwise inside `[from_us, to_us]` |
| 45+S   | 2      | `u16`   | `limit`          | Bars per page; `0` lets the gateway choose (§7.8)                                                           |
| 47+S   | 1      | `u8`    | `flags`          | Bit 0: also return the last bar while it is still forming; other bits must be 0                             |

Payload length = `48 + S`.

- Answered by exactly one `BarsResponse` (§5.10): bars, an empty page, or a result code saying why there are none.
  Range, period, and cursor rules are answered as result codes, not rejected.
- Format errors (`Reject 4005`): `request_id = 0`, an invalid market or symbol, undefined flag bits, missing or
  trailing bytes.

### 4.10 `TargetSet` (`0x14`)

Sets or clears the trading target of one symbol of the account (§7.9). The gateway forwards it to dispatch unchanged;
dispatch passes it to the position service, which keeps the targets.

| Offset | Length | Type    | Field            | Description                                                                                         |
|--------|--------|---------|------------------|-----------------------------------------------------------------------------------------------------|
| 0      | 11     | Account | `full_account`   | Must equal the session-bound account                                                                |
| 11     | 4      | `u32`   | `request_id`     | Nonzero; echoed in the answering `QueryResponse` or in `Reject.client_ref` (§3.1)                   |
| 15     | 1      | `u8`    | `market`         | `2` China A-shares; `1` is well-formed but refused with `5014`                                     |
| 16     | 1      | `u8`    | `symbol_len` (S) | `1..=16`                                                                                            |
| 17     | S      | ASCII   | `symbol`         | As in §3, for example `600519`                                                                      |
| 17+S   | 1      | `u8`    | `action`         | `1` set, `2` clear                                                                                  |
| 18+S   | 1      | `u8`    | `side`           | Set: `1` buy, `2` sell. Clear: `0`                                                                  |
| 19+S   | 8      | `u64`   | `amount_minor`   | Set: the amount to trade on the target day, in minor units of the symbol's currency (CNY: fen), above 0. Clear: `0` |
| 27+S   | 4      | `u32`   | `base_rev`       | Version of the target the change is based on (§7.9); `0` for a symbol without a row                |
| 31+S   | 1      | `u8`    | `note_len` (N)   | `0..=64`                                                                                            |
| 32+S   | N      | UTF-8   | `note`           | Optional note, kept with the target                                                                 |

Payload length = `32 + S + N`.

- Format errors are refused while dispatch parses the frame, with `Reject{code=4005, client_ref=0}` (§8.4):
  `request_id = 0`, `market` 0 or undefined, an invalid symbol, `action` other than 1 or 2, a set with `side` other
  than 1 or 2 or with `amount_minor = 0`, a clear with a nonzero `side` or `amount_minor`, a note longer than 64
  bytes or not UTF-8, missing or trailing bytes.
- `TargetSet` counts toward the order-entry rate limit like `NewOrder` (§8.1). A frame for another account is
  answered with `Reject{code=2206, ref_msg_type=0x14, client_ref=request_id}`, one over the rate limit with
  `Reject{code=6001, ref_msg_type=0x14, client_ref=request_id}`; neither reaches the position service.
- It does not depend on the account service: a target can be changed while orders are refused with `6003`.

The answer is exactly one `QueryResponse` (§5.4) with the `TargetSet`'s `request_id` and `is_last = 1`:

| `status`                 | Meaning                                                                                       | Body                                     |
|--------------------------|-----------------------------------------------------------------------------------------------|------------------------------------------|
| `0`                      | Applied, or a replay of the symbol's last change (§7.9)                                       | `body_kind = 6`, one row: the target now |
| `5013` `target_conflict` | `base_rev` does not match the target's current version                                        | `body_kind = 6`, one row: the current target |
| `5014` `target_rejected` | A market other than A-shares or a symbol that is not an A-share code, an amount above the server's limit (10,000,000,000.00 by default), or one active target more than the account may have on the target day (200 by default) | Empty |
| `4004`                   | The server keeps no targets                                                                    | Empty                                    |
| `6000`                   | The position service could not write the change to disk, or did not answer within 5 seconds   | Empty                                    |
| `6001`                   | Too many position requests pending at dispatch                                                 | Empty                                    |
| `6003`                   | The position service is unavailable, did not answer in time, or answered invalidly             | Empty                                    |

The reason of a `5014` is not sent; the position service logs it. After `6000`, `6003`, or a lost connection the
client cannot tell whether the change was applied; sending the identical change again (same `base_rev`, `action`,
`side`, `amount_minor`, and `note`) is safe: an applied change is then a replay, answered with `0` and the same row.
The Rust SDK sends it with `Client::set_target` (waits for the answer) or `submit_target` (the answer arrives as a
query result).

### 4.11 `InstrumentsRequest` (`0x23`)

Asks for one page of the daily instrument master (商品档) of a market (§7.12).

| Offset | Length | Type    | Field            | Description                                                                                                   |
|--------|--------|---------|------------------|---------------------------------------------------------------------------------------------------------------|
| 0      | 11     | Account | `full_account`   | Must equal the session-bound account                                                                          |
| 11     | 4      | `u32`   | `request_id`     | Nonzero; echoed in `InstrumentsResponse` or `Reject` (§3.1)                                                   |
| 15     | 1      | `u8`    | `market`         | `2` China A-shares (`1` is answered `invalid`; `0` and undefined values are a format error)                   |
| 16     | 4      | `u32`   | `trading_day`    | `YYYYMMDD`; `0` for the newest ready day                                                                      |
| 20     | 4      | `u32`   | `rev`            | `0` for any revision; otherwise the revision the earlier pages were read at (a different one: `changed`)      |
| 24     | 1      | `u8`    | `cursor_len` (C) | `0` for the first page, otherwise `1..=16`                                                                    |
| 25     | C      | ASCII   | `cursor`         | Only rows with a code after it (exclusive): `next_cursor` of the previous page                                |
| 25+C   | 2      | `u16`   | `limit`          | Rows per page; `0` lets the server choose (§7.12)                                                             |

Payload length = `27 + C`.

- Answered by exactly one `InstrumentsResponse` (§5.12): rows, or a result code saying why there are none. The market,
  day, revision, and rate rules are answered as result codes, not rejected.
- Format errors (`Reject 4005`): `request_id = 0`, an invalid market, a cursor that is not a symbol, missing or trailing
  bytes.

### 4.12 `FillsRequest` (`0x24`)

Asks for one page of the session account's own fill history in one A-share symbol (§7.14).

| Offset   | Length | Type    | Field            | Description                                                                                                 |
|----------|--------|---------|------------------|-------------------------------------------------------------------------------------------------------------|
| 0        | 11     | Account | `full_account`   | Must equal the session-bound account (another one: `Reject 2206`)                                           |
| 11       | 4      | `u32`   | `request_id`     | Nonzero; echoed in `FillsResponse` or `Reject` (§3.1)                                                       |
| 15       | 1      | `u8`    | `market`         | `2` China A-shares (`1` is answered `invalid`; `0` and undefined values are a format error)                 |
| 16       | 1      | `u8`    | `symbol_len` (S) | `1..=16`                                                                                                    |
| 17       | S      | ASCII   | `symbol`         | A six-digit A-share code (another symbol: `invalid`)                                                        |
| 17+S     | 8      | `i64`   | `from_us`        | Start of the range, UTC microseconds, inclusive; `0 <= from_us < to_us`                                     |
| 25+S     | 8      | `i64`   | `to_us`          | End of the range, UTC microseconds, exclusive                                                               |
| 33+S     | 1      | `u8`    | `cursor_len` (C) | `0` for the first page, otherwise `1..=85`                                                                  |
| 34+S     | C      | ASCII   | `cursor`         | Only fills after it (exclusive): `next_cursor` of the previous page, `"{transact_us}:{exec_id}"`            |
| 34+S+C   | 2      | `u16`   | `limit`          | Fills per page; `0` lets the server choose (§7.14)                                                          |

Payload length = `36 + S + C`.

- Answered by exactly one `FillsResponse` (§5.13): fills, or a result code saying why there are none. The market,
  symbol, range, cursor and rate rules are answered as result codes, not rejected.
- Format errors (`Reject 4005`): `request_id = 0`, an invalid market, a symbol or cursor with characters a symbol may
  not hold, a cursor longer than 85 bytes, missing or trailing bytes.

---

## 5. Downstream Messages

### 5.1 `LoginResponse` (`0x81`)

| Offset | Length | Type    | Field            | Description                                  |
|--------|--------|---------|------------------|----------------------------------------------|
| 0      | 1      | `u8`    | `accepted`       | `1` success, `0` failure                     |
| 1      | 2      | `u16`   | `reject_code`    | 0 on success; see §6.3 on failure            |
| 3      | 11     | Account | `full_account`   | Account from Login                           |
| 14     | 8      | `u64`   | `session_id`     | Session ID on success (§6.4), otherwise 0    |
| 22     | 8      | `u64`   | `server_time_ms` | Server time in Unix milliseconds             |
| 30     | 2      | `u16`   | `text_len` (T)   |                                              |
| 32     | T      | UTF-8   | `text`           | Descriptive text, such as `login successful` |

After a failed `LoginResponse`, the server closes the connection.

### 5.2 `ExecReport` (`0x90`)

| Offset | Length       | Type  | Field       | Description                                                          |
|--------|--------------|-------|-------------|----------------------------------------------------------------------|
| 0      | 8            | `u64` | `reply_seq` | Report sequence allocated by reply, range `1..=2^48-1` (§7.4)        |
| 8      | 4            | ASCII | `fund`    | Four-character fund for the report account                         |
| 12     | 7            | ASCII | `account`   | Seven-digit report account                                           |
| 19     | To frame end | bytes | `fix`       | Complete FIX 4.4 message (`35=8` or `35=9`), length = `len - 1 - 19` |

See [`fix-dialect.md`](fix-dialect.md) for FIX fields, ordering, and semantics. order generates the FIX bytes, which remain unchanged in transit, including BodyLength and CheckSum.

### 5.3 `OrderStatus` (`0x91`)

| Offset | Length | Type    | Field             | Description                                                                                             |
|--------|--------|---------|-------------------|---------------------------------------------------------------------------------------------------------|
| 0      | 11     | Account | `full_account`    |                                                                                                         |
| 11     | 8      | `u64`   | `order_id`        | kunlun order ID; 0 when rejected before allocation                                                      |
| 19     | 1      | `u8`    | `cl_len` (C)      | `12`; `0` when rejected before allocation                                                               |
| 20     | C      | ASCII   | `client_order_id` | The order's `N` ClOrdID assigned by account (§3.2); empty when rejected before allocation               |
| 20+C   | 4      | `u32`   | `client_ref`      | `client_ref` of the `NewOrder` this status answers; 0 when it answers no request of this session (§3.1) |
| 24+C   | 1      | `u8`    | `ord_status`      | ASCII FIX 39: `'0'` accepted, `'8'` rejected; for off-hours queue orders also `'A'` queued, `'4'` canceled in the queue, `'C'` expired in the queue (§7.2) |
| 25+C   | 2      | `u16`   | `reject_code`     | 0 means no rejection                                                                                    |
| 27+C   | 8      | `u64`   | `ts_us`           | Status time in Unix microseconds                                                                        |
| 35+C   | 2      | `u16`   | `text_len` (T)    |                                                                                                         |
| 37+C   | T      | UTF-8   | `text`            | For example, `accepted`; the grammar of the off-hours queue statuses is in §7.2                         |

### 5.4 `QueryResponse` (`0x92`)

| Offset | Length | Type  | Field        | Description                                                   |
|--------|--------|-------|--------------|---------------------------------------------------------------|
| 0      | 4      | `u32` | `request_id` | Matches `Query.request_id`                                    |
| 4      | 1      | `u8`  | `body_kind`  | `0` empty, `1` order snapshots, `2` historical reports, `3` positions, `4` account PnL, `5` order PnL, `6` targets, `7` cash, `8` risk plan, `9` positions with the day's fills matched, `10` tasks, `11` positions with their rounds, `12` positions with their drawdowns, `13` account PnL with its drawdown |
| 5      | 1      | `u8`  | `is_last`    | `1` marks the final chunk                                     |
| 6      | 2      | `u16` | `status`     | 0 success; otherwise `RejectCode`                             |
| 8      | 4      | `u32` | `count`      | Item count; 0 when `body_kind = 0`                            |
| 12     | …      |       | items        | `count` tightly packed `OrderSnapshot` or `ReplyRecord` items; for `body_kind` 3–13, `[u8 amount_scale]` and then the items |

`OrderSnapshot` (`body_kind = 1`):

| Offset | Length | Type  | Field             | Description                                                                                   |
|--------|--------|-------|-------------------|-----------------------------------------------------------------------------------------------|
| 0      | 8      | `u64` | `order_id`        |                                                                                               |
| 8      | 1      | `u8`  | `cl_len`(C)       | `12`                                                                                          |
| 9      | C      | ASCII | `client_order_id` | The order's `N` ClOrdID (§3.2); unchanged by replaces                                         |
| 9+C    | 1      | `u8`  | `market`          | `1` FX, `2` China A-shares                                                                    |
| 10+C   | 1      | `u8`  | `symbol_len`(S)   |                                                                                               |
| 11+C   | S      | ASCII | `symbol`          |                                                                                               |
| 11+C+S | 1      | `u8`  | `side`            |                                                                                               |
| 12+C+S | 1      | `u8`  | `ord_type`        |                                                                                               |
| 13+C+S | 1      | `u8`  | `tif`             |                                                                                               |
| 14+C+S | 8      | `i64` | `price_mantissa`  | Order price; updated after a successful price replacement                                     |
| 22+C+S | 1      | `u8`  | `price_scale`     |                                                                                               |
| 23+C+S | 8      | `u64` | `qty`             | Order quantity (FIX 38); new total after successful quantity replacement                      |
| 31+C+S | 8      | `u64` | `cum_qty`         | Cumulative filled quantity (FIX 14)                                                           |
| 39+C+S | 8      | `u64` | `leaves_qty`      | Remaining quantity (FIX 151); zero for filled, canceled, rejected, or expired terminal states |
| 47+C+S | 1      | `u8`  | `ord_status`      | ASCII FIX 39 value                                                                            |
| 48+C+S | 8      | `u64` | `updated_us`      | Last update time in Unix microseconds                                                         |
| 56+C+S | 10     | `opt_price` | `avg_px`    | Average fill price (FIX 6) of the latest execution report that carried one; absent before the first fill |

Each record is `66 + C + S` bytes. Quantity relationships match FIX 4.4: while open, `qty = cum_qty + leaves_qty`; after termination, `leaves_qty = 0`, and canceled/expired quantity is `qty - cum_qty`. An `opt_price` is `[u8 present][i64 mantissa][u8 scale]`, ten bytes, all zero when absent (the same form as in the position bodies below).

`ReplyRecord` (`body_kind = 2`):

| Offset | Length | Type  | Field        | Description                                            |
|--------|--------|-------|--------------|--------------------------------------------------------|
| 0      | 8      | `u64` | `reply_seq`  | Same value as the original `ExecReport` header         |
| 8      | 8      | `u64` | `ts_us`      | Time account received the report, in Unix microseconds |
| 16     | 4      | `u32` | `fix_len`(F) |                                                        |
| 20     | F      | bytes | `fix`        | Raw FIX bytes                                          |

Position bodies (`body_kind` 3–7) start with one `u8 amount_scale` (10) after `count`. Amounts are `i128`
big-endian fixed-point integers with `amount_scale` decimal places (exact: `"9790.5"` is `97905000000000` at scale
10); a reader that finds a smaller scale multiplies by the power of ten it lacks, and refuses a larger one. Prices
are `[i64 mantissa][u8 scale]`; an optional price (`opt_price`) is `[u8 present][i64 mantissa][u8 scale]`, ten bytes,
all zero when absent. `figures` are twelve amounts (192 bytes), in this order: `carry`, `trading`, `day_pnl`, `fee`,
`tax`, `day_net`, `realized`, `unrealized`, `market_value`, `cum_realized`, `cum_fee`, `cum_tax`.

`PositionSnapshot` (`body_kind = 3`):

| Offset | Length | Type        | Field          | Description                                                                 |
|--------|--------|-------------|----------------|-----------------------------------------------------------------------------|
| 0      | 1      | `u8`        | `market`       | `1` FX, `2` China A-shares                                                  |
| 1      | 1      | `u8`        | `symbol_len`(S)|                                                                             |
| 2      | S      | ASCII       | `symbol`       |                                                                             |
| 2+S    | 1      | `u8`        | `trade_class`  | `0` cash, `1` margin buy, `2` short sell                                    |
| 3+S    | 3      | ASCII       | `ccy`          | Currency of every amount of the row (ISO 4217, for example `CNY`, `USD`)    |
| 6+S    | 4      | `u32`       | `trading_day`  | Trading day of the market, `YYYYMMDD`                                       |
| 10+S   | 8      | `i64`       | `q_open`       | Signed quantity at the start of the trading day                             |
| 18+S   | 8      | `i64`       | `qty`          | Signed quantity now (negative: short)                                       |
| 26+S   | 4      | `u32`       | `lots`         | Open FIFO lots                                                              |
| 30+S   | 16     | `i128`      | `cost`         | Cost of the open quantity, including the unreleased opening fee and tax     |
| 46+S   | 10     | `opt_price` | `avg_cost`     | `cost ÷ qty`, price scale + 4 places, truncated; absent when flat           |
| 56+S   | 10     | `opt_price` | `avg_px`       | Average opening price without charges; absent when flat                     |
| 66+S   | 10     | `opt_price` | `mark`         | Price the figures were computed with; absent when no price is known        |
| 76+S   | 1      | `u8`        | `mark_kind`    | `0` none, `1` last trade, `2` manual, `3` previous close, `4` close, `5` quote, `6` opening-lot price |
| 77+S   | 8      | `i64`       | `mark_ts_us`   | Time of the mark's source price, Unix microseconds (0 without a mark)       |
| 85+S   | 1      | `u8`        | `mark_stale`   | `1` when the mark's source is older than its freshness limit                |
| 86+S   | 10     | `opt_price` | `prev_close`   | Previous trading day's close                                                |
| 96+S   | 4      | `u32`       | `fifo_rev`     | Times the day of this position was rebuilt in ExecID order                  |
| 100+S  | 192    | `figures`   | `figures`      | PnL figures of the position                                                 |

Each record is `292 + S` bytes.

`PositionIntraday` (`body_kind = 9`): the answer of query kind 5 with `arg` 1. Each record is a `PositionSnapshot`
followed by 65 bytes: the day's fills of the position matched against each other, first in, first out, in ExecID
order, whatever the position held at the open. A fill takes the opposite side's unmatched fills of the day, oldest
first; what is left of it waits for the next opposite fill, so the unmatched fills are all of one side. Amounts are
notionals (`px × qty`), gross of fee and tax.

| Offset | Length | Type   | Field            | Description                                                                  |
|--------|--------|--------|------------------|------------------------------------------------------------------------------|
| 0      | 292+S  |        | `position`       | `PositionSnapshot`                                                           |
| 292+S  | 1      | `u8`   | `present`        | `0` when the server no longer keeps every fill of the day (the fields are 0) |
| 293+S  | 8      | `i64`  | `round_qty`      | Shares of the day's round trips                                              |
| 301+S  | 16     | `i128` | `round_buy_amt`  | Notional of their buys                                                       |
| 317+S  | 16     | `i128` | `round_sell_amt` | Notional of their sells                                                      |
| 333+S  | 8      | `i64`  | `open_qty`       | Signed shares of the day's fills left unmatched: + bought, − sold            |
| 341+S  | 16     | `i128` | `open_cost`      | Signed notional of those fills: + for buys, − for sells                      |

`round_sell_amt − round_buy_amt` is the realized PnL of the round trips and `open_qty × m − open_cost` the PnL of the
unmatched fills at a mark of `m` per unit; together they make the day's trading figure at `m`.

`PositionCosts` (`body_kind = 11`): the answer of query kind 5 with `arg` 2. Each record is a `PositionIntraday`
followed by 89 bytes: the round of the position and its liquidation cost. A round is the position since it last left
zero: it starts with the fill (or the lots booked without a fill, such as an opening file or a transfer in) that opens
a position from flat, and ends with the close that brings it back to flat. A fill that crosses zero ends the round
with its closing part and starts the next round with the rest, as FIFO splits it. The figures follow the fills in
ExecID order, whatever order they arrived in.

| Offset | Length | Type        | Field       | Description                                                                                     |
|--------|--------|-------------|-------------|-------------------------------------------------------------------------------------------------|
| 0      | 357+S  |             | `position`  | `PositionIntraday`                                                                              |
| 357+S  | 1      | `u8`        | `present`   | `0` when the position has neither a running round nor a round that ended on its trading day (the fields are 0) |
| 358+S  | 4      | `u32`       | `since_day` | Trading day the running round started, `YYYYMMDD`; `0` for a position held before tracking started, and while flat |
| 362+S  | 10     | `opt_price` | `lc`        | Liquidation cost of the running round; absent while it has no closes or the position is flat    |
| 372+S  | 8      | `i64`       | `lc_qty`    | Quantity the running round closed (0 without closes)                                            |
| 380+S  | 16     | `i128`      | `lc_amt`    | Notional of those closes without charges, Σ price × quantity                                    |
| 396+S  | 16     | `i128`      | `lc_fee`    | Fee of those closes                                                                             |
| 412+S  | 16     | `i128`      | `lc_tax`    | Tax of those closes                                                                             |
| 428+S  | 10     | `opt_price` | `ended_lc`  | Liquidation cost of the last round that ended on the trading day; absent when none did          |
| 438+S  | 8      | `i64`       | `ended_qty` | Quantity that round closed (0 when none ended)                                                  |

Each record is `446 + S` bytes.

- The established cost (EC) of the position is its `avg_cost`: the FIFO cost of the lots still open, opening fee and
  tax included, divided by the quantity. It is not repeated here.
- The liquidation cost (LC) is the average of the round's closing fills, net of their charges, truncated toward zero
  to the symbol's price scale + 4 places like `avg_cost`:
  - a long round (closed by sells): `lc = (lc_amt − lc_fee − lc_tax) ÷ lc_qty`;
  - a short round (closed by buys): `lc = (lc_amt + lc_fee + lc_tax) ÷ lc_qty`.

  `lc_amt ÷ lc_qty` is the average fill price of the closes without charges. `lc` may be negative when the charges
  exceed the notional (a tiny sale under a minimum fee).
- A round runs exactly while `qty ≠ 0`. With `qty ≠ 0`, `since_day = 0` marks a position held before tracking
  started: its closes count from then on. With `qty = 0`, the record only describes a round that ended on the
  trading day (`since_day = 0`, `lc` absent).
- A position brought back to zero keeps its last round in `ended_lc` and `ended_qty` until the rollover, also when a
  later fill of the day opens the next round; when several rounds end on one day, the last one is kept.
- Shares allocated to the account at a cost basis open lots at the basis (fee and tax 0), so EC starts at the basis.
  A recall of shares at a cost basis closes the oldest lots at the basis like a sale without charges: the basis enters
  `lc` (`lc_amt` gains basis × quantity, `lc_fee` and `lc_tax` nothing), and its realized PnL, basis × quantity minus
  the cost of the lots taken, goes to the realized PnL of earlier days (`至昨已实现`), not the day's `realized`. A
  transfer without a cost basis (one requested before transfers carried one) moves at the lots' own cost: a recall
  then closes the round at the cost of the lots taken (their fee and tax included), with no realized PnL.
- The liquidation cost is not a PnL figure: `(lc − avg_cost) × lc_qty` is not the realized PnL, because `avg_cost`
  is the cost of the lots left, not of the lots closed.
- A server that predates `arg` 2 answers it like `arg` 0, with body kind 3: a client then has neither the rounds nor
  the day's matched fills of body kind 9.

`PositionDrawdown` (`body_kind = 12`): the answer of query kind 5 with `arg` 3. Each record is a `PositionCosts`
followed by 85 bytes: the drawdown of the position's P&L to date `S = cum_realized + unrealized` (the row's figures,
fee and tax included) over a window that is the position's round.

| Offset | Length | Type   | Field       | Description                                                                                  |
|--------|--------|--------|-------------|----------------------------------------------------------------------------------------------|
| 0      | 446+S  |        | `position`  | `PositionCosts`                                                                              |
| 446+S  | 1      | `u8`   | `flags`     | Bit 0 (`0x01`) `window`: the running round's window follows; bit 1 (`0x02`) `ended`: a round ended on the trading day; other bits are 0 |
| 447+S  | 4      | `u32`  | `since_day` | Trading day the window started, `YYYYMMDD`                                                   |
| 451+S  | 16     | `i128` | `base`      | `S` when the window started                                                                  |
| 467+S  | 16     | `i128` | `peak`      | Highest `S` of the window, `base` included, up to the last close                            |
| 483+S  | 16     | `i128` | `mdd`       | Largest fall of `S` from `peak` over the same points, each day's adverse point, and today's adverse point so far; never below 0 |
| 499+S  | 16     | `i128` | `ended_mdd` | Max drawdown of the round that ended on the trading day, its end included                    |
| 515+S  | 16     | `i128` | `ended_pnl` | P&L of that round: `S` at its end minus `S` at its start                                     |

Each record is `531 + S` bytes. `since_day`, `base`, `peak`, and `mdd` are 0 without bit 0, `ended_mdd` and
`ended_pnl` without bit 1; a reader rejects a record with another bit set.

- The window takes points at the close of every trading day (the closes frozen at the rollover, so weekends and
  holidays repeat the previous close), at each day's adverse point (next bullet), and at the round's end; prices
  between them never change it. It starts when the position leaves zero, at `S` before
  the opening part, and ends when the position is back at zero, at `S` after the closing part. A fill that crosses
  zero ends the round with its closing part and starts the next window at the `S` between the two parts. Lots booked
  or taken out without a fill (an opening file, a transfer of shares) start and end rounds the same way.
- Before each close `mdd` also takes the day's adverse point, leaving `peak` as it is: `S` with the quantity at the
  close valued at the day's low for a long position and at the day's high for a short one, the range of the
  symbol's 5-minute bars of that day (a day without bars has none). A window that starts at a close takes none that
  day; a round opened during the day takes the whole day's range, also a low before the opening fill.
- The answer's `mdd` also holds today's adverse point so far: today's range up to the answer, with the current
  quantity. The window leaves out the price of the moment. A reader extends it with the row's own `S` (or `S` at
  its own price): `peak_now = max(peak, S)`, `mdd_now = max(mdd, peak_now − S)`, and the round's P&L
  `R = S − base`. At the price of the row this is what the position service's other outputs show
  (`/admin/positions`, K27, K17). After a fall today a price that climbs back brings `mdd_now` back to `mdd`, which
  keeps today's low (or high) so far.
- A position with `qty ≠ 0` and bit 0 clear has not been measured yet: its window starts at the next close (at
  that close's `S`). A flat position has no window. Bit 1 keeps the round that ended on the trading day (the last
  one, when several did; none for a round that ended before it was measured) until the rollover, also when a later
  fill of the day opens the next round.
- The max drawdown in percent is `mdd_now ÷ deposits`, the deposits being `transfers` of the account's
  `CashSnapshot` in the row's currency (query kind 9), in basis points rounded half away from zero and shown with
  two decimals; there is none without deposits above 0. The recovery factor is `R ÷ mdd_now` in hundredths,
  rounded half away from zero; it is 0 when `mdd_now` is 0, and also when the max drawdown rounds to 0 basis points.
  Both are integer arithmetic on the amounts (`kunlun_common::position::drawdown`: `mdd_bp`, `recovery_centi`,
  `shown_recovery_centi`).
- A server that predates `arg` 3 answers it like `arg` 0, with body kind 3: a client then has neither the
  drawdowns nor the rounds and matched fills of body kinds 9 and 11.

`PnlSnapshot` (`body_kind = 4`), 204 bytes:

| Offset | Length | Type      | Field         | Description                                                    |
|--------|--------|-----------|---------------|----------------------------------------------------------------|
| 0      | 1      | `u8`      | `market`      |                                                                |
| 1      | 3      | ASCII     | `ccy`         |                                                                |
| 4      | 4      | `u32`     | `trading_day` | `YYYYMMDD`; 0 when the market has none yet                     |
| 8      | 4      | `u32`     | `positions`   | Positions of the account behind the row                        |
| 12     | 192    | `figures` | `figures`     | Sum of the account's positions in this market and currency     |

`PnlDrawdown` (`body_kind = 13`), 257 bytes: the answer of query kind 6 with `arg` 1. Each record is a `PnlSnapshot`
followed by the drawdown window of the account's P&L to date `S = cum_realized + unrealized` in that market and
currency (the row's figures: every position, flat ones included).

| Offset | Length | Type   | Field       | Description                                                                     |
|--------|--------|--------|-------------|---------------------------------------------------------------------------------|
| 0      | 204    |        | `pnl`       | `PnlSnapshot`                                                                   |
| 204    | 1      | `u8`   | `present`   | `1` with a window; `0` before the account's first close in this market and currency (the fields are 0); no other value |
| 205    | 4      | `u32`  | `since_day` | Trading day of the close the window started at, `YYYYMMDD`                      |
| 209    | 16     | `i128` | `base`      | `S` at that close                                                               |
| 225    | 16     | `i128` | `peak`      | Highest `S` at the closes since, `base` included                                |
| 241    | 16     | `i128` | `mdd`       | Largest fall of `S` from `peak` at those closes, each day's adverse point, and today's adverse point so far; never below 0 |

- The account's window takes a point at the close of every trading day of the market, the day's adverse point
  before it, and never resets: a position going flat, a new round, or a transfer leaves it running. It is not built
  from the windows of the positions (drawdowns do not add up); `S` of a flat position stays at its end value, so the
  account's series runs on. Its adverse point of a day is the sum of its positions' adverse values (a position
  without a range that day, or flat, with its `S`), an upper bound of its fall that day, since the positions need
  not touch their lows at the same moment; a window that starts at a close takes none that day.
- Like body kind 12, `mdd` holds today's adverse point so far and the window leaves out the price of the moment:
  `peak_now = max(peak, S)`, `mdd_now = max(mdd, peak_now − S)`, and the P&L since the start day `R = S − base`. The
  max drawdown in percent and the recovery factor are taken as for body kind 12, with the account's deposits in the
  row's currency.
- A server that predates `arg` 1 answers it like `arg` 0, with body kind 4.

`OrderPnlSnapshot` (`body_kind = 5`):

| Offset | Length | Type        | Field          | Description                                                                 |
|--------|--------|-------------|----------------|-----------------------------------------------------------------------------|
| 0      | 8      | `u64`       | `order_id`     | 0 for the carry row (lots of the position opened on earlier trading days)   |
| 8      | 4      | `u32`       | `trading_day`  | The order's trading day (the position's for the carry row)                  |
| 12     | 1      | `u8`        | `market`       |                                                                             |
| 13     | 1      | `u8`        | `symbol_len`(S)|                                                                             |
| 14     | S      | ASCII       | `symbol`       |                                                                             |
| 14+S   | 1      | `u8`        | `trade_class`  |                                                                             |
| 15+S   | 3      | ASCII       | `ccy`          |                                                                             |
| 18+S   | 1      | `u8`        | `side`         | `1` buy, `2` sell; 0 for the carry row                                      |
| 19+S   | 1      | `u8`        | `ord_status`   | ASCII FIX 39; 0 for the carry row                                           |
| 20+S   | 8      | `u64`       | `order_qty`    |                                                                             |
| 28+S   | 8      | `u64`       | `cum_qty`      |                                                                             |
| 36+S   | 8      | `i64`       | `fill_qty`     | Quantity filled today                                                       |
| 44+S   | 16     | `i128`      | `fill_amt`     | Notional filled today, without charges                                      |
| 60+S   | 8      | `i64`       | `open_qty`     | Signed quantity of the lots this order opened that are still open (carry row: carried quantity still open) |
| 68+S   | 16     | `i128`      | `open_cost`    | Their cost, including the unreleased opening fee and tax                   |
| 84+S   | 10     | `opt_price` | `mark`         |                                                                             |
| 94+S   | 1      | `u8`        | `mark_kind`    |                                                                             |
| 95+S   | 192    | `figures`   | `figures`      | PnL figures of the order row                                                |

Each record is `287 + S` bytes.

Reading the figures:

- `carry = q_open × (mark − prev_close)`, `trading` = the day's fills against the mark, `day_pnl = carry + trading`
  (gross), `fee` and `tax` = the day's totals, `day_net = day_pnl − fee − tax`.
- `realized` (the day's) and `unrealized` (`qty × mark − cost`) **already include fee and tax**: `realized` counts
  the fee and tax of both the opening and the closing fill of each FIFO match. Do not subtract `fee` and `tax` again.
  Closing charges are not anticipated in `unrealized`.
- `cum_realized`, `cum_fee`, `cum_tax` are the totals since the position was first booked, the day included.
- Order rows: `realized` belongs to the order that closed the lots; `day_pnl` measures the order's own fills
  against the mark. The carry row has `carry` as its `day_pnl` and `day_net`, no fee, tax, or realized. Every figure
  of the order rows of a position adds up to its `PositionSnapshot`.
- Rows of different currencies are never added up or converted.

`TargetSnapshot` (`body_kind = 6`): the answer of query kind 8, and of a `TargetSet` (§4.10).

| Offset | Length | Type   | Field            | Description                                                                                       |
|--------|--------|--------|------------------|---------------------------------------------------------------------------------------------------|
| 0      | 1      | `u8`   | `market`         | `1` FX, `2` China A-shares                                                                        |
| 1      | 1      | `u8`   | `symbol_len`(S)  |                                                                                                   |
| 2      | S      | ASCII  | `symbol`         |                                                                                                   |
| 2+S    | 3      | ASCII  | `ccy`            | Currency of the amounts                                                                           |
| 5+S    | 4      | `u32`  | `trading_day`    | The target day with an active target, otherwise the market's trading day, `YYYYMMDD`              |
| 9+S    | 1      | `u8`   | `side`           | `0` no active target, `1` buy, `2` sell                                                           |
| 10+S   | 16     | `i128` | `amount`         | Target amount to trade on the target day; 0 without a target                                      |
| 26+S   | 4      | `u32`  | `rev`            | Version of the symbol's target, raised by every change and expiry; 0 when never set (§7.9)        |
| 30+S   | 8      | `i64`  | `set_us`         | Time of the active target's change; without one, of the symbol's last change or expiry; 0 when never set |
| 38+S   | 8      | `u64`  | `set_session_id` | `session_id` of the connection that made that change; 0 for an expiry                            |
| 46+S   | 1      | `u8`   | `source`         | Who made it: `0` nobody, `1` client, `2` manager, `3` rollover (expiry)                          |
| 47+S   | 1      | `u8`   | `prev_side`      | Side of the target that change replaced, cleared, or ended; `0` none                              |
| 48+S   | 16     | `i128` | `prev_amount`    | Its amount; 0 without one                                                                         |
| 64+S   | 4      | `u32`  | `legs_day`       | Trading day of the four totals below; 0 while the target day has not begun                        |
| 68+S   | 8      | `i64`  | `day_buy_qty`    | Quantity bought on `legs_day`, every trade class added up                                         |
| 76+S   | 16     | `i128` | `day_buy_amt`    | Its notional, without charges                                                                     |
| 92+S   | 8      | `i64`  | `day_sell_qty`   | Quantity sold on `legs_day`, every trade class added up                                           |
| 100+S  | 16     | `i128` | `day_sell_amt`   | Its notional, without charges                                                                     |
| 116+S  | 1      | `u8`   | `note_len`(N)    |                                                                                                   |
| 117+S  | N      | UTF-8  | `note`           | Note of the active target; empty without one                                                      |

Each record is `117 + S + N` bytes. Rows come in market and symbol order. The totals count fills only (working
orders do not count); a target set after the close for the next trading day has `legs_day = 0` and zero totals
until that day begins. Progress toward a target is the traded amount signed by its side (`day_buy_amt −
day_sell_amt` for a buy target, the reverse for a sell target) divided by `amount`.

`CashSnapshot` (`body_kind = 7`), 99 bytes: the answer of query kind 9, one row per currency.

| Offset | Length | Type   | Field        | Description                                                                         |
|--------|--------|--------|--------------|-------------------------------------------------------------------------------------|
| 0      | 3      | ASCII  | `ccy`        |                                                                                     |
| 3      | 16     | `i128` | `transfers`  | Cash allocated to the account minus cash recalled from it                           |
| 19     | 16     | `i128` | `flows`      | Cash moved by A-share fills: sells minus buys minus fee and tax                     |
| 35     | 16     | `i128` | `cash`       | `transfers + flows` plus the realized FX PnL                                        |
| 51     | 16     | `i128` | `orders`     | Held by open A-share buy orders (remaining quantity × limit price)                  |
| 67     | 16     | `i128` | `margin`     | Unrealized FX loss                                                                  |
| 83     | 16     | `i128` | `recallable` | `cash − orders − margin`, never below 0                                             |

The figures are those kunlun-system's PnL queries show for the account (internal K27 `cash`).

`RiskPlan` (`body_kind = 8`): the answer of query kind 10 (§7.10). After `[u8 amount_scale]` come `count` items of
four kinds, each `[u8 item_kind][u16 len][len bytes]`. The account service writes the one Header first, then the
Markets, the Pools, and the Symbols; an answer may span several chunks, each with its own `count` and
`amount_scale`. A reader skips an item of a kind it does not know (by `len`) and ignores bytes of a known item beyond
the fields it knows, so item kinds and trailing fields can be added without breaking readers; an answer without
Market items (from an earlier account service) reads as before. Amounts are `i128` with `amount_scale` places as in
the position bodies, quantities signed `i64` in the market's unit (A-shares: shares; FX: units of the base
currency).

Header (`item_kind = 1`, `len = 21`), exactly one:

| Offset | Length | Type  | Field       | Description |
|--------|--------|-------|-------------|-------------|
| 0      | 4      | `u32` | `day`       | Risk day `YYYYMMDD`; 0 before the first one |
| 4      | 1      | `u8`  | `ready`     | `1` once the risk day's baseline is in place for every tracked market; `0`: the figures are the previous day's (or none) and new orders of a market not ready are refused with `6000` |
| 5      | 8      | `i64` | `synced_us` | Time of the baseline, Unix microseconds; 0 without one |
| 13     | 8      | `u64` | `version`   | Version of the manager's settings applied; 0 for none |

Market (`item_kind = 4`, `len = 3`), one per market the account service's configuration lists, `off` ones included
(a market not listed is `off` and has no item):

| Offset | Length | Type | Field    | Description |
|--------|--------|------|----------|-------------|
| 0      | 1      | `u8` | `market` | `1` FX, `2` China A-shares |
| 1      | 1      | `u8` | `mode`   | `0` off (orders pass unchecked), `1` shadow (checked and counted, never refused), `2` enforce |
| 2      | 1      | `u8` | `ready`  | `1` while the market's new orders are accepted: always for an `off` market; for a tracked one once the risk day's baseline holds the market and the engine has not failed. `0`: its new orders are refused with `6000` |

Pool (`item_kind = 2`, `len = 131 + n`), one per currency the account has cash in or a tracked market uses:

| Offset | Length | Type   | Field          | Description |
|--------|--------|--------|----------------|-------------|
| 0      | 3      | ASCII  | `ccy`          | Currency of the pool |
| 3      | 16     | `i128` | `base_cash`    | Cash at the baseline |
| 19     | 16     | `i128` | `adj_margin`   | Deducted from it: the unrealized loss of the FX positions in this currency (not below 0) |
| 35     | 16     | `i128` | `adj_funding`  | Net cash transferred to (+) or recalled from (−) the account since the baseline |
| 51     | 1      | `u8`   | `limit_mode`   | How the limit was given: `0` percentage, `1` amount |
| 52     | 4      | `u32`  | `limit_pct_bp` | With `limit_mode = 0`: basis points of the effective baseline (10000 = 100 %); otherwise 0 |
| 56     | 16     | `i128` | `limit_amount` | With `limit_mode = 1`: the amount given; otherwise 0 |
| 72     | 16     | `i128` | `limit`        | The limit as an amount |
| 88     | 16     | `i128` | `used`         | The day's use of the pool by every market |
| 104    | 16     | `i128` | `remaining`    | `limit − used`; may be negative |
| 120    | 1      | `u8`   | `source`       | `0` default, `1` manager |
| 121    | 8      | `i64`  | `set_us`       | When the manager set the limit; 0 for the default |
| 129    | 1      | `u8`   | `clamped`      | `1` when an amount above the effective baseline was cut to it |
| 130    | 1      | `u8`   | `n`            | Number of markets that follow |
| 131    | n      | `u8`   | `markets`      | The markets whose orders use the pool and whose mode is not `off` |

The effective baseline is `max(0, base_cash − adj_margin + adj_funding)`; the default limit is 100 % of it.

Symbol (`item_kind = 3`, `len = 88 + S`), one per symbol of a tracked market that the account holds, held at the
baseline, has working orders in, or has a setting for:

| Offset | Length | Type   | Field           | Description |
|--------|--------|--------|-----------------|-------------|
| 0      | 1      | `u8`   | `market`        | `1` FX, `2` China A-shares |
| 1      | 1      | `u8`   | `mode`          | Mode of the market, as in the Market item |
| 2      | 1      | `u8`   | `symbol_len`(S) | |
| 3      | S      | ASCII  | `symbol`        | |
| 3+S    | 1      | `u8`   | `qty_unit`      | `0` shares, `1` units of the base currency |
| 4+S    | 8      | `i64`  | `base_qty`      | Position at the baseline |
| 12+S   | 8      | `i64`  | `lower`         | Lower inventory level as a quantity; without a lower level (an input of 0) `i64::MIN`, or 0 where short positions are not allowed (A-shares) |
| 20+S   | 8      | `i64`  | `upper`         | Upper inventory level as a quantity; without an upper level (an input of 0) `i64::MAX` |
| 28+S   | 1      | `u8`   | `lower_mode`    | How the lower level was given: `0` percentage, `1` quantity |
| 29+S   | 8      | `i64`  | `lower_input`   | Signed basis points of the absolute baseline position (`-5000` = −50 %), or the quantity; 0 (in either mode) sets no level on this side |
| 37+S   | 1      | `u8`   | `upper_mode`    | As `lower_mode` |
| 38+S   | 8      | `i64`  | `upper_input`   | As `lower_input` |
| 46+S   | 8      | `i64`  | `qty_now`       | Baseline plus the day's fills |
| 54+S   | 8      | `i64`  | `working_buy`   | Open quantity of working buy orders |
| 62+S   | 8      | `i64`  | `working_sell`  | Open quantity of working sell orders |
| 70+S   | 1      | `u8`   | `has_sellable`  | `1` where the market has its own sellable rule (A-shares T+1) |
| 71+S   | 8      | `i64`  | `sellable`      | With `has_sellable`: what that rule still lets the account sell, the day's sells and the working sells deducted; otherwise 0 |
| 79+S   | 1      | `u8`   | `source`        | `0` default, `1` manager |
| 80+S   | 8      | `i64`  | `set_us`        | When the manager set the levels; 0 for the default |

What the account can still buy is `max(0, upper − qty_now − working_buy)`; what it can still sell is
`max(0, qty_now − lower − working_sell)`, at most `sellable` when `has_sellable = 1`. The numbers come from the risk
engine; show them and do not compute the levels again.

`Tasks` (`body_kind = 10`): the answer of query kind 11 (§7.11). After `[u8 amount_scale]` come `count` items of
three kinds, each `[u8 item_kind][u16 len][len bytes]`. The account service writes the one Header first, then every
Task, each followed by its Prev when it has one; an answer may span several chunks, each with its own `count` and
`amount_scale`, and a reader attaches a Prev to the Task of its `task_id` wherever it arrives. A reader skips an item
of a kind it does not know (by `len`) and ignores bytes of a known item beyond the fields it knows. Amounts are
`i128` with `amount_scale` places as in the position bodies; a `price` is `[i64 mantissa][u8 scale]` (9 bytes) and
an `opt_price` `[u8 present][i64 mantissa][u8 scale]` (10 bytes, all zero when absent); days are `u32` `YYYYMMDD`,
0 when absent.

Header (`item_kind = 1`, `len = 20`), exactly one:

| Offset | Length | Type  | Field           | Description |
|--------|--------|-------|-----------------|-------------|
| 0      | 8      | `u64` | `generation`    | Generation of the `trading` view the answer comes from |
| 8      | 8      | `i64` | `published_us`  | Publication time of that view, Unix microseconds |
| 16     | 4      | `u32` | `last_eval_day` | The newest evaluation day among the answer's tasks; 0 when none was judged yet |

Task (`item_kind = 2`, `len = 211 + S + M + C + N`), one per task the view carries for the account (§7.11):

| Offset       | Length | Type    | Field              | Description |
|--------------|--------|---------|--------------------|-------------|
| 0            | 8      | `u64`   | `task_id`          | |
| 8            | 4      | `u32`   | `rev`              | The task's revision, raised by every change |
| 12           | 8      | `i64`   | `rev_us`           | Time of that revision |
| 20           | 1      | `u8`    | `changed_mask`     | Fields the revision changed: bit 0 market, 1 symbol, 2 symbol name, 3 goals, 4 deadline, 5 note, 6 accounts; 0 for the first revision |
| 21           | 1      | `u8`    | `substantive`      | `1` when the revision changed the market, the symbol, the goals, or the deadline |
| 22           | 1      | `u8`    | `market`           | `1` FX, `2` China A-shares |
| 23           | 1      | `u8`    | `symbol_len`(S)    | |
| 24           | S      | ASCII   | `symbol`           | |
| 24+S         | 1      | `u8`    | `name_len`(M)      | 0 without a name |
| 25+S         | M      | UTF-8   | `symbol_name`      | The name the manager gave the symbol |
| 25+S+M       | 3      | ASCII   | `ccy`              | Currency of the symbol (A-shares `CNY`, FX the quote currency): the unit of the market-value goal |
| 28+S+M       | 4      | `u32`   | `deadline`         | The last day the goals may be reached by |
| 32+S+M       | 4      | `u32`   | `last_trading_day` | A-shares: the deadline, or the last trading day before it as kunlun-system knows the holidays; 0 for FX |
| 36+S+M       | 1      | `u8`    | `status`           | The account's status on the task: `0` in progress, `1` achieved, `2` missed (the last two are final) |
| 37+S+M       | 4      | `u32`   | `status_rev`       | The revision whose goals and deadline the status is judged against |
| 41+S+M       | 4      | `u32`   | `judged_from`      | The day of the assignment, or of the substantive change that reopened it: the first judgement is on the day after, from the figures at this day's close |
| 45+S+M       | 8      | `i64`   | `assigned_us`      | When the account was put on the task |
| 53+S+M       | 8      | `i64`   | `ended_us`         | When the status became final; 0 while in progress |
| 61+S+M       | 1      | `u8`    | `created_by_len`(C)| |
| 62+S+M       | C      | UTF-8   | `created_by`       | Username of the manager who created the task |
| 62+S+M+C     | 37     | goals   | `goals`            | The goals of revision `rev` |
| 99+S+M+C     | 110    | eval    | `last_eval`        | The newest daily judgement; `day` 0 and the rest zero when there is none |
| 209+S+M+C    | 2      | `u16`   | `note_len`(N)      | 0 without a note |
| 211+S+M+C    | N      | UTF-8   | `note`             | The manager's note (at most 200 characters) |

Prev (`item_kind = 3`, `len = 53`), only for a task whose newest revision is substantive: the goals and deadline
before it.

| Offset | Length | Type  | Field      | Description |
|--------|--------|-------|------------|-------------|
| 0      | 8      | `u64` | `task_id`  | The Task it belongs to |
| 8      | 4      | `u32` | `rev`      | The revision those goals belong to |
| 12     | 4      | `u32` | `deadline` | Its deadline |
| 16     | 37     | goals | `goals`    | Its goals |

`goals`, 37 bytes; a goal is present when its bit is set in `goal_mask` (bit 0 quantity, bit 1 market value, bit 2
average cost; at least one), and the fields of an absent goal are zero. A `cmp` is `1` at least (≥) or `2` at most
(≤):

| Offset | Length | Type    | Field       | Description |
|--------|--------|---------|-------------|-------------|
| 0      | 1      | `u8`    | `goal_mask` | |
| 1      | 1      | `u8`    | `qty_cmp`   | |
| 2      | 8      | `i64`   | `qty`       | Position in the market's unit (A-shares shares, a multiple of 100; FX units of the base currency) |
| 10     | 1      | `u8`    | `value_cmp` | |
| 11     | 16     | `i128`  | `value`     | Market value of the position in `ccy` |
| 27     | 1      | `u8`    | `cost_cmp`  | |
| 28     | 9      | `price` | `avg_cost`  | Average cost per unit, at most the symbol's price decimals |

`eval`, 110 bytes: one daily judgement of the account on the task.

| Offset | Length | Type        | Field        | Description |
|--------|--------|-------------|--------------|-------------|
| 0      | 4      | `u32`       | `day`        | Evaluation day; the figures are those at the close of the day before (0: no judgement) |
| 4      | 4      | `u32`       | `rev`        | The revision judged (its goals and deadline) |
| 8      | 8      | `i64`       | `at_us`      | Time of the judgement |
| 16     | 1      | `u8`        | `basis`      | `1` the day-open figures |
| 17     | 1      | `u8`        | `status`     | Status after the judgement, as in the Task |
| 18     | 1      | `u8`        | `late`       | `1` when the evaluation ran later than a minute after its time |
| 19     | 1      | `u8`        | `cost_exact` | `0` when the average cost is not exactly that of the position at the open (part of it was sold before the evaluation read the figures) |
| 20     | 8      | `i64`       | `qty`        | Position at the open of the evaluation day |
| 28     | 1      | `u8`        | `has_value`  | `0` when the position had no price (its `value` is then 0) |
| 29     | 16     | `i128`      | `value`      | `qty × mark` |
| 45     | 10     | `opt_price` | `avg_cost`   | Average cost (price scale + 4 places, truncated); absent when flat |
| 55     | 10     | `opt_price` | `mark`       | The previous close the value was computed with |
| 65     | 1      | `u8`        | `mark_kind`  | As in `PositionSnapshot` |
| 66     | 8      | `i64`       | `mark_ts_us` | Time of the mark's source price |
| 74     | 1      | `u8`        | `check_mask` | Goals of revision `rev` checked (bits as `goal_mask`) |
| 75     | 1      | `u8`        | `met_mask`   | Those met |
| 76     | 1      | `u8`        | `diff_mask`  | Those with a difference (a goal without a current figure has none) |
| 77     | 8      | `i64`       | `qty_diff`   | Goal − current |
| 85     | 16     | `i128`      | `value_diff` | Goal − current |
| 101    | 9      | `price`     | `cost_diff`  | Goal − current |

Chunking rules:

- account chunks by `[limits] query_batch_items` (default 200) and `query_batch_bytes` (default 48 KiB), ensuring each chunk fits one frame; the final chunk has `is_last = 1`. The position service fills each chunk up to the frame limit; the answer of a `TargetSet` is always one chunk.
- An empty result still returns **one chunk**: `Orders`/`RepliesSince*` use `body_kind` 1/2 and `count = 0`, position queries `body_kind` 3–7, 9, or 11 and `count = 0`; missing `Order` or `OrderPnls` order uses `body_kind = 0`, `status = 5006`; an unavailable position service `body_kind = 0`, `status = 6003`; kind 8 on a server that keeps no targets `body_kind = 0`, `status = 4004`; kind 10 always carries at least its Header (an account the engine holds nothing for gets the Header and the Market items), and a server without risk control answers `body_kind = 0`, `status = 4004`; kind 11 always carries its Header (an account without tasks gets the Header alone; the Tasks fill each chunk up to the frame limit), and an account service without a `trading` view answers `body_kind = 0`, `status = 4004`.
- Chunks for one query arrive in order, but other downstream messages such as `ExecReport` may interleave; assemble them by `request_id`.
- Historical reports follow account receipt order and are deduplicated by `(49,56,34)`.

### 5.5 `Reject` (`0x93`)

| Offset | Length | Type  | Field          | Description                                                                                                                                                                       |
|--------|--------|-------|----------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 0      | 2      | `u16` | `code`         | `RejectCode`                                                                                                                                                                      |
| 2      | 1      | `u8`  | `ref_msg_type` | Rejected upstream `msg_type`                                                                                                                                                      |
| 3      | 4      | `u32` | `client_ref`   | `client_ref` of the rejected `NewOrder`, `Cancel`, or `Replace`; `request_id` of a rejected `Query`, `TargetSet`, or market-data request; 0 when the frame could not be parsed, and for `Login` and `Heartbeat` (§3.1) |
| 7      | 2      | `u16` | `text_len`(T)  |                                                                                                                                                                                   |
| 9      | T      | UTF-8 | `text`         | Descriptive text, maximum 1024 bytes                                                                                                                                              |

`Reject` means the upstream message was not accepted and changes no order state. It covers dispatch-level format, account mismatch, rate-limit, and account-availability failures for any upstream type, account cancel/replace rejection, and the gateway's refusals of market-data requests (§7.7, §7.8). New-order rejection after entering account uses `OrderStatus` with `ord_status = '8'`. A `Reject` carries no ClOrdID; match it to the request by `client_ref`.

### 5.6 `Notification` (`0x94`)

| Offset | Length | Type  | Field         | Description                                 |
|--------|--------|-------|---------------|---------------------------------------------|
| 0      | 2      | `u16` | `kind`        | See below                                   |
| 2      | 1      | `u8`  | `market`      | `0` all markets, `1` FX, `2` China A-shares |
| 3      | 8      | `u64` | `ts_ms`       | Unix milliseconds                           |
| 11     | 2      | `u16` | `text_len`(T) |                                             |
| 13     | T      | UTF-8 | `text`        |                                             |

| `kind` | Name              | Producer and Timing                                          | Audience     |
|--------|-------------------|--------------------------------------------------------------|--------------|
| `1`    | `Info`            | Reserved; not emitted                                        | —            |
| `2`    | `MarketHalted`    | account: a market halts order intake; market 0 means all     | All sessions |
| `3`    | `MarketResumed`   | account: a market resumes order intake                       | All sessions |
| `4`    | `ForceLogout`     | dispatch: the account is no longer active in an applied `auth` view (suspended, closed); `text = "account disabled"`, then the session is closed | Every session of the account |
| `5`    | `ServiceShutdown` | dispatch: service is shutting down, then closes all sessions | All sessions |
| `6`    | `RiskChanged`     | account: the account's risk plan changed (a manager's settings applied, or a new risk day started); `market = 0`, `text = "risk plan changed day=2026-11-10 version=8"` (§7.10) | Every session of the account |
| `7`    | `TaskChanged`     | account: the account's tasks changed in a `trading` view it applied (a task assigned, a revision, a status, a daily judgement, or a task gone from the account's list); `market = 0`, `text = "tasks changed generation=1234 ids=12,15"` (§7.11) | Every session of the account |
| `8`    | `Announcement`    | dispatch: a system announcement of kunlun-system opened, was sent as an instant one, or ended early, and again right after every login while it lasts; `market = 0`, `ts_ms` = its start, `text` = its JSON (at most 4096 bytes, never cut) (§7.13) | Every session (DMA included) |

Ignore undefined `kind` values.

### 5.7 `Heartbeat` (`0x7F`, Downstream)

Same format as upstream: `[u64 ts_ms]`, containing server time. Sent only in response to an upstream `Heartbeat`.

### 5.8 `SubscribeResponse` (`0xA0`)

The answer to one `MarketSubscribe` or `MarketUnsubscribe`.

| Offset | Length | Type               | Field            | Description                                                                              |
|--------|--------|--------------------|------------------|------------------------------------------------------------------------------------------|
| 0      | 4      | `u32`              | `request_id`     | The request's `request_id`                                                               |
| 4      | 2      | `u16`              | `status`         | `0`: the request was applied; a refused request is answered with `Reject` instead (§7.7) |
| 6      | 2      | `u16`              | `n_active` (A)   | Symbols of the connection after the request                                              |
| 8      | …      | `item` × A         | `active`         | The connection's whole set                                                               |
| …      | 2      | `u16`              | `n_rejected` (R) |                                                                                          |
| …      | …      | (`item`, `u8`) × R | `rejected`       | Refused items, each followed by its `reason`                                             |

`item` is `[u8 market][str8 symbol]` (§4.7). Payload length = `8 + Σ(2 + S_a) + 2 + Σ(3 + S_r)`.

| `reason` | Name                   | Meaning                                                                                    |
|----------|------------------------|--------------------------------------------------------------------------------------------|
| `1`      | `unknown_symbol`       | Not a six-digit China A-share symbol                                                       |
| `2`      | `connection_limit`     | The connection already holds `[market] max_symbols_per_connection` symbols (20 by default) |
| `3`      | `market_not_supported` | The market has no market data (FX)                                                         |
| `4`      | `not_subscribed`       | `MarketUnsubscribe` of a symbol the connection does not have                               |

Ignore undefined `reason` values (the item is not subscribed).

### 5.9 `MarketData` (`0xA1`)

The latest bar of one subscribed symbol (§7.7).

| Offset | Length | Type  | Field            | Description                                                                               |
|--------|--------|-------|------------------|-------------------------------------------------------------------------------------------|
| 0      | 1      | `u8`  | `market`         | `2` China A-shares                                                                        |
| 1      | 1      | `u8`  | `symbol_len` (S) | `1..=16`                                                                                  |
| 2      | S      | ASCII | `symbol`         |                                                                                           |
| 2+S    | 4      | `u32` | `trading_day`    | `YYYYMMDD` of the bar (market time)                                                       |
| 6+S    | 2      | `u16` | `period_s`       | Bar period in seconds (`300`)                                                             |
| 8+S    | 8      | `i64` | `bar_end_us`     | End of the bar, UTC Unix microseconds                                                     |
| 16+S   | 9      | Price | `open`           | Prices at the instrument's price scale                                                    |
| 25+S   | 9      | Price | `high`           |                                                                                           |
| 34+S   | 9      | Price | `low`            |                                                                                           |
| 43+S   | 9      | Price | `close`          | Latest price while the bar is forming                                                     |
| 52+S   | 8      | `u64` | `volume`         | Traded quantity of the whole bar in shares (fund units for ETFs)                          |
| 60+S   | 1      | `u8`  | `final`          | `1` complete, `0` still forming                                                           |
| 61+S   | 1      | `u8`  | `has_prev_close` | `1` when `prev_close` follows                                                             |
| 62+S   | P      | Price | `prev_close`     | Close of the previous trading day; present only with `has_prev_close = 1` (P = 9, else 0) |
| 62+S+P | 8      | `i64` | `fresh_until_us` | UTC Unix microseconds until which the value is current                                    |
| 70+S+P | 1      | `u8`  | `state`          | Market state, below; `0` unknown                                                          |

Payload length = `71 + S + P`.

| `state` | Name              | Meaning                                                       |
|---------|-------------------|---------------------------------------------------------------|
| `0`     | unknown           | The gateway has not learned the market's state yet            |
| `1`     | `open`            | Inside a trading session                                      |
| `2`     | `break`           | Between two sessions of the day (lunch break)                 |
| `3`     | `closed`          | Before the first or after the last session of a trading day   |
| `4`     | `non_trading`     | Not a trading day                                             |
| `5`     | `source_degraded` | The market's data source is failing; prices are not refreshed |

- `fresh_until_us` is how long kunlun-quote expects the value to stay current: inside a session about two fetch
  cycles after the fetch that brought it; outside the sessions (lunch break, after the close, non-trading days) until
  shortly after the first fetch of the next session. Show a value past it as stale. `market_state` notices can extend
  it.
- Treat undefined `state` values as unknown.

### 5.10 `BarsResponse` (`0xA2`)

One page of bars, the answer to one `BarsRequest` (§7.8).

| Offset | Length | Type      | Field            | Description                                                                           |
|--------|--------|-----------|------------------|---------------------------------------------------------------------------------------|
| 0      | 4      | `u32`     | `request_id`     | The request's `request_id`                                                            |
| 4      | 1      | `u8`      | `result`         | Result code, below                                                                    |
| 5      | 2      | `u16`     | `count` (N)      | Bars in this page                                                                     |
| 7      | 53 × N | `bar` × N | `bars`           | Ascending `bar_end_us`                                                                |
| 7+53N  | 8      | `i64`     | `next_cursor_us` | `bar_end_us` of the page's last bar; the request's `cursor_us` when the page is empty |
| 15+53N | 1      | `u8`      | `has_more`       | `1` when more bars of the range follow; `0` ends the range                            |

Payload length = `16 + 53 × N`. Each `bar` is 53 bytes:

| Offset | Length | Type  | Field        | Description                                                    |
|--------|--------|-------|--------------|----------------------------------------------------------------|
| 0      | 8      | `i64` | `bar_end_us` | End of the bar, UTC Unix microseconds                          |
| 8      | 9      | Price | `open`       | Prices at the instrument's price scale                         |
| 17     | 9      | Price | `high`       |                                                                |
| 26     | 9      | Price | `low`        |                                                                |
| 35     | 9      | Price | `close`      |                                                                |
| 44     | 8      | `u64` | `volume`     | Shares (fund units for ETFs)                                   |
| 52     | 1      | `u8`  | `final`      | `1` complete, `0` still forming (only with request flag bit 0) |

| `result` | Name                 | Meaning                                                                                                                                                         |
|----------|----------------------|-----------------------------------------------------------------------------------------------------------------------------------------------------------------|
| `0`      | `ok`                 | Bars, or none in the range (`count = 0`, `has_more = 0`): a non-trading day, the lunch break, before the open                                                   |
| `1`      | `unknown_symbol`     | The market is not China A-shares, or the symbol never had a bar stored                                                                                          |
| `2`      | `unsupported_period` | `period_s` is not `300`                                                                                                                                         |
| `3`      | `invalid_range`      | `from_us` or `to_us` not a whole minute (or negative), `from_us > to_us`, or `cursor_us` neither 0 nor inside the range                                         |
| `4`      | `unavailable`        | No readable bar store behind kunlun-data (not configured, database down, schema too old), no answer within `[bars] request_timeout_ms`, or the K23 link is down |
| `5`      | `rate_limited`       | The connection has a page open already, or asked for more pages per second than allowed (§7.8)                                                                  |

A page that is not `ok` carries no bars and `has_more = 0`. Treat undefined `result` values as `unavailable`.

### 5.11 `MarketNotice` (`0xA3`)

| Offset | Length | Type  | Field            | Description                                                                                                                                                                |
|--------|--------|-------|------------------|----------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 0      | 1      | `u8`  | `market`         | `0` every market, `1` FX, `2` China A-shares                                                                                                                               |
| 1      | 1      | `u8`  | `kind`           | Notice kind, below                                                                                                                                                         |
| 2      | 1      | `u8`  | `state`          | The market's state after the notice (§5.9 codes) for `market_state`, `source_degraded`, and `source_recovered`; `0` otherwise                                              |
| 3      | 1      | `u8`  | `symbol_len` (S) | `0` for a notice about a market                                                                                                                                            |
| 4      | S      | ASCII | `symbol`         | The symbol of a `symbol_unknown` notice                                                                                                                                    |
| 4+S    | 8      | `i64` | `until_us`       | UTC Unix microseconds: for `market_state` the time until which the market's values stay current, for `source_degraded` about when the source is tried again, for `instruments_updated` the publication time; `0` when none |
| 12+S   | 2      | `u16` | `text_len` (T)   |                                                                                                                                                                            |
| 14+S   | T      | UTF-8 | `text`           | Description                                                                                                                                                                |

Payload length = `14 + S + T`.

| `kind` | Name               | Meaning                                                                                                                                                                   | Audience                                                 |
|--------|--------------------|---------------------------------------------------------------------------------------------------------------------------------------------------------------------------|----------------------------------------------------------|
| `1`    | `market_state`     | The market's trading state changed (open, lunch break, closed, non-trading day); the market's values are sent again first, with the state and the freshness of the notice | Connections subscribing a symbol of the market           |
| `2`    | `source_degraded`  | The market's data source is failing (`text` is the reason); or, with `market = 0` and `text = quote unavailable`, the gateway cannot reach kunlun-quote                   | Same; `market = 0`: every connection with a subscription |
| `3`    | `source_recovered` | The data source works again; with `market = 0` and `text = quote available`, the gateway reaches kunlun-quote again                                                       | Same                                                     |
| `4`    | `symbol_unknown`   | The data source does not know `symbol` (or kunlun-quote refused it; `text` tells which); the symbol stays subscribed                                                      | Connections subscribing the symbol                       |
| `5`    | `service_shutdown` | kunlun-quote announced a planned stop (`market = 0`); values pause until it is back                                                                                       | Every connection with a subscription                     |
| `6`    | `instruments_updated` | kunlun-quote published a version of the instrument master (`market = 2`, `state = 0`, no symbol); `text = instruments day=20261112 rev=2 phase=confirmed rows=5310` (§7.12) | Every logged-in connection, subscribed or not (gateway `[instruments]` and `[market]` on) |

Ignore undefined `kind` and `state` values.

### 5.12 `InstrumentsResponse` (`0xA4`)

One page of the instrument master, the answer to one `InstrumentsRequest` (§7.12).

| Offset | Length | Type      | Field             | Description                                                                                         |
|--------|--------|-----------|-------------------|-----------------------------------------------------------------------------------------------------|
| 0      | 4      | `u32`     | `request_id`      | The request's `request_id`                                                                          |
| 4      | 1      | `u8`      | `result`          | Result code, below                                                                                  |
| 5      | 1      | `u8`      | `market`          | The request's market                                                                                |
| 6      | 4      | `u32`     | `trading_day`     | `YYYYMMDD` of the rows; `0` when none                                                               |
| 10     | 4      | `u32`     | `rev`             | The day's current revision (with `changed`, the one to start again with)                            |
| 14     | 1      | `u8`      | `phase`           | Phase of the revision: `1` pre-open, `2` confirmed, `3` manual; `0` when none                       |
| 15     | 4      | `u32`     | `total`           | Rows of the revision                                                                                |
| 19     | 4      | `u32`     | `latest_day`      | The newest day kunlun-quote wrote a header for (ready or not, trading or not); `0` when none        |
| 23     | 1      | `u8`      | `latest_status`   | Status of `latest_day`: `1` pending, `2` ready, `3` failed, `4` non-trading; `0` when none          |
| 24     | 8      | `i64`     | `published_us`    | Publication of the revision, UTC Unix microseconds; `0` when none                                   |
| 32     | 1      | `u8`      | `px_scale`        | Decimal scale of the rows' prices (`2`)                                                             |
| 33     | 2      | `u16`     | `count` (N)       | Rows in this page                                                                                   |
| 35     | …      | `row` × N | `rows`            | Ascending code                                                                                      |
| …      | 1      | `u8`      | `next_cursor_len` | Code of the page's last row; the request's cursor when the page is empty                            |
| …      | …      | ASCII     | `next_cursor`     |                                                                                                     |
| …      | 1      | `u8`      | `flags`           | Bit 0 `has_more`: more rows of the revision follow                                                  |

Each `row` starts with its own length, so a reader skips fields a later version appends:

| Offset    | Length | Type   | Field          | Description                                                                                                   |
|-----------|--------|--------|----------------|---------------------------------------------------------------------------------------------------------------|
| 0         | 2      | `u16`  | `row_len`      | Bytes of the row after this field (`46 + S + M + I` in this version)                                          |
| 2         | 1      | `u8`   | `symbol_len` (S) |                                                                                                             |
| 3         | S      | ASCII  | `symbol`       | Code, for example `600519`                                                                                    |
| 3+S       | 1      | `u8`   | `exchange`     | `1` SSE, `2` SZSE, `3` BSE                                                                                    |
| 4+S       | 1      | `u8`   | `board`        | `1` SSE main board, `2` STAR Market, `3` SZSE main board, `4` ChiNext, `5` BSE                                |
| 5+S       | 1      | `u8`   | `status`       | `1` normal, `2` suspended, `3` pending listing                                                                |
| 6+S       | 2      | `u16`  | `flags`        | Bit 0 ST, 1 \*ST, 2 delisting period, 3 new listing, 4 ex-dividend, 5 ex-rights, 6 unprofitable, 7 weighted voting rights, 8 no price limit |
| 8+S       | 1      | `u8`   | `limit_source` | `1` computed by kunlun before the open, `2` the source's own values                                           |
| 9+S       | 1      | `u8`   | `limit_pct`    | Price-limit percentage; `0` without a limit                                                                   |
| 10+S      | 1      | `u8`   | `name_len` (M) | Bytes of the name                                                                                             |
| 11+S      | M      | UTF-8  | `name`         | The exchange's short name exactly as published (`贵州茅台`, `*ST美丽`, `万  科Ａ`); empty when unknown            |
| 11+S+M    | 8      | `i64`  | `prev_close_m` | Base price of the day's limits (previous close, or the ex-dividend reference price), mantissa at `px_scale`; `i64::MIN` when none |
| 19+S+M    | 8      | `i64`  | `limit_up_m`   | Upper price limit; `i64::MIN` without a limit                                                                 |
| 27+S+M    | 8      | `i64`  | `limit_down_m` | Lower price limit; `i64::MIN` without a limit                                                                 |
| 35+S+M    | 4      | `u32`  | `min_qty`      | Smallest order quantity (shares)                                                                              |
| 39+S+M    | 4      | `u32`  | `qty_step`     | Quantity step above `min_qty`                                                                                 |
| 43+S+M    | 4      | `u32`  | `list_date`    | `YYYYMMDD`; `0` when unknown                                                                                  |
| 47+S+M    | 1      | `u8`   | `industry_len` (I) | Bytes of the industry; a row of an older gateway ends before this field (no industry)                     |
| 48+S+M    | I      | UTF-8  | `industry`     | Industry, at most 32 characters, as the source classifies it: two levels joined by `·` (`有色金属·工业金属`) or one name; empty when unknown |

| `result` | Name           | Meaning                                                                                                                                   |
|----------|----------------|-------------------------------------------------------------------------------------------------------------------------------------------|
| `0`      | `ok`           | Rows of the day and revision (a page may be empty)                                                                                        |
| `1`      | `unavailable`  | No readable instrument master behind kunlun-data (not configured, database down, schema too old), no answer within `[instruments] request_timeout_ms`, or the K23 link is down |
| `2`      | `not_found`    | No ready day matches (`trading_day` without a published version, or none ready yet); `latest_day` and `latest_status` are still filled   |
| `3`      | `changed`      | `rev` is not the day's current revision: a newer version was published between pages; the head fields name the current one, no rows     |
| `4`      | `invalid`      | The market is not China A-shares, or `trading_day` is not a date                                                                          |
| `5`      | `rate_limited` | The connection has a page open already, or asked for more pages per second than allowed (§7.12)                                          |

A page that is not `ok` carries no rows and `has_more = 0`. Treat undefined `result` values as `unavailable` and
undefined codes in a row as unknown.

### 5.13 `FillsResponse` (`0xA5`)

One page of the fill history, the answer to one `FillsRequest` (§7.14).

| Offset     | Length | Type   | Field              | Description                                                                                 |
|------------|--------|--------|--------------------|---------------------------------------------------------------------------------------------|
| 0          | 4      | `u32`  | `request_id`       | The request's `request_id`                                                                  |
| 4          | 1      | `u8`   | `result`           | Result code (below)                                                                         |
| 5          | 1      | `u8`   | `market`           | The request's market                                                                        |
| 6          | 1      | `u8`   | `symbol_len` (S)   |                                                                                             |
| 7          | S      | ASCII  | `symbol`           | The request's symbol                                                                        |
| 7+S        | 2      | `u16`  | `count` (N)        | Fills on the page                                                                           |
| 9+S        | …      | fill   | `fills`            | N fills, oldest first, in ascending `(transact_us, exec_id)` order                          |
| …          | 1      | `u8`   | `next_cursor_len`  |                                                                                             |
| …          | …      | ASCII  | `next_cursor`      | Cursor of the next page (that of the page's last fill; the request's own without fills)     |
| …          | 1      | `u8`   | `flags`            | Bit 0 `has_more`: more fills follow; other bits zero                                        |

A fill:

| Offset   | Length | Type   | Field          | Description                                                                          |
|----------|--------|--------|----------------|--------------------------------------------------------------------------------------|
| 0        | 1      | `u8`   | `exec_id_len` (E) | `1..=64`                                                                          |
| 1        | E      | ASCII  | `exec_id`      | Tag 17 of the fill's `ExecReport`, unique by market and day                          |
| 1+E      | 8      | `u64`  | `order_id`     | Tag 37                                                                               |
| 9+E      | 1      | `u8`   | `side`         | `1` buy, `2` sell                                                                    |
| 10+E     | 1      | `u8`   | `trade_class`  | `0` cash, `1` margin buy, `2` short sale                                             |
| 11+E     | 8      | `u64`  | `qty`          | Shares filled                                                                        |
| 19+E     | 9      | price  | `price`        | Fill price (at least two decimals)                                                   |
| 28+E     | 8      | `i64`  | `transact_us`  | Tag 60, UTC microseconds                                                             |

| `result` | Name           | Meaning                                                                                                                      |
|----------|----------------|------------------------------------------------------------------------------------------------------------------------------|
| `0`      | `ok`           | Fills of the range after the cursor (a page may be empty)                                                                    |
| `1`      | `unavailable`  | kunlun-data cannot read the fills (database down, over its time limit), no answer within `[fills] request_timeout_ms`, or the K23 link is down |
| `2`      | `invalid`      | The market is not China A-shares, the symbol not a six-digit code, `from_us < 0` or `from_us >= to_us`, or the cursor malformed or outside the range |
| `3`      | `rate_limited` | The connection has a page open already, or asked for more pages per second than allowed (§7.14)                              |

A page that is not `ok` carries no fills and `has_more = 0`. Treat undefined `result` values as `unavailable`.

---

## 6. Login

### 6.1 First-Frame Rules

1. The first frame after connection must be `Login` and must arrive within the handshake deadline. A first frame `ManagerLogin` (`0x02`) makes the connection a manager connection instead (§11), a first frame `UpdateHello` (`0x03`) an update connection ([`update-v1.md`](update-v1.md)).
2. Invalid frame length: disconnect **without a response** and count a source-IP failure.
3. First frame is neither `Login`, `ManagerLogin` nor `UpdateHello`: gateway disconnects **without a response** and counts a source-IP failure. A gateway older than the update protocol counts an `UpdateHello` this way too, so five update checks within a minute block the source address (and its trading logins) for five minutes: deploy kunlun-system, then the gateway, before releasing an App that sends `UpdateHello` ([`update-v1.md`](update-v1.md) §8).
4. Malformed Login payload: if bytes 1–11 contain a valid account, return `LoginResponse{accepted=0, reject_code=4005}` then disconnect. Otherwise return `Reject` with 4005, or 5001 for invalid account format, then disconnect.
5. Only `kind = 1` is accepted. Other values receive `LoginResponse` 2200 or 4005.
6. For K1 relayed through gateway, this Login is necessarily the first dispatch relay frame.
7. Messages sent before successful login are not processed. The gateway answers a market-data request sent before dispatch's accepted `LoginResponse` reached it with `Reject 2205`.

Successful login order: dispatch opens the session → notifies account with K4 `SessionOpened` → returns `LoginResponse{accepted=1, session_id}`. The client may submit orders after success; account always observes the session before its orders.

### 6.2 Account + Password (`kind = 1`)

- Login through gateway/K1. TLS protects transport; Login carries the plaintext password.
- dispatch verifies the account's argon2id PHC `password_hash` from kunlun-system's directory (set in the manager app; `clients.toml` only until the first directory publication); the account must exist and be `active`.
- If gateway cannot reach dispatch, gateway returns `LoginResponse{accepted=0, reject_code=6003, text="dispatch temporarily unavailable"}` and disconnects.

### 6.3 Login Failure Responses

| Condition                                                 | Client Receives                   | `reject_code`                                               |
|-----------------------------------------------------------|-----------------------------------|-------------------------------------------------------------|
| Invalid frame length or handshake timeout                 | Nothing; disconnect               | —                                                           |
| First frame is not `Login` (nor `ManagerLogin`, `UpdateHello`) | Nothing; gateway disconnects | —                                                           |
| Malformed Login with recoverable account                  | `LoginResponse`                   | `4005`                                                      |
| Malformed Login without recoverable account               | `Reject`, then disconnect         | `4005`; invalid account format uses `5001` in `Reject.code` |
| Unknown account, wrong password, or missing password hash | `LoginResponse`                   | `2200`                                                      |
| `kind` is not `1`                                         | `LoginResponse`                   | `2200` or `4005`                                            |
| Right password, account status `suspended`/`closed`       | `LoginResponse`                   | `2201`                                                      |
| Client repository not ready                               | `LoginResponse`                   | `6000`                                                      |
| gateway cannot reach dispatch                             | gateway-generated `LoginResponse` | `6003`                                                      |
| Authentication backend error                              | `LoginResponse`                   | `9000`                                                      |

- Failed `LoginResponse` uses `session_id = 0`; the server closes afterward.
- Login failures, format errors, and handshake timeouts count against the source IP. Reaching `ban_after_failures` within `failure_window_secs` blocks it for `ban_secs`; blocked connections are silently rejected. gateway defaults: five failures in 60 seconds, blocked for 300 seconds. RelayHeader carries the real client IP to dispatch. gateway counts TLS, first-frame, and relay failures, and every `ManagerLogin` that kunlun-system refuses for its credentials (§11, 2200 `invalid_credentials` or `locked`); dispatch maintains its own login-failure blocklist. A `ManagerLogin` refused for another reason, or a refused `UpdateHello` (its service is off or kunlun-system is unreachable), is answered and does not count; a gateway that predates `UpdateHello` counts it as a bad first frame (§6.1).
- The password is checked before the account status: a wrong password gets `2200` whether the account exists, is active, or is disabled, and only the right password learns `2201`. An unknown account or one without a password hash is checked against a dummy hash, so the answer time does not tell either.
- Repeated failed password logins of one account, from any source, delay its next password logins (dispatch `[login_backoff]`: after 3 failures the next login waits 0.5 s, doubling up to 5 s; never a lock). The wait comes before the password check, the right password still logs in after it, and a success clears the count.
- gateway silently rejects sources exceeding `[guard]` connection limits: default global 1000, 20 concurrent per IP, and 10 new connections per second per IP.

### 6.4 `session_id`

- dispatch allocates u64 `((startup Unix seconds & 0xFF_FFFF_FFFF) << 24) + incrementing sequence`, starting at 1.
- One per connection, never reused; IDs after dispatch restart do not overlap earlier IDs.
- Used only for identity and logging. Clients do not echo it; reconnect receives a new `session_id`.

### 6.5 Account Binding

- A session binds only the Login account. Subsequent `NewOrder`, `Cancel`, `Replace`, `Query`, and market-data full_account values must match or receive `Reject 2206` without forwarding.
- One account may have multiple concurrent sessions.

### 6.6 Duplicate `Login`

- During post-login relay, gateway rejects a second Login by closing without `Reject` and counting an IP failure.

---

## 7. Order Flow and Downstream Semantics

### 7.1 Typical Flow

```text
Client                         dispatch/account                    order/reply
  │ NewOrder ───────────────►│ field, account, rate checks → account gate, risk managements
  │                          │ allocate order_id + ClOrdID ──────────►│
  │◄──── OrderStatus '0' ────│ (account: accepted)                    │ matching
  │                          │                                      │ FIX 150=0 (New)
  │◄──── ExecReport ─────────│◄──────── reply assigns reply_seq ◄────│
  │◄──── ExecReport ─────────│◄──────────── 150=F (fill)... ◄────────│
```

- account rejection returns `OrderStatus{ord_status='8', reject_code}`. Rejection before ID allocation uses `order_id = 0` and an empty `client_order_id`; `client_ref` identifies the request.
- order rejection, such as unresolved market, returns account `OrderStatus '8'` with order's rejection code.
- Failure after order acceptance, such as precheck failure, returns FIX `150=8` in `ExecReport`.
- dispatch/account cancel/replace rejection returns `Reject{ref_msg_type=0x11/0x12, client_ref}`; order rejection returns FIX `35=9`.
- Successful cancel/replace returns FIX `150=4` (Canceled) or `150=5` (Replaced). Tag 11 is the request's `C` or `R` ClOrdID and Tag 41 the original order's `N` ClOrdID; Tag 37 stays the original `order_id`.

An order that arrives while its market is outside account's direct windows (A shares: before 09:29, from 14:55, and
on non-trading days, Shanghai time) waits in account's off-hours queue and is sent to order shortly before the open
(A shares: 09:29):

```text
Client                         dispatch/account                    order/reply
  │ NewOrder ───────────────►│ checks; the market is outside its direct windows
  │◄── OrderStatus 'A' ──────│ queued release_at=2026-11-05T09:29:00+08:00 day=20261105 (this session, client_ref)
  │          …               │ 09:29: risk, then order ─────────────►│
  │◄── OrderStatus '0' ──────│ accepted (every session of the account, client_ref 0)
  │◄──── ExecReport ─────────│◄──────────── 150=0, 150=F ... ◄───────│
```

### 7.2 `OrderStatus`

- Generated by account and returned to the submitting session; the statuses of an off-hours queue order after its
  first one go to every session of the account (below).
- Match a status to its `NewOrder` by `client_ref`; from then on `order_id` and `client_order_id` identify the order.
- `'0'`: account accepted the order into the order-forwarding channel; `text = "accepted"`.
- `'8'`: rejected, with reason in `reject_code`.
- An order may receive `'0'` then `'8'` if order later rejects it or forwarding drops it (`6005`), but never `'8'` then `'0'`.
- `OrderStatus` reflects account acceptance only; subsequent lifecycle state comes from `ExecReport`.

**Off-hours queue.** account holds the orders of a queue market that arrive outside its direct windows and releases
them in arrival order before the open. Only day limit orders are queued; others are rejected with `5009`.

| `ord_status` | When | Delivered to | `client_ref` | `text` |
|---|---|---|---|---|
| `'A'` (PendingNew) | The order was queued, stored, and given its `order_id` and ClOrdID | The submitting session | The `NewOrder`'s | `queued release_at=<release> day=<YYYYMMDD>` |
| `'A'` (PendingNew) | Its release moved to a later day (the day became a holiday) | Every session of the account | 0 | `queued release_at=<release> day=<YYYYMMDD>` with the new values |
| `'A'` (PendingNew) | Amended in place by a `Replace` (markets whose queue policy amends; never A shares) | Every session of the account | 0 | `queued release_at=<release> day=<YYYYMMDD> replaced` |
| `'0'` | Released and accepted into the order-forwarding channel | Every session of the account | 0 | `accepted` |
| `'8'` | Rejected at its release (gate, risk, or forwarding), or by order afterwards | Every session of the account | 0 | `release: <reason>` at the release; order's text afterwards |
| `'4'` | Canceled while queued | Every session of the account | 0 | `canceled in queue` |
| `'C'` | Not released within its window (order link down, operational halt, or account stopped), no window left within the horizon, or expired by an operator | Every session of the account | 0 | `expired in queue: <reason>`: `not_released_in_window`, `no_release_window`, `operator` |

- `<release>` is RFC 3339 with whole seconds and the market's UTC offset (for example `2026-11-05T09:29:00+08:00`);
  `<YYYYMMDD>` is the trading day of the release. Parse the `key=value` pairs and the trailing ` replaced` word, and
  ignore unknown ones. `OrderStatus` has no price or quantity: after a ` replaced` status, `Query{kind=2 Order}`
  gives the amended terms. An amended order may move to the tail of its release (a new price or a larger quantity),
  so its `release_at` may be later than before.
- Sequences: `'A' → '0' → (ExecReport)`, `'A' → '0' → '8'`, `'A' → '8'`, `'A' → '4'`, `'A' → 'C'`, with any number of
  further `'A'` before the release; never `'8'` then `'0'`.
- A queued order is identified by `order_id`: its ClOrdID may change at the release (a release on another service
  trading day or under another ClOrdID master key than it was queued with); `'0'` and the reports carry the one sent
  to order.
- Statuses with `client_ref = 0` answer no request; apply them to the order with that `order_id`, creating a row
  (and querying the order) when the session has none.
- Cancel of a queued order: no `Reject` and no FIX `150=4` follow; the `'4'` status is the answer. While the release
  is in progress the cancel is rejected with `6000` `order is being released; retry`.
- Replace of a queued order follows the market's queue policy: A shares answer `Reject` `5008` (cancel and submit
  again), as after the open; a market whose policy amends in place answers with the ` replaced` status above (no
  `Reject`, no FIX `150=5`), or a `Reject` with the code of the failed check. While the release is in progress:
  `6000`, as for a cancel.
- `Query{kind=1 Orders}` and `kind=2` show a queued order as `'A'`. Queued orders produce no `ExecReport` and are
  invisible to `RepliesSinceSeq` and `RepliesSinceUs` (§7.5).

### 7.3 `ExecReport`

- Reports flow order → reply → dispatch and fan out to **all sessions bound to the account**.
- Fan-out is best effort and is not buffered for offline sessions, but account records every report for query recovery (§7.5).
- Frame-header `fund`/`account` equals FIX tags `57`/`1`.

**Deduplication**: reports may repeat after order or internal-channel replay. Clients must deduplicate by FIX `(49, 56, 34)`.

- Replay sets `43=Y`, preserves original tags 49/56/34/17/60, and updates only Tag 52.
- Discard an already-processed `(49,56,34)` with `43=Y`; otherwise process it normally.
- Replayed reports may have a different `reply_seq`, so never deduplicate by reply_seq.
- Tag 34 starts at 1 per `(49,56)` each trading day. Scope dedup state by trading day, optionally using Tag 17 ExecID.

### 7.4 `reply_seq`

- reply allocates from system ranges that never repeat across days/restarts; later ranges are greater.
- Values increase in reply receipt order within a range, +1 by default. reply restart switches ranges and creates a gap.
- The sequence is global across **all accounts**, so per-account values increase but are noncontiguous; gaps do not imply loss.
- Retain the maximum processed value as the recovery-query starting point.

### 7.5 Recovery

After reconnect, slow-consumer disconnect, or suspected loss:

1. Log in again.
2. Send `Query{kind=3 RepliesSinceSeq, arg=maximum processed reply_seq}`, or `Query{kind=4 RepliesSinceUs, arg=Unix microseconds}`.
3. Deduplicate and apply by `(49,56,34)`; if needed, reconcile against `Query{kind=1 Orders}` snapshots.
   Off-hours queue orders and their statuses appear only in `Orders` snapshots (as `'A'` while queued, §7.2).

Query results and live pushes may arrive concurrently; pass both through the same deduplication logic.

A reconnect through another gateway port (a backup port, §1) follows the same steps: the `reply_seq` stream and the
deduplication keys belong to the account, whichever port the new session came through.

Market-data subscriptions belong to the connection (§7.7), so a connection starts without any: subscribe again after
every login. The Rust SDK does this on its own. It keeps the desired set that `subscribe_market`,
`unsubscribe_market`, `unsubscribe_market_all`, and `replace_market_subscriptions` change (also while disconnected:
the call then fails with `Closed`, but the set changes), and after every login it queues the whole set ahead of user
traffic, after the backfill query of a reconnect: a `MarketSubscribe` with `replace` for the first 50 symbols and
plain subscribes for the rest. It delivers `MarketData` only for symbols in the desired set. Bars missed while
disconnected are read again with `BarsRequest` (§7.8).

### 7.6 Ordering

- `OrderStatus` from account/K4 and `ExecReport` from reply/K6b use separate paths with **no cross-stream order guarantee**. FIX `150=0` may precede `OrderStatus '0'`.
- `ExecReport` for one account follows reply processing order; one session writes downstream messages from a single FIFO queue.
- The gateway's own frames (§7.7, §7.8) are written between dispatch's frames; they have no ordering relation to
  orders and reports.

### 7.7 Market-Data Subscriptions

```text
Client                          gateway                                  kunlun-quote
  │ MarketSubscribe 600519 ───►│ checks; 600519 had no subscriber ─K22 add────►│ fetches 600519
  │◄──── SubscribeResponse ────│                                                │
  │◄──── MarketData ───────────│◄──────────── current bar, pushed bars ─────────│
  │◄──── MarketData ... ───────│ latest value per symbol and connection         │
  │ (connection closes) ──────►│ last subscriber of 600519 gone ─K22 remove────►│
```

Served by the gateway with `[market]` enabled; otherwise every market-data request is answered with `Reject 4004`
(§1). The values are 5-minute bars of China A-shares taken from a public data source by kunlun-quote.

- **Subscriptions belong to the connection**, not to the account. Connections of one account are independent. When a
  connection ends for any reason (logout, App exit, network failure, TLS error, slow-consumer disconnect, the end of
  its dispatch session, or a dead peer found by TCP keepalive), every subscription of it ends; nothing outlives the
  connection or a gateway restart. A client switching symbols sends `MarketUnsubscribe` for the old ones and
  `MarketSubscribe` for the others (or one `MarketSubscribe` with `replace`), and sends nothing at logout.
- The gateway subscribes a symbol at kunlun-quote when the first connection subscribes it and unsubscribes it when
  the last one drops it; a repeated subscribe changes nothing and is answered again with the set and the current values.
- Requests are checked in this order; each failure is a `Reject` with `ref_msg_type` and `client_ref = request_id`:

| Condition                                                                                                      | Answer                                                                          |
|----------------------------------------------------------------------------------------------------------------|---------------------------------------------------------------------------------|
| More than `[market] max_requests_per_sec` (5) subscribe and unsubscribe requests in a second on the connection | `Reject 6001`                                                                   |
| Format error (§4.7, §4.8)                                                                                      | `Reject 4005`; the 32nd malformed market-data request of a connection closes it |
| dispatch's accepted `LoginResponse` has not passed the gateway yet                                             | `Reject 2205`                                                                   |
| `full_account` is not the logged-in account                                                                    | `Reject 2206`                                                                   |
| A market-data type the gateway does not serve                                                                  | `Reject 4004`                                                                   |

- Items are checked one by one (§5.8): only China A-shares with six-digit symbols, at most
  `[market] max_symbols_per_connection` (20) per connection. A symbol the data source does not know stays subscribed
  and is announced with `MarketNotice symbol_unknown`.
- **Values.** A `MarketData` is sent after the `SubscribeResponse` and whenever kunlun-quote reports a new or changed
  bar for the symbol: the forming bar once per fetch cycle, then its final version. The gateway keeps at most one
  unsent value per symbol and connection, so a slow reader skips intermediate values but always receives the latest.
  Answers (`SubscribeResponse`, `BarsResponse`, `Reject`) are never dropped; a connection with more than 256 unsent
  answers is closed. At most 32 unsent notices are kept; older ones are dropped. dispatch's frames are always written
  first and never split.
- **Freshness and state.** A value is current until `fresh_until_us`; `state` tells whether the market is open, in its
  lunch break, closed, not trading, or has a failing source. A `market_state` notice restates the values of its market
  before it is sent.
- **When kunlun-quote is unreachable**, subscribe and unsubscribe requests are still answered by the gateway, and every
  connection with a subscription gets `MarketNotice{market=0, kind=source_degraded, text="quote unavailable"}` (again
  after each `SubscribeResponse` while it lasts). When kunlun-quote answers again, the gateway restores the
  subscriptions there, sends `source_recovered` (`quote available`), and the values follow.
- Market-data requests do not count toward the order-entry rate limit (§8.1).

### 7.8 Bar Pages

```text
Client                 gateway                               kunlun-data
  │ BarsRequest ──────►│ checks, limits ─K23 [0x11] query────►│ reads the bars kunlun-quote stored
  │◄── BarsResponse ───│◄──────────── one page ───────────────│
  │ BarsRequest (cursor_us = next_cursor_us) ... until has_more = 0
```

Served by the gateway with `[bars]` enabled; otherwise `BarsRequest` is answered with `Reject 4004` (§1).

- **Time.** `from_us`, `to_us`, and `cursor_us` are UTC Unix microseconds; `from_us` and `to_us` are on whole minutes.
  Convert market time (`Asia/Shanghai` for A-shares) at the client; the Rust SDK has helpers for it.
- **Range.** A page holds the bars lying wholly inside `[from_us, to_us]`: `bar_end_us - period_s × 10^6 >= from_us`
  and `bar_end_us <= to_us`. For example 09:30–10:00 Shanghai time gives the six bars ending 09:35 … 10:00; one
  A-share trading day has 48 bars. Only `period_s = 300` exists.
- **Forming bar.** Only complete bars, unless flag bit 0 asks for the last bar while it is still forming.
- **Paging** is driven by the client with a keyset cursor: the first request has `cursor_us = 0`; while `has_more = 1`,
  ask again with `cursor_us = next_cursor_us`; a page holds bars with `bar_end_us > cursor_us`. Nothing is kept on the
  server between pages, so stopping is cancelling and a request repeated with the same cursor continues where it left
  off.
- **Page size.** `limit` bars (`0`: `[bars] default_limit`, 500), capped by `[bars] max_limit` (1000) and the byte budget
  `[bars] max_page_bytes` (48 KiB of 53-byte bars), so a page holds at most 927 bars with the defaults.
- **Results.** Every way of not getting bars is a `result` code (§5.10), never a timeout: symbol, period, and range
  rules are answered at once without asking kunlun-data; `unavailable` when kunlun-data cannot read the bars or does
  not answer.
- **Limits per connection**: at most `[bars] max_inflight_per_session` (1) page open and `[bars] max_pages_per_sec` (2)
  pages per second; a request over either is answered with an empty page `rate_limited`, not a `Reject`. Ask again
  shortly; the Rust SDK's `bars_all` does so after 500 ms, up to 20 times in a row. Rule results do not count.
- **Rejects**: `2205` before login, `2206` for another account, `4005` for a format error (§4.9), `4004` when not
  served. The Rust SDK ends a pending bar request on such a `Reject` at once, as an `unavailable` page carrying the
  reject code.

### 7.9 Targets

```text
Client              dispatch                                    kunlun-position
  │ TargetSet ───────►│ account, rate limit ─K15 [0x19]────────►│ target day, version rules,
  │                   │                                         │ WAL write and sync
  │◄── QueryResponse ─│◄──────────── one answer ────────────────│ (body kind 6, one row)
  │ Query kind 8 ────►│ ─K15 [0x12]────────────────────────────►│ rows with the day's totals
```

The position service keeps, per account and A-share symbol, at most one active trading target: a side and an amount
to trade on one trading day, the target day. A target is a plan for the client only: it neither creates, holds, nor
checks any order, and orders are never refused because of one.

- **Target day.** A change made on a trading day before the market's last session ends (15:00 for A-shares) belongs
  to that day; a later change, or one made on a weekend or holiday, belongs to the next trading day. Trading days come
  from the server's trading calendar (the A-share calendar of kunlun-quote, or a holiday file). The day is decided
  when the change arrives and kept with it; it is never earlier than the market's trading day on the server.
- **End.** A target counts until its day is over: when the market rolls to a later trading day the target expires,
  recorded with the day's buy and sell totals. The symbol then has no active target; its kind 8 row, present while
  the account has a position in the symbol, shows `side = 0` and the expiry as the last change (`source = 3`).
- **Versions.** Every symbol has a version `rev`, raised by one by every set, clear, and expiry and never reset. A
  change carries the version it is based on, `base_rev`: the `rev` of the symbol's row in the latest kind 8 answer
  (with an active target or not), `0` for a symbol without a row. The service applies the rules in this order:

| # | Situation | Outcome |
|---|---|---|
| 1 | The symbol's last change has the current `rev` and the same `base_rev`, `action`, `side`, amount, and note | Replay: nothing is written; `status = 0` with the current row |
| 2 | An active target, and `base_rev` is its `rev` | Applied: `rev + 1`; `status = 0` with the new row |
| 3 | No active target, `base_rev` is 0 or the current `rev`, and the action is set | Applied: `rev + 1`; `status = 0` with the new row |
| 4 | No active target, and the action is clear | Nothing is written; `status = 0` with the current row |
| 5 | Anything else | `status = 5013` (`target_conflict`) with the current row |

On `5013` the answer's row is the target as it is now: show it and decide again with its `rev` as `base_rev`. A
resend of the very change that was applied (after a timeout, `6000`, `6003`, or a reconnect) is a replay as long as
no other change followed it.

- **Durability.** A change is written to the position service's log and synced to disk before it is answered, so an
  answer with `status = 0` survives a restart; versions survive restarts too.
- **Records.** Every set, clear, and expiry, and every correction of an expired target's day totals by a late fill, is
  kept as an event in the database (table `position_target_event`), with the account, the connection's `session_id`
  and the change's `request_id`, the previous target, and the note.
- **Limits.** Amounts above `[targets] max_amount` (10,000,000,000.00 by default) and more active targets of one
  account on one target day than `[targets] max_per_account` (200 by default; replacing a target does not add one)
  are refused with `5014`, as are markets other than A-shares ([configuration §13.16](../configuration.md#1316-targets-client-trading-targets)).
- **No push.** Changes are not announced to other connections of the account; they see them in the next kind 8
  answer.
- **Day totals.** A kind 8 row carries the symbol's buy and sell totals of `legs_day`, from fills only, every trade
  class added up. They are not the totals of a working order: count working orders on the client side.
- **Not served.** A server that keeps no targets (position `[targets] enabled = false`) answers `TargetSet` and query
  kind 8 with `status = 4004`. A dispatch that does not know `0x14` answers it as an undefined type:
  `Reject{code=4004, ref_msg_type=0x14, client_ref=0}` (§8.4).

### 7.10 Risk Plan

```text
Client              dispatch                     kunlun-account (shard of the account)
  │ Query kind 10 ───►│ ─K4───────────────────────►│ read-only view of the risk engine
  │◄── QueryResponse ─│◄───────────────────────────│ (body kind 8: Header, Markets, Pools, Symbols)
  │◄── Notification 6 (risk plan changed) ─────────│ after settings applied or a new risk day
  │ NewOrder ────────►│ ─K4───────────────────────►│ checked against the plan: 5015–5019, or 6000 while not ready
```

The account service checks every new order of a tracked market against the account's risk plan of the **risk day**:
a **trading limit per currency** (one limit pool for every market whose orders use the currency: A-shares CNY, an FX
pair its quote currency) and, per symbol, a **lower and an upper inventory level** of the position. A manager sets
them in the manager-app; without a setting the limit is 100 % of the effective baseline cash and the levels are the
baseline position ±50 % of its size (a symbol not held at the baseline: 0 and 0, so it cannot be bought until a
manager sets an upper level). Unlike a target (§7.9), the risk plan refuses orders.

- **Risk day.** It starts every day (weekends included) with kunlun-system's 08:00 Asia/Shanghai publication, when the
  account service takes the baseline: the cash per currency and the positions at that moment. The settings a manager
  made stay in force from day to day until they are changed or reset. Until the day's baseline is in place the
  Header's `ready` is 0,
  the figures are the previous day's, and new orders of a tracked market are refused with `6000`
  (`risk engine not ready: baseline pending`, or `risk engine not ready: market cna`); this normally lasts seconds.
- **Modes.** Each Market item says how the account service treats the market's orders: `off` (not checked; no Symbol
  items), `shadow` (checked and counted in the plan, never refused), `enforce`.
- **Checks**, in this order: a market order the market's rules do not take (`5019`: A-shares a market buy, FX every
  market order) → the pool: `used + the order's use > limit` (`5015`; an A-share buy uses limit price × quantity, an
  FX order the margin of the part that opens a position) → a buy above the upper level, counting working buys
  (`5016`), a sell below the lower level, counting working sells (`5017`) → a sell above the market's sellable
  quantity (`5018`, A-shares T+1). Working orders count as if they filled. A fill of the other side gives no use back
  within the day. A limit or level lowered below what is used or held refuses only new orders.
- **Refusal text.** A refused new order gets `OrderStatus '8'` (a replace a `Reject`) with the code and an English,
  machine-readable `text`: `risk: <kind>` followed by `key=value` words separated by one space. Quantities are
  integers (A-shares shares, FX base-currency units); amounts carry the currency's decimal places without thousands
  separators. An order released from the off-hours queue has the prefix `release: `. Readers ignore unknown keys and
  accept any key order and missing keys.

| Code | `text` |
|---|---|
| `5015` `risk_day_limit` | `risk: day_limit ccy=CNY market=cna used=507850.00 limit=600000.00 order=850000.00` (`order`: the order's use) |
| `5016` `risk_above_upper` | `risk: above_upper market=cna symbol=600519 qty=2300 working=300 order=800 upper=3000` (`working`: working buys) |
| `5017` `risk_below_lower` | `risk: below_lower market=fx symbol=GBPUSD qty=0 working=0 order=10000 lower=0` (`working`: working sells) |
| `5018` `risk_not_sellable` | `risk: not_sellable market=cna symbol=600519 sellable=800 order=1200` |
| `5019` `risk_market_order` | `risk: market_order market=fx side=buy` |
| `6000` `service_not_ready` | `risk engine not ready: baseline pending`, `risk engine not ready: market cna`, `risk engine error: <detail>` (retry later) |

- **Changes.** After a manager's settings are applied, or a new risk day started, every session of the account gets
  `Notification{kind=6, market=0, text="risk plan changed day=<YYYY-MM-DD> version=<n>"}` (§5.6). Read the plan
  again (also when the text cannot be parsed); it is a signal, not a message to show. Readers ignore further
  `key=value` words.
- **Reading.** Query kind 10 reads the plan as the risk engine holds it at that moment; a client shows its figures as
  given (`buyable` and `can_sell` of §5.4) and never recomputes the levels. Ask again after a refusal with 5015–5019,
  after fills, after Notification 6, and from 08:01 Shanghai time while the Header's `day` is not today.
- **Not served.** A server whose account service tracks no market answers kind 10 with `status = 4004`; orders are then
  not checked.

The Rust SDK reads the plan with `Client::risk_plan` (`QueryResult.risk_plan`), recognises Notification 6 with
`kunlun_client::risk::risk_changed`, and parses a refusal with `RiskRefusal::parse(code, text)`.

### 7.11 Tasks

```text
manager-app ─task.* (K24)─► kunlun-system: task, task_account, task_revision rows (K28)
                              └─ task publication (trading view only, changes within 1 s together) ─K7─► account
08:00 Asia/Shanghai, every day ─► kunlun-system: day-open figures from kunlun-position (K27) → task_eval rows
                              └─ task publication ─K7─► account
Client              dispatch                     kunlun-account
  │◄── Notification 7 (tasks changed) ─────────────│ the applied trading view changed the account's tasks
  │ Query kind 11 ───►│ ─K4───────────────────────►│ the tasks of the applied trading view
  │◄── QueryResponse ─│◄───────────────────────────│ (body kind 10: Header, Tasks, Prevs)
```

A **task** (任务) is what a manager asks accounts of one fund to reach in one symbol by a deadline. It names the fund,
the market and the symbol (with an optional name), one to three **goals**, the **deadline**, an optional note, and up
to 64 accounts of the fund. Each goal compares one figure of the account's own position in the symbol (cash class)
with a value, at least (`gte`, ≥) or at most (`lte`, ≤): the quantity (A-shares a multiple of 100 shares), the market
value (quantity × price, in the symbol's currency), and the average cost per unit. A task refuses no order and is
read-only for the client: kunlun-system keeps it, records every change, and judges it.

- **Status.** Each account on a task has its own status: `in_progress`, `achieved` (every goal met), or `missed` (the
  deadline passed with a goal not met). The last two are final. A task with an account in progress is open, otherwise
  closed; a manager may also remove a task, or take an account off it.
- **Daily judgement.** Every day at 08:00 Asia/Shanghai (`[tasks] evaluate_at`, weekends and holidays included)
  kunlun-system judges every account in progress whose `judged_from` lies before the day, from the **day-open
  figures** kunlun-position holds for the position: the quantity at the open, its value at the previous close, and
  the average cost of the lots held at the open. The judgement of day `D` reflects the close of `D − 1`. All goals met:
  `achieved`; otherwise, when `D` is after the deadline: `missed` (the judgement of the day after the deadline is the
  last chance); otherwise still `in_progress`. Each judgement is the Task's `last_eval`; trades of the day show only
  in the next day's judgement.
- **Revisions.** Every change of a task makes a revision (`rev`, `changed_mask`). A change of the market, the symbol,
  the goals, or the deadline is **substantive**: it puts every final account back `in_progress`, judged against the
  revision's goals from that day (`judged_from`, `status_rev`), and the Task item is followed by a Prev item with the
  goals and deadline before it. A change of the name, the note, or the accounts alone keeps every status. A final
  status keeps the revision it was judged against (`status_rev`), which may be older than `rev`.
- **Which tasks.** The `trading` entry of the account carries its tasks in progress and those that became final within
  `[tasks] show_closed_days` (7): first the tasks in progress, then by deadline and task, at most
  `[tasks] max_per_account_view` (50). A task removed, or an account taken off it, leaves the list.
- **Live differences.** The judgement is the server's; a client may show how far the account is from each goal at the
  moment from its own position figures (query kind 5, its marks) against the current revision's goals:
  `goal − current`, with the comparisons of the goals. A task's `last_trading_day` (A-shares) is the last trading day
  on or before the deadline as kunlun-system knows the holidays.
- **Reading.** On Notification 7 read kind 11 again (also when the text cannot be parsed); it is a signal, not a
  message to show. Its text names the `trading` view's `generation` and the tasks concerned; an answer whose Header
  `generation` is below it was read before that view, and a later read brings the newer one. Status `4004` means the
  account service does not serve tasks (no directory, or no `trading` view applied yet), not that the account has none.

The Rust SDK reads the tasks with `Client::tasks` (`QueryResult.tasks`, assembled from every chunk), recognises
Notification 7 with `kunlun_client::is_task_changed` and `kunlun_client::task_changed`, and offers
`kunlun_client::tasks_not_available` (status 4004) and `kunlun_client::tasks_cover_change` (the answer's generation
covers a notification's).

### 7.12 Instrument Master

```text
kunlun-quote: trading days 08:00 pre-open version, 09:20 confirmation (Asia/Shanghai) ─► quote database
Client                     gateway                                kunlun-data
  │ InstrumentsRequest ───►│ checks, limits ─K23 [0x11] query────►│ reads the master kunlun-quote stored
  │◄── InstrumentsResponse │◄──────────── one page ───────────────│
  │ InstrumentsRequest (trading_day, rev of the first page; cursor = next_cursor) ... until has_more = 0
  │◄── MarketNotice 6 ─────│◄─K22─ kunlun-quote published a version
```

Served by the gateway with `[instruments]` enabled; otherwise `InstrumentsRequest` is answered with `Reject 4004`
(§1): the server provides no instrument master.

- **Content.** The instrument master (商品档) is reference data of one trading day: code, name, exchange, board,
  status, flags, base price (previous close), price limits, order sizes, and listing date of every share of the SSE
  and SZSE main boards, STAR Market and ChiNext (the BSE when the server collects it). On every trading day kunlun-quote
  publishes a **pre-open version** at 08:00 Shanghai time, whose limits it computes itself from the previous close
  (`limit_source = 1`) unless the source already serves the new day, then a **confirmation** at 09:20 with the
  source's own values (`limit_source = 2`); an operator may publish one by hand (`phase = 3`). Each publication raises
  the day's `rev`. The newest three ready days are kept. It is reference data only: no order is refused because of
  it.
- **Reading a day** is driven by the client with a keyset cursor: the first request has `trading_day = 0` (the newest
  ready day) or a date, `rev = 0` and an empty cursor; while `has_more = 1`, ask again with the first page's
  `trading_day` and `rev` and `cursor = next_cursor`. A page answered `changed` means a newer revision was published
  between the pages: start again from the first page. A complete reading has `total` rows. Nothing is kept on the
  server between pages.
- **Page size.** `limit` rows (`0`: kunlun-data's default, 1,000), capped by kunlun-data's `[instruments] max_rows`
  (2,000) and the gateway's byte budget `[instruments] max_page_bytes` (48 KiB; a row takes about 60–70 bytes), at least
  one row: a day of about 5,300 shares takes about 7 pages.
- **Head.** A first page with `limit = 1` names the newest ready day, its revision, phase, total and publication time,
  and `latest_day`/`latest_status`; a client holding a master compares `(trading_day, rev)` and reads the day again
  only when it differs.
- **Is today ready.** kunlun-quote writes each day's header at the Shanghai midnight, so a client compares the
  Shanghai date (`today`) with `latest_day` and `latest_status` of any page:

  | Condition | Meaning | Client |
  |---|---|---|
  | `latest_day < today` | The server has not started today | Keep the newest ready day; ask again later |
  | `latest_day = today`, `ready` | Today's master is published | Read it when `(trading_day, rev)` differs |
  | `latest_day = today`, `pending` | Today's master is being fetched | Keep the newest ready day; ask again later |
  | `latest_day = today`, `failed` | No version today (after 15:00) | Keep the newest ready day; no automatic retry |
  | `latest_day = today`, `non_trading` | No trading today | The newest ready day is valid |

  While the master held is not today's on a trading day, names, boards and flags stay valid, but the base price and
  the limits belong to another day: do not show them.
- **Notice.** Every publication reaches every logged-in connection as `MarketNotice` kind 6 (`instruments_updated`,
  §5.11) with the day, revision, phase and rows in its text, whether the connection subscribes market data or not. It
  is a signal to read the head again, not a message for the user. A connection that was not logged in learns of a
  version from the head at its next login.
- **Limits per connection**: at most `[instruments] max_inflight_per_session` (1) page open and
  `[instruments] max_pages_per_sec` (2) pages per second; a request over either is answered with an empty page
  `rate_limited`, not a `Reject`. Ask again shortly.
- **Rejects**: `2205` before login, `2206` for another account, `4005` for a format error (§4.11), `4004` when not
  served (a gateway without `[instruments]`, or a DMA connection). A client that gets `4004` shows codes alone and
  does not ask again on that connection.
- **Display.** A name is shown with its code as `贵州茅台 (600519)` under a column or title called `商品`; without a
  name (a code not in the master, no master, FX) the code stands alone ([glossary](../glossary.md#instrument-master)).

The Rust SDK reads the master with `Client::instruments_head`, `Client::instruments_page` (`InstrumentsRequest`), and
`Client::instruments_all` (`InstrumentSet`: every page held to the first page's day and revision, started again once on
`changed` or a row count other than `total`, `rate_limited` asked again after 500 ms up to 20 times; use the set when
`is_complete()`); `InstrumentSet::label` gives `名称 (代码)`. It recognises the notice with
`kunlun_client::is_instruments_updated` and `instruments_notice`, decides "is today ready" with
`kunlun_client::today_status` and `shanghai_day_number` (`InstrumentSet::prices_current` for the base price and
limits), and reports `4004` as a page or set whose `not_served()` is true. `kunlun-cli`'s REPL command `instruments`
prints a day's rows by code.

kunlun-trading-app holds the master in memory (a logout keeps it for the next login to the same server) and saves the
codes, names, exchanges, boards, units and listing dates of every complete master read to `cache/instruments.json` next
to its executable; a run's first login, and a login to another server, start with those, without prices, status or
flags, and read the whole day whatever was saved. It reads the head at login and at every
reconnect, at 08:10 Shanghai time while logged in, on a notice of a version it does not hold, and when its status bar's
`商品档` label is clicked, and reads the whole day only when `(trading_day, rev)` differs; while today's master is not
ready (`latest_day < today` or `pending`) or a reading failed, it asks again every 2 minutes between 08:10 and 15:00
Shanghai time, and nothing more after `failed` or on a non-trading day. The status bar shows the master held
as the instrument count without day or revision: `5223 个商品 (最新)` for today's, `(更新中)` while only the saved codes
and names are held, in red `(今日未更新)` or `(今日更新失败)` while it is not today's on a trading day; the trading day
is on its hover. The order form
searches the code field by code prefix or by name, names the code under it with its board and flags, and hints the
previous close and the limits (hidden while the master is not today's; a limit price outside them is a warning, never a
block). Against a server without the master (`4004`) the App shows no notification, shows codes alone, writes
`服务器未提供商品档` in grey in the status bar, and asks again only after the next login or reconnect, or a click on
that label.

### 7.13 System Announcements

kunlun-system's operators send system announcements (系统公告) on its host (`kunlun-system announce`,
[`services/system/PROTOCOL.md` §16](../../services/system/PROTOCOL.md)): maintenance notices before a restart and
other short texts. dispatch sends each one to every session as `Notification{kind: 8}` (§5.6), `market = 0`,
`ts_ms` = its start, and `text` its JSON:

```json
{"v":1,"id":17,"rev":1,"occ":null,"state":"active","flash":false,
 "code":1001,"slug":"maintenance_upgrade","cat":"maintenance","sev":"warning",
 "start_ms":1794990000000,"end_ms":1794990300000,"params":{"minutes":"5"},
 "texts":{"zh-CN":"系统维护升级中，预计 5 分钟后恢复。","en":"System maintenance and upgrade in progress; expected back in about 5 minutes."}}
```

| Field | Type | Meaning |
|---|---|---|
| `v` | int | Format version (1); for a higher one read only `texts`, `sev`, `start_ms`, `end_ms` |
| `id` | u64 | Number of the announcement |
| `rev` | u32 | Revision: 1 at creation, one more for an end |
| `occ` | string or null | Local date (`YYYY-MM-DD`, Asia/Shanghai) of one day of a daily announcement; `null` for a one-time one |
| `state` | `active`, `ended` | `ended`: ended early (a tombstone) |
| `flash` | bool | Instant: shown once, never sent again |
| `code`, `slug` | u16, string | Code (shown `A1001`) and its slug: `maintenance_upgrade`, `maintenance_restart`, `maintenance_scheduled`, `maintenance_done`, `maintenance_extended`, `service_degraded`, `service_recovered`, `market_data_delayed`, `market_data_recovered`, `market_holiday`, `risk_policy_changed`, `app_release_available`, `custom` |
| `cat` | string | `maintenance`, `service`, `market`, `trading`, `release`, `general` |
| `sev` | string | `info`, `warning`, `critical` |
| `start_ms`, `end_ms` | i64 or null | Its window; `end_ms` is `null` for an instant one; a tombstone keeps the original values |
| `params` | object | Parameters as given (strings) |
| `texts` | object | Rendered texts by language tag (`zh-CN`, `en`), at least one; zh-CN holds only ASCII and GB2312 characters, en only printable ASCII; at most 300 characters and 3 lines each |

Unknown members are ignored.

**When it arrives**

| Kind | Sessions online | A session that logs in later |
|---|---|---|
| Instant (`flash: true`) | Once, at its start | Never |
| Lasting | When its window opens | Right after the login response, before any answer to an upstream message, while `end_ms` is ahead |
| Ended early | The tombstone (same `id` and `occ`, `rev` one higher, `state: "ended"`), when it ends | The tombstone, right after the login response, until the original `end_ms` |

An announcement whose window is over sends nothing: a client drops it at `end_ms`. A reconnect gets everything that
still lasts again.

**What a client does**, keyed by `(id, occ)`:

| Received | Held | Do |
|---|---|---|
| `active` | nothing, or a lower `rev` | show it |
| `active` | the same `rev` | nothing (a repeat after a reconnect) |
| `ended` | `active`, lower `rev` | take it down |
| `ended` | nothing | nothing (it ended before this client saw it) |

A client lists every announcement with its full text, and shows `warning` and `critical` ones prominently (a banner)
until they end; a maintenance notice (`cat: "maintenance"`) still lasting explains a disconnection. A client that does
not know kind 8 lists it as a plain notification (and, at each login, the tombstones still lasting); it is never
refused or disconnected. The Rust SDK reads it with
`kunlun_client::announcement` (`Announcement::text(lang)` falls back to the other language, then the slug).

### 7.14 Fill History

```text
Client                    gateway                                 kunlun-data
  │ FillsRequest ─────────►│ account = session's, checks, limits ─K23 [0x11] cna_fills────►│ reads position_fill
  │◄── FillsResponse ──────│◄──────────── one page ─────────────────────────────────────────│ (kunlun-position's fills)
  │ FillsRequest (cursor = next_cursor) ... until has_more = 0
```

Served by the gateway with `[fills]` enabled; otherwise `FillsRequest` is answered with `Reject 4004` (by the gateway
with `[market]` on, else by dispatch).

- **Whose fills.** Only the session account's: a request naming another account is rejected with `2206` before
  anything is read, and the gateway passes the logged-in account to kunlun-data.
- **What.** The A-share fills of `symbol` with `from_us <= transact_us < to_us`, oldest first, as kunlun-position
  booked them from the execution reports (kunlun-data's `position_fill`, the account's whole history). A fill of the
  last seconds may not be in it yet: a client that also reads the `ExecReport`s tells the two apart by `exec_id`.
- **Pages.** Keyset paging driven by the client: the next page is asked with the page's `next_cursor` while
  `has_more = 1`; nothing is kept between pages. `limit` fills (`0`: 1,000), at most 2,000 and the gateway's byte budget
  `[fills] max_page_bytes` (48 KiB; a fill takes about 55 bytes), at least one.
- **Limits per connection**: at most `[fills] max_inflight_per_session` (1) page open and `[fills] max_pages_per_sec`
  (5) pages per second; a request over either is answered with an empty page `rate_limited`, to be asked again a little
  later.

The Rust SDK reads it with `Client::fills_page` (`FillsRequest`) and `Client::fills_all` (a whole range, `rate_limited`
pages asked again). The trading App draws every fill of the chart's symbol as an arrow on its bar (a red one up below
the price for a buy, a blue one down above it for a sell) and reads the history as far back as the chart has bars,
one reading per symbol and range; against a server without it (`4004`) it shows the fills of the reports only.

---

## 8. Flow Control and Connection Management

### 8.1 Order-Entry Rate Limit

- A token bucket per **account**, shared by all sessions; more connections do not increase the limit.
- Counted: `NewOrder`, `Cancel`, `Replace`, `TargetSet`, all from the same bucket. Excluded: `Query`, `Heartbeat`, and
  market-data requests, which the gateway limits per connection (§7.7, §7.8, §7.12).
- Rate: dispatch `[rate_limit] default_per_sec` (default 50); 0 is unlimited. `[rate_limit] burst` is bucket capacity, or the per-second rate when zero.
- Exceeding it returns `Reject{code=6001, ref_msg_type, client_ref}` without forwarding.

### 8.2 Slow Consumers

- Each session downstream queue has `[limits] session_queue_capacity` frames (default 4096). If it remains full through `slow_consumer_grace_ms` (default 1500 ms), dispatch closes the session without flushing its remainder.
- One slow session does not affect other sessions for the same or other accounts.
- Reconnect and recover according to §7.5.

### 8.3 Heartbeat and Idle Timeout

- Clients initiate heartbeat; upstream `Heartbeat` receives downstream `Heartbeat` with server time. The server does not send unsolicited heartbeats.
- Send every 15 seconds while idle, as `kunlun-cli` does, and use responses to assess liveness.
- dispatch `[limits] idle_timeout_ms` defaults to 0 (disabled). When positive, disconnect after no upstream frame for that duration after login.

### 8.4 Format Errors

| Condition                                                     | Handling                                                |
|---------------------------------------------------------------|---------------------------------------------------------|
| Frame `len` is 0 or above 65536                               | Disconnect                                              |
| Undefined or downstream `msg_type`                            | `Reject{code=4004, ref_msg_type=received value}`        |
| Invalid payload field, insufficient length, or trailing bytes | `Reject{code=4005}`; invalid account format uses `5001` |

- Format-error `Reject` uses `client_ref = 0`, because the frame is refused while it is parsed. This includes a `NewOrder`, `Cancel`, or `Replace` with `client_ref = 0` and a `Cancel` or `Replace` with `order_id = 0`.
- Disconnect after `[limits] max_protocol_errors` consecutive malformed frames (default 32); any successfully processed frame resets the count.

### 8.5 Server State

- When account is disconnected or has not completed the K4 Hello handshake, orders and queries receive `Reject{code=6003, text="account temporarily unavailable"}` without dispatch buffering. A dispatch and an account of different K4 protocol versions never complete the handshake ([internal §4.3](internal.md#43-rules)).
- Before shutdown, dispatch sends `Notification{kind=5 ServiceShutdown}` to every session, then closes connections.
- A planned maintenance is announced first: `Notification{kind=8}` with a maintenance notice (§7.13) a few seconds
  before the services stop; it ends (a tombstone at the next login) once they are back.

---

## 9. Error Codes

Client-visible `RejectCode` values are summarized below; see [`../error-codes.md`](../error-codes.md) for full details. FIX Tag 58 also begins `K{code} {slug}`, such as `K5002 unknown_market`.

| Code | slug                        | Appears In                                 | Description                                                           |
|------|-----------------------------|--------------------------------------------|-----------------------------------------------------------------------|
| 2200 | `login_failed`              | `LoginResponse`                            | Unknown account, wrong/missing password hash, or `kind != 1` (§6.3)   |
| 2201 | `account_disabled`          | `LoginResponse`, `OrderStatus`             | Account suspended or closed                                           |
| 2202 | `market_not_permitted`      | `OrderStatus`                              | Account lacks market entitlement                                      |
| 2205 | `not_logged_in`             | `Reject`                                   | Market-data request before the login was accepted (§7.7)              |
| 2206 | `session_account_mismatch`  | `Reject`                                   | Message account differs from session account                          |
| 4004 | `unsupported_message`       | `Reject`, `QueryResponse.status`           | Undefined `msg_type`; a position query (kinds 5–9) or `TargetSet` on a server without the position service; query kind 8 or `TargetSet` on a server that keeps no targets; query kind 10 on a server without risk control; query kind 11 on a server whose account service applies no directory views or has applied no `trading` view yet; a market-data request the gateway does not serve (or sent over DMA), including `InstrumentsRequest` on a server without the instrument master |
| 4005 | `invalid_field`             | `Reject`, `LoginResponse`                  | Invalid field format or range, including `client_ref` or `order_id` 0 |
| 5001 | `invalid_account`           | `Reject`, `OrderStatus`                    | Invalid or unknown account                                            |
| 5002 | `unknown_market`            | `OrderStatus`, FIX `58`                    | Market cannot be resolved                                             |
| 5003 | `unknown_symbol`            | `OrderStatus`, FIX `58`                    | Unknown or disabled instrument                                        |
| 5004 | `invalid_quantity`          | `OrderStatus`, `Reject`, FIX `58`          | Invalid or excessive quantity                                         |
| 5005 | `invalid_price`             | `OrderStatus`, `Reject`, FIX `58`          | Invalid price, including priced market order                          |
| 5006 | `order_not_found`           | `Reject`, `QueryResponse.status`, FIX `58` | Original order not found (no such `order_id` in the account, or not an order of the current trading day for `OrderPnls`) |
| 5007 | `duplicate_client_order_id` | —                                          | Reserved (duplicate client order ID); not produced                    |
| 5008 | `replace_not_supported`     | `Reject`, FIX `58`                         | Market does not support replacement                                   |
| 5009 | `market_halted`             | `OrderStatus`, `Reject`                    | Market has halted order intake                                        |
| 5010 | `risk_rejected`             | `OrderStatus`                              | Risk-control rejection without a more specific code (for example an FX symbol whose quote currency cannot be told: `risk: no_pool …`) |
| 5012 | `order_already_closed`      | `Reject`, FIX `58`                         | Original order is terminal                                            |
| 5013 | `target_conflict`           | `QueryResponse.status`                     | `TargetSet` based on a version other than the target's current one; the answer carries the current row (§7.9) |
| 5014 | `target_rejected`           | `QueryResponse.status`                     | `TargetSet` beyond the server's rules: not an A-share symbol, amount above the limit, or too many active targets on the target day (§4.10) |
| 5015 | `risk_day_limit`            | `OrderStatus`, `Reject`                    | The order's use would take its currency's limit pool above the day's limit (§7.10) |
| 5016 | `risk_above_upper`          | `OrderStatus`, `Reject`                    | A buy would take the position, with the working buys, above the upper inventory level |
| 5017 | `risk_below_lower`          | `OrderStatus`, `Reject`                    | A sell would take the position, with the working sells, below the lower inventory level |
| 5018 | `risk_not_sellable`         | `OrderStatus`                              | A sell above what the market lets the account sell now (A-shares T+1) |
| 5019 | `risk_market_order`         | `OrderStatus`                              | A market order the market's risk rules do not take (A-shares: market buys; FX: every market order) |
| 6000 | `service_not_ready`         | `OrderStatus`, `Reject`, `LoginResponse`, `QueryResponse.status` | Service not ready (the position service busy for a position query, or unable to write a target change to disk; the risk engine waiting for the risk day's baseline or failed, `risk engine not ready: …`, `risk engine error: …`) |
| 6001 | `rate_limited`              | `Reject`, `QueryResponse.status`           | Order rate exceeded (`TargetSet` included); too many position requests pending; market-data request rate of the connection exceeded |
| 6003 | `downstream_unavailable`    | `Reject`, `OrderStatus`, `LoginResponse`, `QueryResponse.status` | Downstream unavailable (for a position query or `TargetSet`: the position service) |
| 6005 | `forward_dropped`           | `OrderStatus`, `Reject`                    | Order dropped during forwarding or rejected downstream                |
| 9000 | `internal_error`            | Any                                        | Internal error                                                        |

Codes absent from the client wire are `5007 duplicate_client_order_id` (reserved: ClOrdIDs are assigned by account and unique within the trading day), `5011 replace_field_conflict` (wire format enforces exactly one change), and `6002 too_many_connections` (over-limit connections are silently rejected). Treat unknown codes as generic errors.

Manager connections (§11) answer with the manager protocol's error JSON and its codes (2300–2302, 4100–4106,
5100–5104, 6100–6103, 9200–9204, and some of the codes above): [error codes §10](../error-codes.md#10-manager-protocol-errors-managererrorcode).

---

## 10. Examples

All hexadecimal examples follow the `kunlun_common::wire::client` encoders. Shared parameters:

- Account `A0010000001` (`41 30 30 31 30 30 30 30 30 30 31`).
- Order `order_id = 1001` with the ClOrdID `NYEZLtQ2koXb`. ClOrdID values in the examples are illustrative: real
  tokens depend on the deployment's `KUNLUN_CLORDID_KEY` and the trading day (§3.2).
- Password `example-pw`: an illustration value for these examples only. Real password hashes are generated
  per deployment with `kunlun-secret` and kept in `.env` (see [configuration.md §9.3](../configuration.md#93-generating-password-hashes)).

### 10.1 `Login` (Password)

```text
00 00 00 19 01 01 41 30 30 31 30 30 30 30 30 30
31 00 0A 65 78 61 6D 70 6C 65 2D 70 77
```

(29 bytes)

```text
00 00 00 19                          len = 25
01                                   msg_type = Login
01                                   kind = 1 (password)
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 0A                                password_len = 10
65 78 61 6D 70 6C 65 2D 70 77        password = "example-pw"
```

### 10.2 `NewOrder`: Buy 100000 EURUSD at Limit 1.08345

`client_ref = 1`, `market = 1` (FX), `tif = 0` (DAY).

```text
00 00 00 2C 10 41 30 30 31 30 30 30 30 30 30 31
00 00 00 01 01 06 45 55 52 55 53 44 01 02 00 00
00 00 00 00 01 A7 39 05 00 00 00 00 00 01 86 A0
```

(48 bytes)

```text
00 00 00 2C                          len = 44
10                                   msg_type = NewOrder
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 01                          client_ref = 1
01                                   market = 1(FX)
06 45 55 52 55 53 44                 symbol = "EURUSD"
01                                   side = 1 (buy)
02                                   ord_type = 2 (limit)
00                                   tif = 0(DAY)
00 00 00 00 00 01 A7 39 05           price = (108345, 5) = 1.08345
00 00 00 00 00 01 86 A0              qty = 100000
```

### 10.3 `Cancel`

Cancel the order `order_id = 1001`, with `client_ref = 2`:

```text
00 00 00 18 11 41 30 30 31 30 30 30 30 30 30 31
00 00 00 02 00 00 00 00 00 00 03 E9
```

(28 bytes)

```text
00 00 00 18                          len = 24
11                                   msg_type = Cancel
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 02                          client_ref = 2
00 00 00 00 00 00 03 E9              order_id = 1001
```

### 10.4 `Replace`

Price replacement: `order_id = 1001`, new price 1.08350, `client_ref = 3`:

```text
00 00 00 22 12 41 30 30 31 30 30 30 30 30 30 31
00 00 00 03 00 00 00 00 00 00 03 E9 01 00 00 00
00 00 01 A7 3E 05
```

(38 bytes)

Quantity replacement: `order_id = 1001`, new total quantity 50000, `client_ref = 4`:

```text
00 00 00 21 12 41 30 30 31 30 30 30 30 30 30 31
00 00 00 04 00 00 00 00 00 00 03 E9 02 00 00 00
00 00 00 C3 50
```

(37 bytes)

### 10.5 `Query`

`Orders`，`request_id = 7`：

```text
00 00 00 19 13 41 30 30 31 30 30 30 30 30 30 31
00 00 00 07 01 00 00 00 00 00 00 00 00
```

(29 bytes)

`RepliesSinceSeq(1000)`，`request_id = 8`：

```text
00 00 00 19 13 41 30 30 31 30 30 30 30 30 30 31
00 00 00 08 03 00 00 00 00 00 00 03 E8
```

(29 bytes)

`AccountPnl`，`request_id = 10`：

```text
00 00 00 19 13 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0A 06 00 00 00 00 00 00 00 00
```

(29 bytes)

### 10.6 `Heartbeat` (Upstream, `ts_ms = 1700000000000`)

```text
00 00 00 09 7F 00 00 01 8B CF E5 68 00
```

(13 bytes)

### 10.7 `LoginResponse`

Success with `session_id = 0x006553F100000001` (`(1700000000 << 24) + 1`), `server_time_ms = 1700000000123`, and `text = login successful`:

```text
00 00 00 31 81 01 00 00 41 30 30 31 30 30 30 30
30 30 31 00 65 53 F1 00 00 00 01 00 00 01 8B CF
E5 68 7B 00 10 6C 6F 67 69 6E 20 73 75 63 63 65
73 73 66 75 6C
```

(53 bytes)

Failure with `reject_code = 2200` and `text = login failed`:

```text
00 00 00 2D 81 00 08 98 41 30 30 31 30 30 30 30
30 30 31 00 00 00 00 00 00 00 00 00 00 01 8B CF
E5 68 7B 00 0C 6C 6F 67 69 6E 20 66 61 69 6C 65
64
```

(49 bytes)

### 10.8 `OrderStatus`(Accepted)

Answer to the `NewOrder` of §10.2: `order_id = 1001`, `client_order_id = NYEZLtQ2koXb`, `client_ref = 1`, `ord_status = '0'`, `ts_us = 1700000000456789`, `text = accepted`：

```text
00 00 00 3A 91 41 30 30 31 30 30 30 30 30 30 31
00 00 00 00 00 00 03 E9 0C 4E 59 45 5A 4C 74 51
32 6B 6F 58 62 00 00 00 01 30 00 00 00 06 0A 24
18 25 38 55 00 08 61 63 63 65 70 74 65 64
```

(62 bytes)

```text
00 00 00 3A                          len = 58
91                                   msg_type = OrderStatus
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 00 00 00 03 E9              order_id = 1001
0C                                   cl_len = 12
4E 59 45 5A 4C 74 51 32 6B 6F 58 62  client_order_id = "NYEZLtQ2koXb"
00 00 00 01                          client_ref = 1
30                                   ord_status = '0' (New)
00 00                                reject_code = 0
00 06 0A 24 18 25 38 55              ts_us = 1700000000456789
00 08 61 63 63 65 70 74 65 64        text = "accepted"
```

Rejected at the account gate before an ID was assigned (`client_ref = 5`, `order_id = 0`, empty `client_order_id`, `reject_code = 5009`, `text = market fx halted`):

```text
00 00 00 36 91 41 30 30 31 30 30 30 30 30 30 31
00 00 00 00 00 00 00 00 00 00 00 00 05 38 13 91
00 06 0A 24 18 25 38 55 00 10 6D 61 72 6B 65 74
20 66 78 20 68 61 6C 74 65 64
```

(58 bytes)

### 10.9 `Reject`(Rate Limited)

`code = 6001`, `ref_msg_type = 0x10`, `client_ref = 6`, `text = rate limited`：

```text
00 00 00 16 93 17 71 10 00 00 00 06 00 0C 72 61
74 65 20 6C 69 6D 69 74 65 64
```

(26 bytes)

### 10.10 `ExecReport`

`reply_seq = 1`, account `A0010000001`, FIX order acknowledgment with `150=0`. First 24 frame bytes:

```text
00 00 01 10 90 00 00 00 00 00 00 00 01 41 30 30
31 30 30 30 30 30 30 31
```

(24 bytes)

```text
00 00 01 10                          len = 272(1 + 19 + FIX 252 bytes)
90                                   msg_type = ExecReport
00 00 00 00 00 00 00 01              reply_seq = 1
41 30 30 31                          fund = "A001"
30 30 30 30 30 30 31                 account = "0000001"
38 3D 46 49 58 2E 34 2E 34 01 …      FIX (252 bytes, to frame end)
```

The complete frame is 276 bytes. FIX content (`|` represents SOH `0x01`):

```text
8=FIX.4.4|9=229|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=1|52=20231114-22:13:20.460|57=A001|1=0000001|37=1001|11=NYEZLtQ2koXb|17=F202311140000000001|150=0|39=0|55=EURUSD|54=1|38=100000|40=2|44=1.08345|59=0|14=0|151=100000|6=0|60=20231114-22:13:20.456|10=072|
```

This FIX follows `kunlun_common::fix_protocol::dialect::encode_exec_report`; Tag 11 is the order's `N` ClOrdID, and its deduplication key is `(49, 56, 34) = (KUNLUN-FX, KUNLUN-ORD, 1)`.

### 10.11 `QueryResponse`

One `Orders` record (`request_id = 7`, final chunk): the order of §10.8 before any fill, so `avg_px` is absent:

```text
00 00 00 61 92 00 00 00 07 01 01 00 00 00 00 00
01 00 00 00 00 00 00 03 E9 0C 4E 59 45 5A 4C 74
51 32 6B 6F 58 62 01 06 45 55 52 55 53 44 01 02
00 00 00 00 00 00 01 A7 39 05 00 00 00 00 00 01
86 A0 00 00 00 00 00 00 00 00 00 00 00 00 00 01
86 A0 30 00 06 0A 24 18 25 38 55 00 00 00 00 00
00 00 00 00 00
```

(101 bytes)

The same order after a fill of 40000 at 1.08340 (`cum_qty = 40000`, `leaves_qty = 60000`, `ord_status = '1'`,
`updated_us = 1700000000556789`):

```text
00 00 00 61 92 00 00 00 07 01 01 00 00 00 00 00
01 00 00 00 00 00 00 03 E9 0C 4E 59 45 5A 4C 74
51 32 6B 6F 58 62 01 06 45 55 52 55 53 44 01 02
00 00 00 00 00 00 01 A7 39 05 00 00 00 00 00 01
86 A0 00 00 00 00 00 00 9C 40 00 00 00 00 00 00
EA 60 31 00 06 0A 24 18 26 BE F5 01 00 00 00 00
00 01 A7 34 05
```

(101 bytes; the last ten bytes are `avg_px`: present, `(108340, 5)` = 1.08340)

Missing `Order` (`request_id = 9`, `status = 5006`, empty content):

```text
00 00 00 0D 92 00 00 00 09 00 01 13 8E 00 00 00
00
```

(17 bytes)

`AccountPnl` while the position service is unavailable (`request_id = 10`, `status = 6003`, empty content):

```text
00 00 00 0D 92 00 00 00 0A 00 01 17 73 00 00 00
00
```

(17 bytes)

One `Replies` record (`request_id = 8`; abbreviated `fix` contains only the 10-byte `8=FIX.4.4<SOH>`):

```text
00 00 00 2B 92 00 00 00 08 02 01 00 00 00 00 00
01 00 00 00 00 00 00 03 E9 00 06 0A 24 18 25 45
5B 00 00 00 0A 38 3D 46 49 58 2E 34 2E 34 01
```

(47 bytes)

### 10.12 `Notification`(FX Order Halt)

```text
00 00 00 0E 94 00 02 01 00 00 01 8B CF E5 68 00
00 00
```

(18 bytes)

### 10.13 `Heartbeat` (Downstream, `ts_ms = 1700000000123`)

```text
00 00 00 09 7F 00 00 01 8B CF E5 68 7B
```

(13 bytes)

### 10.14 `MarketSubscribe`

Subscribe `600519` (China A-shares), `request_id = 11`, no flags:

```text
00 00 00 1B 20 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0B 00 00 01 02 06 36 30 30 35 31 39
```

(31 bytes)

```text
00 00 00 1B                          len = 27
20                                   msg_type = MarketSubscribe
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 0B                          request_id = 11
00                                   flags = 0
00 01                                count = 1
02 06 36 30 30 35 31 39              item = (2, "600519")
```

### 10.15 `SubscribeResponse`

Answer to §10.14: `status = 0`, `active = [(2, "600519")]`, nothing rejected:

```text
00 00 00 13 A0 00 00 00 0B 00 00 00 01 02 06 36
30 30 35 31 39 00 00
```

(23 bytes)

### 10.16 `MarketData`

The complete 10:35 bar (Shanghai time) of `600519` on trading day 20261102: open 1708.00, high 1712.50, low 1707.00,
close 1710.00, volume 151254 shares, previous close 1700.00, fresh until 10:45:30, `state = 1` (open):

```text
00 00 00 57 A1 02 06 36 30 30 35 31 39 01 35 28
EE 01 2C 00 06 5F 41 FE 0C 5D 00 00 00 00 00 00
02 9B 30 02 00 00 00 00 00 02 9C F2 02 00 00 00
00 00 02 9A CC 02 00 00 00 00 00 02 9B F8 02 00
00 00 00 00 02 4E D6 01 01 00 00 00 00 00 02 98
10 02 00 06 5F 42 23 99 66 80 01
```

(91 bytes)

```text
00 00 00 57                          len = 87
A1                                   msg_type = MarketData
02                                   market = 2 (China A-shares)
06 36 30 30 35 31 39                 symbol = "600519"
01 35 28 EE                          trading_day = 20261102
01 2C                                period_s = 300
00 06 5F 41 FE 0C 5D 00              bar_end_us = 1793586900000000 (2026-11-02 02:35 UTC)
00 00 00 00 00 02 9B 30 02           open = (170800, 2) = 1708.00
00 00 00 00 00 02 9C F2 02           high = (171250, 2) = 1712.50
00 00 00 00 00 02 9A CC 02           low = (170700, 2) = 1707.00
00 00 00 00 00 02 9B F8 02           close = (171000, 2) = 1710.00
00 00 00 00 00 02 4E D6              volume = 151254
01                                   final = 1
01                                   has_prev_close = 1
00 00 00 00 00 02 98 10 02           prev_close = (170000, 2) = 1700.00
00 06 5F 42 23 99 66 80              fresh_until_us = 1793587530000000 (02:45:30 UTC)
01                                   state = 1 (open)
```

### 10.17 `BarsRequest`

The complete 5-minute bars of `600519` from 09:30 to 15:00 Shanghai time on 2026-11-02 (01:30–07:00 UTC),
`request_id = 12`, first page, the gateway's default `limit`:

```text
00 00 00 37 22 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0C 02 06 36 30 30 35 31 39 00 00 01 2C
00 06 5F 41 15 97 16 00 00 06 5F 45 B1 C3 1C 00
00 00 00 00 00 00 00 00 00 00 00
```

(59 bytes)

```text
00 00 00 37                          len = 55
22                                   msg_type = BarsRequest
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 0C                          request_id = 12
02                                   market = 2 (China A-shares)
06 36 30 30 35 31 39                 symbol = "600519"
00 00 01 2C                          period_s = 300
00 06 5F 41 15 97 16 00              from_us = 1793583000000000
00 06 5F 45 B1 C3 1C 00              to_us = 1793602800000000
00 00 00 00 00 00 00 00              cursor_us = 0
00 00                                limit = 0
00                                   flags = 0
```

### 10.18 `BarsResponse` (`unavailable`)

Answer to §10.17 while kunlun-data has no readable bar store: `result = 4`, no bars, `next_cursor_us = 0`,
`has_more = 0`:

```text
00 00 00 11 A2 00 00 00 0C 04 00 00 00 00 00 00
00 00 00 00 00
```

(21 bytes)

### 10.19 `MarketNotice` (`quote unavailable`)

The gateway cannot reach kunlun-quote: `market = 0`, `kind = 2` (`source_degraded`), `state = 5`, no symbol,
`until_us = 0`, `text = quote unavailable`:

```text
00 00 00 20 A3 00 02 05 00 00 00 00 00 00 00 00
00 00 11 71 75 6F 74 65 20 75 6E 61 76 61 69 6C
61 62 6C 65
```

(36 bytes)

### 10.20 `TargetSet` and the Target Query

`TargetSet`, `request_id = 12`: buy 600519 for 3,000,000.00 CNY (`amount_minor = 300000000`), `base_rev = 0`, no
note:

```text
00 00 00 27 14 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0C 02 06 36 30 30 35 31 39 01 01 00 00
00 00 11 E1 A3 00 00 00 00 00 00
```

(43 bytes)

```text
00 00 00 27                          len = 39
14                                   msg_type = TargetSet
41 30 30 31 30 30 30 30 30 30 31     full_account = "A0010000001"
00 00 00 0C                          request_id = 12
02                                   market = 2 (China A-shares)
06 36 30 30 35 31 39                 symbol = "600519"
01                                   action = 1 (set)
01                                   side = 1 (buy)
00 00 00 00 11 E1 A3 00              amount_minor = 300000000 (3,000,000.00 CNY)
00 00 00 00                          base_rev = 0
00                                   note_len = 0
```

`TargetSet`, `request_id = 13`: clear the target of 600519 based on version 4, with the note `分三天建仓` (15 bytes of
UTF-8):

```text
00 00 00 36 14 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0D 02 06 36 30 30 35 31 39 02 00 00 00
00 00 00 00 00 00 00 00 00 04 0F E5 88 86 E4 B8
89 E5 A4 A9 E5 BB BA E4 BB 93
```

(58 bytes: `action = 2`, `side = 0`, `amount_minor = 0`, `base_rev = 4`, `note_len = 15`)

`Query` kind 8 `Targets`, `request_id = 13`, and kind 9 `AccountCash`, `request_id = 14`:

```text
00 00 00 19 13 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0D 08 00 00 00 00 00 00 00 00
```

```text
00 00 00 19 13 41 30 30 31 30 30 30 30 30 30 31
00 00 00 0E 09 00 00 00 00 00 00 00 00
```

(29 bytes each)

The answer to the first `TargetSet` (`request_id = 12`, `status = 0`): one row, the buy target of 3,000,000 for
20261106 at version 1, set by the client of session 7340032000001; the day's totals so far are 1,000 shares bought for
1,705,000 and 200 sold for 342,400, a progress of (1,705,000 − 342,400) ÷ 3,000,000 = 45.42%:

```text
00 00 00 89 92 00 00 00 0C 06 01 00 00 00 00 00
01 0A 02 06 36 30 30 35 31 39 43 4E 59 01 35 28
F2 01 00 00 00 00 00 00 00 00 00 6A 94 D7 4F 43
00 00 00 00 00 01 00 06 5F 91 E7 13 E0 00 00 00
06 AC FC 00 00 01 01 00 00 00 00 00 00 00 00 00
00 00 00 00 00 00 00 00 01 35 28 F2 00 00 00 00
00 00 03 E8 00 00 00 00 00 00 00 00 00 3C 92 E2
79 6B A0 00 00 00 00 00 00 00 00 C8 00 00 00 00
00 00 00 00 00 0C 2A 1C 1F B6 00 00 00
```

(141 bytes)

```text
00 00 00 89                          len = 137
92                                   msg_type = QueryResponse
00 00 00 0C                          request_id = 12
06 01 00 00                          body_kind = 6 (targets), is_last = 1, status = 0
00 00 00 01 0A                       count = 1, amount_scale = 10
02 06 36 30 30 35 31 39              market = 2, symbol = "600519"
43 4E 59 01 35 28 F2                 ccy = "CNY", trading_day = 20261106 (the target day)
01                                   side = 1 (buy)
00 00 00 00 00 00 00 00              amount = 3000000 (i128 at scale 10)
00 6A 94 D7 4F 43 00 00
00 00 00 01                          rev = 1
00 06 5F 91 E7 13 E0 00              set_us = 1793930112000000
00 00 06 AC FC 00 00 01              set_session_id = 7340032000001
01 00                                source = 1 (client), prev_side = 0 (none)
00 × 16                              prev_amount = 0
01 35 28 F2                          legs_day = 20261106
00 00 00 00 00 00 03 E8              day_buy_qty = 1000
00 00 00 00 00 00 00 00              day_buy_amt = 1705000
00 3C 92 E2 79 6B A0 00
00 00 00 00 00 00 00 C8              day_sell_qty = 200
00 00 00 00 00 00 00 00              day_sell_amt = 342400
00 0C 2A 1C 1F B6 00 00
00                                   note_len = 0
```

These five frames are pinned by the test `target_message_layouts_are_pinned` in `kunlun_common::wire::client`.

### 10.21 `InstrumentsRequest` and `InstrumentsResponse`

The head of the newest ready A-share day's master, `request_id = 7`, `trading_day = 0`, `rev = 0`, no cursor, the
server's `limit`:

```text
00 00 00 1C 23 41 30 30 31 30 30 30 30 30 30 31
00 00 00 07 02 00 00 00 00 00 00 00 00 00 00 00
```

(32 bytes)

The answer's first page with one row: `result = 0`, day 2026-11-12, `rev = 2`, `phase = 2` (confirmed), 5310 rows,
`latest_day` 2026-11-12 `ready`, published 09:20 Shanghai time, `px_scale = 2`, the row of `000001` 平安银行, more rows
follow:

```text
00 00 00 85 A4 00 00 00 07 00 02 01 35 28 F8 00
00 00 02 02 00 00 14 BE 01 35 28 F8 02 00 06 60
0A 1C 3D 90 00 02 00 01 00 57 06 30 30 30 30 30
31 02 03 01 00 00 02 0A 0C E5 B9 B3 E5 AE 89 E9
93 B6 E8 A1 8C 00 00 00 00 00 00 04 93 00 00 00
00 00 00 05 08 00 00 00 00 00 00 04 1E 00 00 00
64 00 00 00 64 01 2F CF 03 17 E9 93 B6 E8 A1 8C
C2 B7 E8 82 A1 E4 BB BD E5 88 B6 E9 93 B6 E8 A1
8C 06 30 30 30 30 30 31 01
```

(137 bytes)

```text
00 00 00 85                          len = 133
A4                                   msg_type = InstrumentsResponse
00 00 00 07                          request_id = 7
00                                   result = 0 (ok)
02                                   market = 2 (China A-shares)
01 35 28 F8                          trading_day = 20261112
00 00 00 02                          rev = 2
02                                   phase = 2 (confirmed)
00 00 14 BE                          total = 5310
01 35 28 F8                          latest_day = 20261112
02                                   latest_status = 2 (ready)
00 06 60 0A 1C 3D 90 00              published_us = 1794446400000000
02                                   px_scale = 2
00 01                                count = 1
00 57                                row_len = 87
06 30 30 30 30 30 31                 symbol = "000001"
02 03 01                             exchange = 2 (SZSE), board = 3 (SZSE main board), status = 1 (normal)
00 00                                flags = 0
02 0A                                limit_source = 2 (source), limit_pct = 10
0C E5 B9 B3 E5 AE 89 E9 93 B6 E8 A1  name = "平安银行"
8C
00 00 00 00 00 00 04 93              prev_close_m = 1171 (11.71)
00 00 00 00 00 00 05 08              limit_up_m = 1288 (12.88)
00 00 00 00 00 00 04 1E              limit_down_m = 1054 (10.54)
00 00 00 64 00 00 00 64              min_qty = 100, qty_step = 100
01 2F CF 03                          list_date = 19910403
17 E9 93 B6 E8 A1 8C C2 B7 E8 82 A1  industry = "银行·股份制银行"
E4 BB BD E5 88 B6 E9 93 B6 E8 A1 8C
06 30 30 30 30 30 31                 next_cursor = "000001"
01                                   flags = 1 (has_more)
```

The next page asks for the same day and revision after that code (`request_id = 8`):

```text
00 00 00 22 23 41 30 30 31 30 30 30 30 30 30 31
00 00 00 08 02 01 35 28 F8 00 00 00 02 06 30 30
30 30 30 31 00 00
```

(38 bytes)

---

## 11. Manager Protocol

kunlun-manager-app and `kunlun-cli manager` (both through the `kunlun-manager-client` library, `sdk/manager/rust`)
manage users, funds, accounts, fund banks and transfers, the accounts' risk settings, the funds' tasks, publish the daily directory, and
read the ledger, the audit trail, and fund PnL. They speak the manager protocol: Client Frame v1 (§2) with small binary headers that carry
UTF-8 JSON. The server is kunlun-system's manager listener (K24, `[manager] bind`, default `0.0.0.0:7778`), which
authorizes every request and writes every change through kunlun-data. Frames: `kunlun_common::wire::manager`; JSON:
`kunlun_common::manager`.

### 11.1 Connection

```text
kunlun-manager-app ──TLS──► gateway :8888 ──K24: RelayHeader + relay──► kunlun-system :7778
kunlun-cli manager --direct ──────────── TCP from loopback ────────────► kunlun-system :7778
```

- The gateway decides per connection by the first frame: `0x01 Login` goes to dispatch (K2), `0x02 ManagerLogin` to
  kunlun-system (K24). TLS, the blocklist, the connection limits, and the handshake deadline are the same for both.
- For a manager connection the gateway connects to its `[manager] system_addr`, writes the 32-byte RelayHeader (the
  client's address and accept time, [internal §3.1](internal.md#31-relayheader)) and the login frame, then relays
  in both directions. It checks the client's frames for length (a second `0x02` closes the connection as a protocol
  violation) and copies kunlun-system's bytes unchanged.
- When kunlun-system cannot be reached, or the gateway's `[manager] enabled = false`, the gateway answers
  `ManagerLoginResponse` with status 6003 (`reason` `system_unavailable` or `not_served`; retriable) and closes. This
  does not count as a failure of the source address.
- kunlun-system accepts relayed connections only from `[manager] allowed_peers` (the gateway hosts) and connections
  without a RelayHeader only from a loopback address (tools on its own host). It serves at most
  `[manager] max_connections` (64) connections.
- A manager connection carries only the types of §11.2. A frame kunlun-system cannot decode (length, type, a second
  `ManagerLogin`) closes the connection.

### 11.2 Messages

| Direction | `msg_type` | Message | Payload |
|---|---|---|---|
| Upstream | `0x02` | `ManagerLogin` | `[JSON LoginRequest]`; the first frame only |
| Upstream | `0x30` | `ManagerRequest` | `[u32 request_id][JSON Call]` |
| Both | `0x7F` | `Heartbeat` | `[u64 ts_ms]` (§4.6, §5.7) |
| Downstream | `0x82` | `ManagerLoginResponse` | `[u16 status][JSON Reply<LoginResult>]` |
| Downstream | `0xB0` | `ManagerResponse` | `[u32 request_id][u16 status][u8 is_last][JSON chunk]` |
| Downstream | `0xB1` | `ManagerEvent` | `[JSON Event]` |

`ManagerRequest` (`0x30`):

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 4 | `u32` | `request_id` | Correlation number on this connection, chosen by the client; not 0 |
| 4 | rest | UTF-8 | JSON | One `Call` (§11.4), at most 65531 bytes (`MAX_REQUEST_JSON`) |

`ManagerResponse` (`0xB0`):

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 4 | `u32` | `request_id` | The request this frame answers |
| 4 | 2 | `u16` | `status` | 0 on success, otherwise the catalog code that `error.code` repeats |
| 6 | 1 | `u8` | `is_last` | 1 on the last frame of the answer, else 0 |
| 7 | rest | bytes | JSON chunk | Part of the answer's `Reply` JSON, at most 65528 bytes (`MAX_RESPONSE_CHUNK`) |

`ManagerLoginResponse` (`0x82`) is `[u16 status][JSON Reply<LoginResult>]`; `ManagerLogin` and `ManagerEvent` are JSON
only. Logins, requests, and events always fit in one frame.

- **Two request ids.** The `u32 request_id` of the frame only pairs a request with its answer frames on one connection.
  The JSON `request_id` of a write (§11.4) is the idempotency key: it survives retries, reconnects, and restarts of
  either side.
- **Multi-frame answers.** An answer longer than one frame is cut into chunks sent in order under the same
  `request_id` and `status`, the last with `is_last = 1` (`split_response`); the answer is the concatenation of the
  chunks' bytes, decoded as UTF-8 only once complete (a chunk may end inside a character). Frames of different
  answers may interleave; assemble by `request_id` (`ResponseAssembler`, which caps one answer at 16 MiB by
  default). Most answers fit in one frame.

### 11.3 Login

`ManagerLogin` must be the first frame and arrive within `[manager] handshake_timeout_ms` (10 seconds) of the accept:

```json
{ "kind": "password", "username": "mgr01", "password": "…", "protocol_version": 1, "client_version": "0.0.1" }
{ "kind": "resume", "token": "<resume_token of an earlier session>", "protocol_version": 1 }
```

| Field | Rule |
|---|---|
| `kind` | `password` (with `username`, `password`) or `resume` (with `token`) |
| `protocol_version` | The client's manager protocol version, 1 (`MANAGER_PROTOCOL_VERSION`); 0 is refused with 4005 |
| `client_version` | Optional; written to the audit trail |

Success is `ManagerLoginResponse` with status 0:

```json
{ "result": {
    "session": { "session_id": 17, "user": { "id": 2, "username": "mgr01", "role": "manager", "funds": ["B001"], … },
                 "server_time_us": 1762308000000000, "store_mode": "normal", "protocol_version": 1 },
    "resume_token": "<64 hex characters>", "resume_expires_us": 1762308300000000 } }
```

The first `ManagerEvent` after a successful login is the current `store.mode`. A failed login is answered with
`ManagerLoginResponse` and the connection closes:

| Status | `reason` | When |
|---|---|---|
| 2200 | `invalid_credentials` | Unknown username or wrong password (one answer for both) |
| 2200 | `locked` | `[manager] max_failed_logins` (5) failures of one username from one address lock that username for that address for `lockout_ms` (15 minutes), while other addresses still log in; or the address must still wait after `[manager] source_backoff_after` (10) failures of any usernames. `retry_after_ms` is the rest of the lock or wait |
| 2200 | `invalid_token` | A resume token that is unknown, expired, already used, or revoked |
| 2201 | — | The user is disabled (answered only to the right password; a wrong one gets `invalid_credentials`) |
| 2205 | — | The first frame is not `ManagerLogin` |
| 4005 | — | The login JSON does not decode, or `protocol_version` is 0 |
| 6100 | `degraded` | kunlun-system has not loaded its complete state yet; `retry_after_ms` 10000 |
| 6003 | `system_unavailable`, `not_served` | From the gateway (§11.1) |

Resume tokens let a client log in again after a lost connection without keeping the password:

- One token per session (`resume_token`, 64 hex characters); kunlun-system keeps only its SHA-256 and only in memory,
  so a restart of kunlun-system ends every token.
- Valid while the session's connection is open and for `[manager] resume_token_ttl_ms` (5 minutes) after it closed
  (`resume_expires_us`); usable once. A resumed login opens another session with its own token; the old session, if still
  connected, ends with `session.revoked` (`resumed`).
- Revoked by `session.logout`, a password reset, and disabling the user.
- A user whose password was set by an admin (every issued password, one-time ones included) has
  `must_change_password` and can only call `session.info`, `session.change_password`, and `session.logout` (2302
  otherwise). Login failures and locks are kept in memory only.

### 11.4 Requests and Answers

`Call`, the JSON of `ManagerRequest`:

```json
{ "op": "transfer.allocate", "request_id": "r-77",
  "params": { "full_account": "B0010000001", "asset_kind": "cash", "ccy": "CNY", "amount_minor": 50000000, "reason": "monthly" } }
```

| Field | Rule |
|---|---|
| `op` | One of the operations of §11.5; an unknown one is answered 4004 |
| `params` | The operation's parameters; absent or `null` reads as `{}`; unknown fields are ignored; a field that breaks its rule is answered 4005 (2301 for a password, 4100 for a fund code) |
| `request_id` | Idempotency key, 1–36 of `[A-Za-z0-9_-]`; required for writes (4005 without), optional for reads |

`Reply`, the JSON of `ManagerResponse` and `ManagerLoginResponse`, holds exactly one of `result` and `error`:

```json
{ "result": { … } }
{ "result": { … }, "replayed": true }
{ "error": { "code": 5100, "slug": "insufficient_bank_balance", "retriable": false, "reason": null, … } }
```

The error object always carries `code`, `slug`, `retriable`, `reason`, `retry_after_ms`, `request_id`, `in_doubt`,
`since_us`, and `message` ([error codes §10.1](../error-codes.md#101-error-json)).

- **Idempotency.** kunlun-system remembers the answer of every successful write per (user, `request_id`) for
  `[store] idempotency_window_ms` (15 minutes), also across its restarts (from the audit trail). The same `request_id`
  again returns the original `result` with `replayed: true` and changes nothing; with another `op` it is answered 4005.
  A retry after an error, a lost answer, or a reconnect sends the same `request_id` with the same `params`. Refused
  writes are not remembered and are evaluated again. One-time passwords are never stored, so a replay after a restart
  of kunlun-system lacks `temp_password`.
- **Retries.** Writes answered with a retriable code (E6100 while kunlun-data is down, starting, or a write is in
  doubt; E6102) were not applied; `kunlun-manager-client` sends them again with the same `request_id`, waiting
  `max(retry_after_ms, min(1 s × 2^(n−1), 15 s) ± 20 %)` before retry n, for at most 10 minutes, and only over a logged-in
  session (configurable with `KUNLUN_MANAGER_RETRY_MAX_MS`, `_CAP_MS`, `_QUEUE`).
- **Concurrency.** Up to `[manager] max_inflight_per_session` (16) requests of a connection run at once; further
  ones are read when one of them is answered. Answers come in completion order.
- **Pages.** List operations take `cursor` (the previous page's `next_cursor`) and `limit` (default 50, at most 200)
  and answer `{"items": [ … ], "next_cursor": …, "has_more": …}`.
- **Values.** Cash amounts are integers in minor units (`amount_minor`), share quantities integers (`qty`), prices,
  fees, and taxes decimal strings; an asset is `asset_kind` `cash` with `ccy`, or `stock` with `market` and `symbol`;
  times are UTC Unix microseconds (`*_us`). A password left out of `user.create`, `user.reset_password`,
  `account.create`, `account.reset_password`, or a first manager makes kunlun-system return a one-time password once
  in `temp_password`.

### 11.5 Operations

"Fund scope": an admin reaches every fund; a manager only the funds assigned to it (E2300 otherwise, before
anything else is read). Admin-only operations answer E2300 to managers. ✓ marks writes, which need `request_id`.

| Group | Operation | Write | Who |
|---|---|---|---|
| Session | `session.info`, `session.logout` | | The session's user |
| | `session.change_password` | ✓ | The session's user |
| Funds | `fund.list`, `fund.get` | | Fund scope |
| | `fund.create` (with a first manager and an initial bank) | ✓ | Admin |
| | `fund.update` | ✓ | Admin; a manager may change the `name` of its funds (the status stays with the admins) |
| Users | `user.list`, `user.get` | | Admin |
| | `user.create`, `user.update`, `user.reset_password`, `user.assign_fund`, `user.unassign_fund` | ✓ | Admin |
| Accounts | `account.list`, `account.get` | | Fund scope |
| | `account.create`, `account.update`, `account.reset_password`, `account.close` | ✓ | Fund scope |
| | `account.emergency_suspend` | ✓ | Admin |
| Banks | `bank.get` | | Fund scope |
| | `bank.adjust` (fund, defund, zeroing), `bank.reverse` | ✓ | Admin |
| Transfers | `transfer.allocate`, `transfer.recall`, `transfer.cancel` | ✓ | Fund scope |
| | `transfer.list` | | Fund scope |
| Ledger | `ledger.list`, `ledger.get` | | Fund scope (read through kunlun-data) |
| Directory | `directory.status`, `directory.history` | | Any user |
| | `directory.publish` | ✓ | Admin |
| PnL | `pnl.fund`, `pnl.accounts`, `pnl.account_detail`, `pnl.fund_board` | | Fund scope (read from kunlun-position, K27; rows per market and currency) |
| | `pnl.fund_days` | | Fund scope (read through kunlun-data, K12; one fund, market, and currency) |
| | `pnl.account_days` | | Fund scope of the account (read through kunlun-data, K12; one account, market, and currency) |
| Store | `store.status` | | Admin |
| | `store.unblock` | ✓ | Admin |
| Audit | `audit.list` | | Fund scope (rows without a fund: admins only) |
| Calendar | `calendar.status` | | Any user (read from kunlun-quote, K31) |
| Instrument master | `instrument.days`, `instrument.list` | | Any user (read through kunlun-data, K12) |
| Quote subscriptions | `quote.fetch_status` | | Admin (read from kunlun-quote, K31) |
| Risk | `risk.list`, `risk.get` | | Fund scope |
| | `risk.set_limit`, `risk.set_levels`, `risk.reset` | ✓ | Fund scope |
| | `risk.history` | | Fund scope (read through kunlun-data) |
| Tasks | `task.list`, `task.get` | | Fund scope |
| | `task.create`, `task.update`, `task.remove` | ✓ | Fund scope |
| | `task.history` | | Fund scope (read through kunlun-data) |
| Announcements | `announcement.list` | | Any user (kunlun-system's own; read only) |

- Accounts created, account updates, and transfers reach the trading services with the next publication (the daily one,
  or `directory.publish`); a suspension, a password reset, and narrowed markets go out at once with a security
  publication.
- `account.emergency_suspend {full_account, reason}` works while kunlun-data is down: in the store modes
  `data_unavailable`, `data_starting`, and `in_doubt` kunlun-system writes the suspension to its emergency journal,
  pushes an emergency publication to dispatch and account, and answers `{generation, record_uid, pending_persist:
  true}`; the database write follows once kunlun-data is back (`account.emergency` `persisted`). In the other modes it
  is one ordinary write with a security publication (`pending_persist: false`).
- `account.close` asks kunlun-position whether the account still holds positions or cash (E4005 `account_not_empty`,
  or E6102 while kunlun-position does not answer).
- `transfer.allocate` and `transfer.recall` of shares (`asset_kind` `stock`, a zeroing recall included) take
  `cost_basis`: the price per share in the trading currency, without fee or tax, at which the shares move, a decimal
  string above 0 with at most four decimal places (`"1688"`, `"12.3456"`). It is required for shares and refused for
  cash: E4005 with `reason` `cost_basis_required`, `cost_basis_not_allowed`, or `cost_basis_invalid`, and nothing is
  written. The account opens the allocated shares at the basis and closes the recalled ones at it; the bank's
  difference is its transfer PnL ([architecture §4.10](../architecture.md#410-manager-functions-kunlun-system)):

  ```json
  { "op": "transfer.allocate", "request_id": "r-78",
    "params": { "full_account": "B0010000001", "asset_kind": "stock", "market": "cna", "symbol": "600519",
                "qty": 1000, "cost_basis": "12", "reason": "seed" } }
  ```

  The transfer's rows carry it back. `txn.basis_px` (in `transfer.list` items, every transfer result, `fund.create`'s
  `funding`, and `ledger.get`) is the cost basis in its shortest form (`"1512.30"` reads `"1512.3"`), `null` for cash
  and for a transfer of shares stored without one. `state.transfer_pnl` (the same rows) and `transfer_pnl` of a ledger
  event (`ledger.list` rows, `ledger.get` `events`) are the bank transfer PnL in CNY, a signed decimal string: on an
  allocation of shares at a cost basis once applied, basis × shares minus the cost of the bank batches that left
  (`"3000"`, `"-656.24"`); `"0"` on a recall at a cost basis applied in full or in part; `null` while pending, when
  refused, cancelled, or rejected, for cash, and for transfers without a cost basis. A recall at a cost basis brings
  the shares back as one bank batch `ACQ-{txn_seq}-1` at the basis (`ledger.get` `lots`, `bank.get`). The
  `transfer.state` event carries neither field: read the transfer again.
- `pnl.fund` adds to each fund's row of market `cna` in `CNY` the fund's bank transfer PnL,
  `"transfer_pnl": {"day": "3000", "cum": "3000"}`: `day` the PnL counted for the row's `trading_day`, `cum` all of it
  (both `"0"` when the fund has none). Rows of other markets and currencies, and the rows of `pnl.accounts` and
  `pnl.account_detail`, have no such key. A fund's total PnL is the sum of its accounts' PnL plus its bank transfer
  PnL.
- The fund, account, and symbol rows of `pnl.fund`, `pnl.accounts`, and `pnl.account_detail` carry the drawdown of
  their node as kunlun-position computes it at its mark ([internal protocols
  §19](internal.md#19-k27-system--position-pnl-lots-cash)): `dd_since_day`, `dd_base`, `dd_peak`, `mdd`,
  `mdd_capital`, and on symbol rows `ended_mdd` and `ended_round_pnl`, each omitted when absent. The max drawdown in
  percent is `mdd ÷ mdd_capital` and the recovery factor `(cum_realized + unrealized − dd_base) ÷ mdd`, rounded as
  for body kind 12 (§5.4). A symbol row with `ended_mdd` but no `dd_since_day` is a flat position whose round ended
  on the row's trading day; a row without any of them has no window yet (or comes from a position service without
  drawdowns).
- `pnl.fund_board {fund, market, ccy?, all_symbols?}` reads one fund in one market from kunlun-position at once (three
  K27 reads in parallel, `as_of_us` the oldest) and answers `{as_of_us, trading_days, session, fund, cash, symbols}`:
  `fund` the fund's rows of the market (the `cna` `CNY` row with `transfer_pnl` as in `pnl.fund`, and the day summary
  `cash`, `intraday_sum`, `session` of [internal protocols §19](internal.md#19-k27-system--position-pnl-lots-cash)),
  `cash` one row per currency `{ccy, accounts, transfers, flows, cash}` adding up the fund's accounts, `symbols` the
  fund's symbol rows as kunlun-position sends them (with `intraday`, the round and the drawdown fields): the active
  tracks only (a quantity, a fill, a fee or a tax on the day, or a round that ended on it), every track with
  `all_symbols: true`. `session` is `{"<market>": true|false}`, whether today is a trading day: the fund row's
  `session`, else Monday to Friday without the A-share holidays kunlun-quote named. E2300 for a fund outside the
  session's scope, E4004 `not_available` without `[position_query] enabled`, E6102 while kunlun-position does not
  answer.

  ```json
  { "op": "pnl.fund_board", "request_id": "r-80", "params": { "fund": "A001", "market": "cna", "ccy": "CNY" } }
  { "as_of_us": 1795588145000000, "trading_days": { "cna": 20261125, "fx": 20261124 }, "session": { "cna": true },
    "fund": [ { "level": "fund", "node_key": "F|A001", "fund": "A001", "market": "cna", "ccy": "CNY", "trading_day": 20261125,
                "accounts": 2, "carry": "24000", "trading": "5900", "day_pnl": "29900", "fee": "0", "tax": "0", "day_net": "29900",
                "realized": "19500", "unrealized": "123000", "market_value": "5978000", "cum_realized": "19500",
                "cum_fee": "0", "cum_tax": "0", "cash": { "transfers": "7900000", "flows": "-5835500", "cash": "2064500" },
                "intraday_sum": { "realized": "1400", "unrealized": "4500", "partial": false }, "session": true,
                "transfer_pnl": { "day": "0", "cum": "0" } } ],
    "cash": [ { "ccy": "CNY", "accounts": 2, "transfers": "7900000", "flows": "-5835500", "cash": "2064500" } ],
    "symbols": [ { "level": "symbol", "node_key": "S|A0010000001|600519|0", "full_account": "A0010000001", "symbol": "600519",
                   "q_open": 2000, "qty": 2800, "mark": "1708", "prev_close": "1700",
                   "intraday": { "round_qty": 200, "round_buy_amt": "341000", "round_sell_amt": "342400", "open_qty": 800, "open_cost": "1364000" },
                   "…": "the other fields of a symbol row" } ] }
  ```

- `pnl.fund_days {fund, market, ccy?, from_day?, to_day?}` reads the ended days of one fund in one market and currency
  through kunlun-data (`position_fund_days`, [internal protocols §21](internal.md#21-k12-system--data-system-queries)):
  `ccy` defaults to `CNY` in market `cna` and is required in `fx` (E4005); `to_day` defaults to the day before today's
  A-share trading day, `from_day` to `to_day` three years back, and a range of more than three years is E4005. The
  answer `{fund, market, ccy, as_of_us, from_day, to_day, days, check?}` has one row per calendar day the position
  service ended, oldest first, weekends and holidays included (today is not one of them):
  `{trading_day, session, session_source, revision, version, accounts, figures, intraday, cash, drawdown,
  transfer_pnl?, derived}`. `figures` are the fund row's PnL figures at the day's closes (`market_value` included),
  `intraday` `{realized, unrealized, partial}`, `cash` `{transfers, flows, cash}`, `drawdown` `{since_day, base, peak,
  mdd, capital}`; a part not known is `null`. `session` is the position service's (`session_source` `position`) or,
  for a day stored without a day summary, Monday to Friday (`weekday`). Such a day is completed from the fund's symbol
  rows, fills, and ledger, `derived` naming what was worked out (`market_value`, `intraday`, `flows`, `transfers`), and
  its cash is used only while every account's derived flows and ledger transfers equal kunlun-position's cash of today
  (`check`: `{flows_match, transfers_match, checked_us, accounts: [{full_account, flows, position_flows, transfers,
  position_transfers}]}`, a match kept until the next A-share trading day); otherwise the parts that disagree are
  `null` and `derived` carries `cash_mismatch` or `transfers_mismatch`. The `cna` `CNY` days carry `transfer_pnl`
  `{day, cum}`: the fund's bank transfer PnL applied on that day and up to it. E2300 for a fund outside the session's
  scope, E4004 `not_available` while kunlun-data cannot read the rows, E6100 while kunlun-data does not answer.

  ```json
  { "op": "pnl.fund_days", "request_id": "r-81", "params": { "fund": "A001", "market": "cna", "from_day": 20261121, "to_day": 20261124 } }
  { "fund": "A001", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000, "from_day": 20261121, "to_day": 20261124,
    "days": [ { "trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 1795450000000000,
                "accounts": 2, "figures": { "carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0",
                "realized": "0", "unrealized": "112600", "market_value": "4782400", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" },
                "intraday": { "realized": "0", "unrealized": "0", "partial": false },
                "cash": { "transfers": "5900000", "flows": "-3337400", "cash": "2562600" }, "drawdown": null,
                "transfer_pnl": { "day": "0", "cum": "0" }, "derived": ["market_value", "intraday", "flows", "transfers"] } ],
    "check": { "flows_match": true, "transfers_match": true, "checked_us": 1795588145000000,
               "accounts": [ { "full_account": "A0010000001", "flows": "-4700000", "position_flows": "-4700000",
                               "transfers": "5900000", "position_transfers": "5900000" } ] } }
  ```

- `pnl.account_days {full_account, market, ccy?, from_day?, to_day?}` reads the ended days of one account the way
  `pnl.fund_days` reads a fund's, with the same parameters, defaults, range rules and errors (E2300 when the session
  does not reach the account's fund; an account without rows answers no days). The answer is `pnl.fund_days`'s with
  `full_account` added (`fund` is the account's fund): the days are the account row's (`accounts` `null`), a day
  without a day summary is completed from the account's own symbol rows, fills, and ledger transfers, and `check` holds
  that account alone (kept apart from the fund's check). The days carry no `transfer_pnl`: the bank transfer PnL
  belongs to the fund. Against a kunlun-data that reads the fund's days only, E4004 `not_available`.

  ```json
  { "op": "pnl.account_days", "params": { "full_account": "A0010000004", "market": "cna", "from_day": 20261120, "to_day": 20261124 } }
  { "fund": "A001", "full_account": "A0010000004", "market": "cna", "ccy": "CNY", "as_of_us": 1795588145000000,
    "from_day": 20261120, "to_day": 20261124,
    "days": [ { "trading_day": 20261121, "session": false, "session_source": "weekday", "revision": 0, "version": 3,
                "accounts": null, "figures": { "carry": "0", "trading": "0", "day_pnl": "0", "fee": "0", "tax": "0", "day_net": "0",
                "realized": "0", "unrealized": "12600", "market_value": "1195600", "cum_realized": "0", "cum_fee": "0", "cum_tax": "0" },
                "intraday": { "realized": "0", "unrealized": "2100", "partial": true },
                "cash": { "transfers": "2000000", "flows": "514500", "cash": "2514500" }, "drawdown": null,
                "derived": ["market_value", "intraday", "flows", "transfers"] } ],
    "check": { "flows_match": true, "transfers_match": true, "checked_us": 1795588145000000,
               "accounts": [ { "full_account": "A0010000004", "flows": "514500", "position_flows": "514500",
                               "transfers": "2000000", "position_transfers": "2000000" } ] } }
  ```

- `calendar.status {}` answers the status of kunlun-quote's A-share trading calendar as kunlun-quote reports it
  (`kunlun_common::quote::admin::CalendarStatus`: version, years with their state, pending versions, the latest and
  next crawl, alerts, emergency changes, upcoming closures;
  [internal protocols §12.12](internal.md#1212-admin-query-0x1a)). It is the same for every user and read only: the
  calendar is changed on kunlun-quote's host. E4004 `not_available` without `[quote_admin] enabled`; E6103
  (`quote_unavailable`, retriable, with `retry_after_ms`) while kunlun-quote does not answer, with the reasons
  `not_connected`, `no_answer`, `unsupported`, `bad_answer`.
- `quote.fetch_status {market?}` (admins only, E2300 for a manager: the symbols tell which instruments every fund has
  orders or positions in) answers how kunlun-quote fetches the A-share bars, as kunlun-quote reports it from memory
  (`kunlun_common::quote::admin::FetchStatus`, [internal protocols §12.12](internal.md#1212-admin-query-0x1a)):
  `market`, `as_of_us`, `trading_day`, `state`, the schedule `settings`, the `capacity` (`budget_ms` = `cycle_s` ×
  (1 − `reserve_pct`/100), the round's time for regular fetches; `active` symbols, `effective_cycle_s`), the running
  `round` and the `next_round` (`null` when none), the finished `rounds` of the current and the previous trading day
  (`need_ms`, the time their requests needed: `need_ms / budget_ms` is a round's time use), the day's counts `today`,
  the `sources` with their breakers and request durations, and every symbol active since kunlun-quote started with
  its `tier` in the round order (1 first; `null` while inactive), `subscribers` (`order-cna`, `position`, `gateway`,
  …), `watchlist`, `lingering_until_us`, last and next fetch, today's requests and its newest ten requests. Absent
  values are `null`; text values (`state`, `kind`, `outcome`, …) are strings that may gain values. `market` is absent
  or `cna` (E4005 otherwise). The numbers start over when kunlun-quote restarts. Nothing is cached, written or
  audited. E4004 `not_available` without `[quote_admin] enabled` or from a kunlun-quote that does not know the query
  (not retriable); E6103 as for `calendar.status` while kunlun-quote does not answer.
- `instrument.days {market?}` and `instrument.list {market?, trading_day?, rev?, cursor?, limit?}` read the daily
  A-share instrument master (§7.12) as kunlun-data holds it (`market` only `cna`; `limit` 1–2000, absent for
  kunlun-data's 1000). `instrument.days` answers `latest_day`, `latest_status` and the newest headers (status,
  revision, phase, rows per board, attempts, the last error, …); `instrument.list` one page of a day with prices as
  decimal strings (`"1700.00"`, `null` without a limit), share counts and industry, `result` `ok`, `not_found` (no
  rows; `latest_*` still set) or `changed` (no rows; read again from the first page without `rev`), and `next_cursor`
  (`null` on the last page). Read a whole day with `limit: 2000`, then `cursor = next_cursor` and the first page's
  `trading_day` and `rev` while `has_more`. Nothing is cached or audited. E4004 `not_available` while kunlun-data has
  no readable instrument master, E6100 when kunlun-data does not answer
  ([`services/system/PROTOCOL.md`](../../services/system/PROTOCOL.md) §7.1). The manager-app's `商品档` page reads
  them at sign-in, at 08:10 Shanghai time, every 2 minutes between 08:10 and 15:00 while today's master is not ready,
  and on `重新读取`; there is no operation that fetches the master (that is done on kunlun-quote's host).
- A fund's `name` (`fund.create`, `fund.update`) may be written in any script (Simplified or Traditional Chinese,
  English, …) and is at most 24 display columns wide: Chinese, Japanese and Korean characters and full-width forms
  count two columns, every other character one, so a name holds 12 Chinese characters or 24 Latin letters. It must not
  be empty, start or end with spaces, or contain control characters (E4005). Clients show a fund as `name (code)`.
- `risk.*` read and change the risk settings of an account for the current risk day (§7.10; types
  `kunlun_common::manager::{ops, model}`): the day's trading limit per currency and the inventory levels per market
  and symbol. Every write names the account's settings `version` it is based on (E4103 otherwise), raises it by one,
  records one `risk_setting_event` row per changed limit or symbol, and reaches the account service within a second
  through a `risk` publication; a write that changes nothing writes nothing and keeps the version. Writes need
  kunlun-system's `[directory]` (E4004 `not_available` otherwise); a closed account is refused with E4005
  `account_closed`.

| Operation | Parameters | Answer |
|---|---|---|
| `risk.list` | `fund?`, `ccy?`, `market?`, `search?` (account number prefix or part of the name), `cursor`, `limit` | Page of `RiskSummary`: account, fund, name, `version`, `day`, `synced_us`, `pools` (as in `risk.get`), per market the number of levels and of levels set by a manager (`levels`, `adjusted`, `market_off`), `last_change_us`, `last_change_by` (`null` with a time: the system) |
| `risk.get` | `full_account` | `RiskView`: `full_account`, `fund_code`, `version`, `day`, `synced_us` (`null` before the day's baseline), `pools[]` (`ccy`, `base_cash`, `adjustments{margin, funding_adj}`, `limit_input` (`mode` with `pct_bp` or `amount`), `limit`, `clamped`, `used_est` (estimated from kunlun-position's fills and working orders; `null` when it does not answer), `source`, `set_us`, `set_by`, `markets`), `markets[]` (`market`, `mode`, `market_off`, `qty_unit`, `levels[]` with `symbol`, `base_qty`, `qty_now`, `lower_input`, `lower`, `upper_input`, `upper`, `source`, `set_us`, `set_by`) |
| `risk.set_limit` ✓ | `full_account`, `version`, `ccy`, `pct_bp` (0–10000) or `amount` (a decimal string), with or without `mode` (`pct`, `amount`), `reason?` | `RiskView` |
| `risk.set_levels` ✓ | `full_account`, `version`, `market`, `rows` (1–200 distinct symbols: `symbol`, `lower?`, `upper?`, each `{"pct_bp": n}` or `{"qty": n}`; a side left out is the default), `reason?` | `RiskView` |
| `risk.reset` ✓ | `full_account`, `version`, and `limits` (currencies), `market` with `symbols` (or every symbol of the market), or `all: true` alone; `reason?` | `RiskView` |
| `risk.history` | `full_account?`, `fund?`, `ccy?`, `market?`, `symbol?`, `from_us?`, `to_us?`, `cursor`, `limit` | Page of `RiskEventRow`, newest first: `event_id`, `day`, `full_account`, `fund_code`, `version`, `op` (`risk.set_limit`, `risk.set_levels`, `risk.reset`, `system.funding_adj`, `system.baseline`), `target_kind` (`limit`, `level`), `ccy`, `market`, `symbol`, `target_key`, `before`, `after`, `base`, `reason`, `actor_user_id`, `actor_role` (`null` for the system), `actor_username`, `peer_ip`, `request_id`, `created_us` |

- Checks of a write, with the account service's own market rules: field shapes and symbol forms (A-shares six
  digits, FX six capital letters), a currency the account's markets can use or that it holds cash in (E4005); a level
  of a market the account may not trade, a lower level above the upper, a lower level below 0 where short positions
  are not allowed (A-shares), or a percentage for a symbol not held at the baseline (E4105 `risk_invalid_level`); an
  amount above the effective baseline cash (E5103 `risk_limit_above_cash`). Before the day's baseline an amount is
  accepted and cut to the baseline when it arrives (`clamped`).
- A market the account service does not track (`market_off`) may be set in advance; the settings apply once it is
  tracked. A lower limit or level only stops new orders; working orders stay.
- `system.baseline` rows (one per account and currency at each risk day's baseline, `target_key`
  `baseline:<day>:<ccy>`) and `system.funding_adj` rows (an intraday transfer changed the baseline cash; `base`
  holds the day's total adjustment after it) are written by kunlun-system itself (`actor_role` `null`).
- `task.*` keep the funds' tasks (§7.11; types `kunlun_common::manager::{ops, model}` and `kunlun_common::task`):
  what a manager asks accounts of one fund to reach in one symbol by a deadline. Every operation needs kunlun-system's
  `[tasks] enabled` (E4004 `not_available` otherwise). Every write names the task's revision `rev` it is based on
  (E4103 otherwise; `task.create` makes revision 1); a write that changes something stores the `task` row, the
  `task_account` rows of the accounts it changed, and one `task_revision` row with the full content after it, and
  reaches the account service within a second through a `task` publication; a write that changes nothing writes
  nothing and keeps the revision. Days (`deadline`, `deadline_from`, …) are `"YYYY-MM-DD"` in Asia/Shanghai; a goal
  is `{"cmp": "gte"|"lte", "value": v}` with `qty` an integer, `value` and `avg_cost` decimal strings.

| Operation | Parameters | Answer |
|---|---|---|
| `task.list` | `fund?`, `state?` (`open`, `closed`, `removed`), `status?` (`in_progress`, `achieved`, `missed`: tasks with an account in it), `account?` (tasks the account is on), `market?`, `symbol?`, `search?` (part of the symbol, the symbol name, or an account number), `deadline_from?`, `deadline_to?`, `include_removed` (default `false`), `cursor`, `limit` | Page of `TaskSummary`, by deadline then task: `task_id`, `fund`, `rev`, the content (`market`, `symbol`, `symbol_name`, `ccy`, `goals`, `deadline`, `note`), `last_trading_day`, `days_left`, `state`, `counts` (`in_progress`, `achieved`, `missed`), `last_eval_day`, `created_by`, `created_us`, `updated_us`. Open tasks and the closed ones within `[tasks] keep_closed_days`; removed ones only with `include_removed` or `state: removed` |
| `task.get` | `task_id`, `live` (default `false`), `include_removed` (default `false`) | `TaskView`: `task_id`, `rev`, `fund`, `state`, the content, `qty_unit`, `last_trading_day`, `created_us`, `created_by`, `updated_us`, `updated_by`, `closed_us`, `last_revision` (`rev`, `op`, `changed`, `at_us`, `by`, `reason`), `counts`, `accounts[]` (`full_account`, `account_name`, `status`, `assigned_rev`, `status_rev`, `judged_from`, `assigned_us`, `ended_us`, `baseline` (the position when the account was put on the task), `last_eval` (the newest judgement, as the Task item's `eval`), and with `live` either `live` (`as_of_us`, `qty`, `value`, `avg_cost`, `mark`, `mark_kind`, `mark_ts_us`, `goals`: the position now against the current goals) or `live_error`), `removed_accounts[]` (with `include_removed`) |
| `task.create` ✓ | `fund`, `market`, `symbol`, `symbol_name?` (1–32 characters), `goals` (one to three), `deadline` (today or later), `note?` (1–200 characters), `accounts` (1–64 distinct accounts of the fund), `reason?` | `TaskView` |
| `task.update` ✓ | `task_id`, `rev`, and any of `market`, `symbol`, `symbol_name` (`""` clears it), `goals` (replaces every goal), `deadline`, `note` (`""` clears it), `add_accounts`, `remove_accounts`; `reason?` | `TaskView` |
| `task.remove` ✓ | `task_id`, `rev`, `accounts` (empty: the whole task), `reason?` | `TaskView` |
| `task.history` | `task_id?`, `fund?`, `account?`, `kind` (`revisions`, the default, or `evals`), `from_us?`, `to_us?` (for `evals`: the evaluation days they fall on), `cursor`, `limit` | Page of `TaskRevisionRow`, newest first: `task_id`, `rev`, `fund_code`, `op` (`create`, `update`, `remove`, `system`), `changed`, `substantive`, `content` (the content after it, `state`, `accounts`, `added`, `removed`), `reopened`, `reason`, `actor_user_id`, `actor_role` (`null` for kunlun-system), `actor_username`, `peer_ip`, `request_id`, `created_us`, `pending_replay`; or of `TaskEvalRow`, newest day first: `task_id`, `full_account`, `eval_day`, `fund_code`, `rev`, `goals`, `deadline`, `status_before`, `status_after`, `basis`, `close_day`, `cost_exact`, `late`, `figures` (the day-open figures read and the goal checks), `run_id`, `created_us`, `pending_replay` |

- Checks of a write: an unknown task or fund (E9002); a removed task (E5104 `task_removed`, before the revision); a
  stale `rev` (E4103); field shapes (the symbol of the market, the lengths, a goal's form: a market value in the
  currency's minor units and, for A-shares, not negative; an average cost above 0 with at most the symbol's price
  decimals) (E4005); and E4106 `task_invalid` with a `reason`, checked in this order: `fund_closed`; `market_not_allowed` (the market
  is not in `[tasks] markets`); `no_goal`; `qty_lot` (an A-share quantity goal not a multiple of 100); `too_many`
  (more accounts than `[tasks] max_accounts_per_task`); `account_not_in_fund`; `account_not_active` (an added account
  that does not exist or is not active); `market_not_allowed` (an account may not trade the market); `deadline_past` (a creation or a
  substantive change with a deadline before today); `too_many` (more open tasks of the fund than
  `[tasks] max_open_per_fund`); `overlap` (an added or reopened account, or every account staying when the market or
  the symbol changes, already on another unfinished task of the symbol). An E4106 naming accounts or tasks ends its
  `message` with `; accounts A0010000001,A0010000002; tasks 12`.
- A substantive change (market, symbol, goals, or deadline) puts every account still on the task back
  `in_progress`, judged from today against the revision it makes; the final ones are listed in the revision's
  `reopened`. A change of the name or the note keeps every status. An added account starts `in_progress`; an account
  removed and added again starts over. A removed account is no longer judged, shown, or counted; removing the whole
  task (`op` `remove`) ends it, and every later write answers E5104.
- Every added account (every account when the market or the symbol changes) gets its position at that moment from
  kunlun-position as its `baseline` (`null` when kunlun-position does not answer). `task.get` with `live` reads the
  positions once from kunlun-position; when it does not answer, the call still succeeds with `live: null` and
  `live_error: "position_unavailable"` on every account.
- Closing an account takes it off every task it is on, and closing a fund removes every task of the fund, in the same
  write, as revisions of kunlun-system itself (`op` `system`, `reason` `account_closed` or `fund_closed`,
  `actor_role` `null`), also while `[tasks]` is disabled.
- Each daily judgement (§7.11) is one `task_eval` row; its `late` is `true` when the evaluation started more than a
  minute after `[tasks] evaluate_at`, its `cost_exact` `false` when the average cost is not exactly that of the
  position at the open.
- `announcement.list` reads the system announcements (§7.13) kunlun-system keeps: created on its host with
  `kunlun-system announce`, kept `[announcements] keep_days` after they end; read only, the same for every user
  (nothing is created or ended from the manager protocol). E4004 `not_available` without `[announcements] enabled`.

| Operation | Parameters | Answer |
|---|---|---|
| `announcement.list` | `state?` (`all`, the default; `current`: scheduled or active; `scheduled`, `active`, `ended`, `expired`), `from_us?`, `to_us?` (creation time), `cursor` (the `id` the previous page ended with), `limit` | Page of `AnnouncementView`, newest first: `id`, `rev`, `state` (`scheduled`, `active`, `ended`, `expired`), `flash`, `code`, `slug`, `category`, `severity`, `audience` (`clients`, `managers`, `all`), `params`, `texts` (`zh-CN`, `en`), `schedule` (`{"kind":"once","start_us","end_us"?}` or `{"kind":"daily","at","minutes","from","to","days"}`), `window` (`start_us`, `end_us`, `occ`: the window now, else the next, else the last), `until_restart`, `created_us`, `created_by` (`host:<operator>`), `ended_us`, `end_reason` (the operator's reason, or `restart`), `ended_by` |

### 11.6 Events (`ManagerEvent`, `0xB1`)

```json
{ "seq": 3, "ts_us": 1762308000600000, "event": "store.mode", "mode": "data_unavailable",
  "since_us": 1762308000600000, "reason": "data_unavailable", "data_restarts": 1, "launcher_gave_up": false }
```

`seq` counts the events of one connection from 1; `event` names the event and its fields follow at the same level. A
client that sees a gap or reconnects reads again what it shows: events are hints, every state they announce can be read
with an operation. An unknown `event` is skipped.

| `event` | Sent to | Fields |
|---|---|---|
| `store.mode` | Every session, on login and whenever the store mode or kunlun-data's restart state changes | `mode` (`normal`, `in_doubt`, `data_unavailable`, `data_starting`, `degraded`, `blocked`), `since_us`, `reason` (the E6100 reason of the mode), `data_mode` (kunlun-data's storage mode), `data_restarts` (launcher restarts in its window), `launcher_gave_up` |
| `account.emergency` | Every session | `full_account`, `state` (`pending`: pushed to the trading services; `persisted`: written to the database), `generation`, `record_uid` |
| `transfer.state` | Admins and the managers assigned to the fund | `txn_uid`, `kind`, `fund_code`, `full_account`, `state` (`requested`, `pending`, `effective`, `partial`, `rejected`, `cancelled`), `event_kind`, `generation`, `applied_amount_minor`, `applied_qty`, `cut_amount_minor`, `cut_qty`, `reason_code`, `request_id` (the idempotency key of the request that created the transfer) |
| `directory.published` | Every session | `generation`, `reason` (`scheduled`, `catch_up`, `manual`, `security`, `emergency`, `risk`, `task`), `published_us`, `account_count` |
| `risk.changed` | Admins and the managers assigned to the account's fund | `full_account`, `day`, `version`: the account's risk settings changed (a `risk.*` write, or an intraday funding adjustment); read them again with `risk.get` |
| `task.changed` | Admins and the managers assigned to the task's fund | `task_id`, `fund`, `rev`, `cause` (`created`, `updated`, `removed`, `evaluated`), `eval_day`: a `task.*` write or a revision of kunlun-system changed the task (`updated`, or `removed` when the whole task went); after a daily evaluation that wrote rows, one event per fund with `task_id` 0, `rev` 0, `cause` `evaluated`, and the evaluation day. Read the tasks again |
| `announcement` | Every session, for an announcement whose `audience` is `managers` or `all` | `id`, `rev`, `occ`, `state` (`active`, `ended`), `flash`, `code`, `slug`, `cat`, `sev`, `audience`, `start_ms`, `end_ms`, `texts`: the client fields of §7.13 plus the audience; sent when it opens its window, is sent as an instant one, or ends early. Keyed by `(id, occ)` as in §7.13; what stands at login is read with `announcement.list` (`state: "current"`) |
| `session.revoked` | The session concerned, which is then closed | `reason`: `user_disabled`, `password_reset`, `logged_out`, `resumed`, `server_stopping` |

A recall whose `transfer.state` is `partial` or `rejected` is shown with code 5102 and the event's `reason_code`
([error codes §10.2](../error-codes.md#102-manager-codes)).

### 11.7 Heartbeat and Timeouts

- The client sends `Heartbeat` while idle (`kunlun-manager-client`: every 15 seconds); kunlun-system answers each with a
  `Heartbeat` carrying its time and sends none of its own.
- kunlun-system closes a connection without any frame for `[manager] idle_timeout_ms` (60 seconds), and one whose login
  did not arrive within `handshake_timeout_ms` (10 seconds).
- After a lost connection `kunlun-manager-client` reconnects with the SDK's backoff and logs in with the resume token;
  writes waiting for a retry stay queued and go out once a session is up. A refused token (2200 `invalid_token`) needs a
  login with the password.

### 11.8 Example: `ManagerRequest` for `fund.get`

`request_id = 7`, JSON `{"op":"fund.get","params":{"code":"B001"}}` (44 bytes; a read, so no JSON `request_id`):

```text
00 00 00 31 30 00 00 00 07 7B 22 6F 70 22 3A 22
62 72 61 6E 63 68 2E 67 65 74 22 2C 22 70 61 72
61 6D 73 22 3A 7B 22 63 6F 64 65 22 3A 22 42 30
30 31 22 7D 7D
```

(53 bytes)

```text
00 00 00 31                          len = 49
30                                   msg_type = ManagerRequest
00 00 00 07                          request_id = 7
7B 22 6F 70 … 7D 7D                  {"op":"fund.get","params":{"code":"B001"}}
```

The answer is one `ManagerResponse` `[00 00 00 07][00 00][01]{"result":{"code":"B001",…}}`: `request_id = 7`,
`status = 0`, `is_last = 1`. Had kunlun-data been down during a write, the answer would carry `status = 6100` (`17 D4`)
and the error JSON of [error codes §10.1](../error-codes.md#101-error-json).
