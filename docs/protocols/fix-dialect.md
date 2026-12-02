# FIX Execution-Report Dialect (kunlun FIX 4.4)

kunlun represents fills and cancel/replace rejections as FIX 4.4 messages. This document specifies fields, ranges, encoding, validation, and deduplication. The implementation is under `common/src/fix_protocol/`: `dialect.rs` for encoding, validation, decoding, and dedup keys; `decimal.rs` for price strings; and `tags.rs` for tag constants. Internal report types are `ExecReport` (35=8) and `CancelReject` (35=9) in `common/src/engine.rs`.

See [error codes](../error-codes.md), [client protocol](client-v1.md) for delivery to clients, and [internal protocols](internal.md) plus [architecture](../architecture.md) for K6a, K6b, K4, and other service links.

## 1. Scope and Transport Path

- **Report direction only**. New, cancel, and replace orders do not use FIX: clients send binary frames, and account forwards `wire::order` over K5. account assigns every ClOrdID (Tags 11 and 41) and passes it to order in `wire::order`; clients never send one ([client-v1 §3.2](client-v1.md#32-server-assigned-clordid)).
- Two message types only: 35=8 ExecutionReport and 35=9 OrderCancelReject.
- Version `FIX.4.4`, with SOH (`0x01`) separators. Examples use `|` for SOH.
- **No FIX session layer**: no Logon, Logout, Heartbeat, TestRequest, ResendRequest, SequenceReset, or session Reject. Every report is a complete independent FIX message. Reliable service channels provide delivery; replays set `43=Y`, and receivers deduplicate by (49,56,34) (§9).

```text
Simulation engines (FX / China A-shares) ── ExecReport / CancelReject ──┐
order intake-generated rejection (150=8 / 35=9) ───────────────────────┤
                                                  ▼
order report pipeline: add 207 → allocate 17 and 34 → encode_output → journal → group commit
   │ K6a  payload = [0x01][FIX]
   ▼
reply: validate_report (invalid → dead letter) → allocate reply_seq
   │ K6b  payload = [0x06][Ver=11: 11 | reply_seq u48 | fund 4B | account 7B | FIX]
   ▼
dispatch ─┬─► client downstream ExecReport: [reply_seq u64][fund 4B][account 7B][FIX]
          │    fan out to all sessions bound to the account (best effort)
          └─► K4 upstream ReplyForward (unchanged Ver=11)
                ▼
              account: decode_report → (49,56,34) dedup → order/report caches → risk managements
```

FIX bytes remain unchanged after order encoding; reply, dispatch, and account only add outer headers.

## 2. Message Framing

```text
8=FIX.4.4|9=<BodyLength>|35=...|...|10=<CheckSum>|
```

| Item           | Rule                                                                                                          |
|----------------|---------------------------------------------------------------------------------------------------------------|
| BeginString    | Message must begin `8=FIX.4.4<SOH>`                                                                           |
| BodyLength (9) | Second field; byte count after `9=...<SOH>` through the SOH immediately before `10=`                          |
| CheckSum (10)  | Final field `10=nnn<SOH>`; `nnn` is the sum of all bytes before `10=` modulo 256, zero-padded to three digits |
| Field          | `tag=value`, decimal integer tag, UTF-8 value; generated values are currently ASCII                           |
| Duplicate tag  | Parser uses only the first occurrence                                                                         |
| Empty value    | Treated as missing                                                                                            |

## 3. Header

35=8 and 35=9 share this header.

| Tag | Name         | Value                                                   | Description                                                                                       |
|-----|--------------|---------------------------------------------------------|---------------------------------------------------------------------------------------------------|
| 8   | BeginString  | `FIX.4.4`                                               | Fixed                                                                                             |
| 9   | BodyLength   | Decimal integer                                         | Calculated during encoding                                                                        |
| 35  | MsgType      | `8` or `9`                                              |                                                                                                   |
| 49  | SenderCompID | `KUNLUN-FX` (FX engine) / `KUNLUN-CNA` (A-share engine) | Market-specific; configurable through order `[report] sender_comp_id_fx` and `sender_comp_id_cna` |
| 56  | TargetCompID | `KUNLUN-ORD`                                            | Configurable through order `[report] target_comp_id`                                              |
| 34  | MsgSeqNum    | Positive decimal integer                                | See below                                                                                         |
| 43  | PossDupFlag  | `Y`                                                     | **Replay only**; absent on first transmission                                                     |
| 52  | SendingTime  | UTC `YYYYMMDD-HH:MM:SS.sss`                             | Time of this transmission; updated on replay                                                      |
| 57  | TargetSubID  | Four alphanumeric fund characters                     | Present on every report; combines with Tag 1 as `full_account`                                    |
| 10  | CheckSum     | Three digits                                            | Calculated during encoding                                                                        |

**34 MsgSeqNum**

- Allocated by (49,56), starting at 1 each trading day and incrementing for every report (35=8 and 35=9 share the sequence). Values do not repeat within a trading day.
- The trading day is derived from each market's `[markets.<m>] timezone` and `day_cutoff` (defaults: FX rolls at 17:00 `America/New_York`; China A-shares roll at 00:00 `Asia/Shanghai`). Because 49 is market-specific, each market effectively has its own sequence.
- Tag 34 is journaled with the original report by order (one file per market per trading day). On restart, allocation resumes after that day's maximum value; it resets to 1 when the journal rolls for a new trading day.
- Downstream consumers must not infer loss from gaps in Tag 34. Invalid reports enter reply's dead-letter queue and are not forwarded.

**43 PossDupFlag and replay**

order replays reports with `43=Y` in three cases: reports in the journal that reply has not acknowledged at startup, reports dropped by the K6a channel, and unacknowledged reports when K6a sequence numbers are rebased. Unacknowledged reports from the preceding trading day are not replayed after the day rolls.

The replay version is decoded from and re-encoded from the original message. Tags 49, 56, and 34 and the entire body (including 17, 60, and 58) retain their original values. Only `43=Y` is added, Tag 52 is updated to the replay time, and Tags 9 and 10 are recalculated. The replay therefore has the same deduplication key as the original.

**Tags 52 and 60 time format**

UTC `YYYYMMDD-HH:MM:SS.sss` (milliseconds; internal microseconds are truncated to milliseconds), for example `20260105-14:30:00.125`. The parser also accepts timestamps without fractional seconds or with a different number of fractional digits.

**Field output order**

```text
35=8：8, 9, 35, 49, 56, 34, (43), 52, 57,
      1, 37, 11, (41), 17, 150, 39, 55, (207), 54, 38, 40, (44), 59, 14, 151, 6, (31, 32), 60, (58), (103), 10
35=9：8, 9, 35, 49, 56, 34, (43), 52, 57,
      1, 37, 11, 41, 39, 434, 102, 58, 60, 10
```

Tags in parentheses appear only under the conditions documented below. The parser otherwise does not depend on field order, but Tags 8 and 9 must be the first two fields and Tag 10 must be last.

## 4. 35=8 ExecutionReport Body

| Tag | Name             | Presence                                  | Range and format                                        | Description                                                                                                                                                                                                                                                                                                                                                        |
|-----|------------------|-------------------------------------------|---------------------------------------------------------|--------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------|
| 1   | Account          | Required                                  | Seven digits                                            | Account number; combined with Tag 57 to form `full_account`                                                                                                                                                                                                                                                                                                        |
| 37  | OrderID          | Required                                  | Decimal u64                                             | kunlun `order_id`, allocated by account. Cancel and replace reports carry the **original order's** `order_id`; the cancel/replace request ID does not appear in FIX                                                                                                                                                                                                |
| 11  | ClOrdID          | Required                                  | 12 characters: `N`, `C`, or `R`, then 11 base-62 digits | ClOrdID assigned by account ([client-v1 §3.2](client-v1.md#32-server-assigned-clordid)) to the message that triggered the report: 150=0 and 150=8 carry the order's `N` ClOrdID, 150=4 the cancel's `C` and 150=5 the replace's `R` ClOrdID. 150=F and 150=C carry the order's current ClOrdID: `N`, or the `R` ClOrdID of the latest successful replace           |
| 41  | OrigClOrdID      | 150=4 or 150=5                            | Same as Tag 11                                          | Original order's ClOrdID: the `N` ClOrdID of the new order in account's order record, which stays the same after successful replaces. Omitted for other ExecType values                                                                                                                                                                                            |
| 17  | ExecID           | Required                                  | `{F\|A}{yyyymmdd}{seq:010}`, 19 characters              | Initial `F` denotes FX and `A` denotes China A-shares; `yyyymmdd` is the market trading day; `seq` is a ten-digit zero-padded sequence starting at 1 per market per trading day. The order report pipeline allocates a common sequence for engine output and order-generated rejections, unique within each market and trading day. Example: `F202601050000000001` |
| 150 | ExecType         | Required                                  | `0`, `4`, `5`, `8`, `C`, or `F`                         | See §6                                                                                                                                                                                                                                                                                                                                                             |
| 39  | OrdStatus        | Required                                  | `0`, `1`, `2`, `4`, `8`, or `C`                         | See §6                                                                                                                                                                                                                                                                                                                                                             |
| 55  | Symbol           | Required                                  | 1–16 printable ASCII characters                         | Emitted verbatim without padding. FX uses six uppercase letters (`EURUSD`); China A-shares use six digits (`600519`)                                                                                                                                                                                                                                               |
| 207 | SecurityExchange | Required for China A-shares               | `XSHG` (SSE) or `XSHE` (SZSE)                           | Omitted for FX. The engine derives it from the A-share symbol prefix (`60` and `68` map to `XSHG`; `00` and `30` map to `XSHE`). If it cannot, the order report pipeline fills it from the exchange stored in the order index                                                                                                                                      |
| 54  | Side             | Required                                  | `1` Buy, `2` Sell                                       |                                                                                                                                                                                                                                                                                                                                                                    |
| 38  | OrderQty         | Required                                  | Nonnegative integer                                     | Order quantity; the new order quantity after a successful replace. Terminal reports (150=4, C, 8, or a fully filled F) still carry the order quantity                                                                                                                                                                                                              |
| 40  | OrdType          | Required                                  | `1` Market, `2` Limit                                   |                                                                                                                                                                                                                                                                                                                                                                    |
| 44  | Price            | Limit orders                              | Decimal price (§7)                                      | Order limit price; for a successful price replacement (150=5), the new price. Omitted for market orders                                                                                                                                                                                                                                                            |
| 59  | TimeInForce      | Required                                  | `0` DAY, `3` IOC, `4` FOK                               |                                                                                                                                                                                                                                                                                                                                                                    |
| 14  | CumQty           | Required                                  | Nonnegative integer                                     | Cumulative filled quantity                                                                                                                                                                                                                                                                                                                                         |
| 151 | LeavesQty        | Required                                  | Nonnegative integer                                     | Remaining executable quantity; `38 − 14` while active and 0 when terminal                                                                                                                                                                                                                                                                                          |
| 6   | AvgPx            | Required                                  | Decimal price; `0` before any fill                      | Average fill price (§7)                                                                                                                                                                                                                                                                                                                                            |
| 31  | LastPx           | Only when 150=F                           | Decimal price                                           | Price of this fill                                                                                                                                                                                                                                                                                                                                                 |
| 32  | LastQty          | Only when 150=F                           | Positive integer                                        | Quantity of this fill                                                                                                                                                                                                                                                                                                                                              |
| 60  | TransactTime     | Required                                  | UTC `YYYYMMDD-HH:MM:SS.sss`                             | Event time; unchanged on replay                                                                                                                                                                                                                                                                                                                                    |
| 58  | Text             | Required for 150=8; explanatory for 150=C | Text                                                    | For 150=8, `K{code} {slug} {description}` (§8); for 150=C, an explanation without an error code (§6). Omitted for other ExecType values                                                                                                                                                                                                                            |
| 103 | OrdRejReason     | Only when 150=8                           | Integer                                                 | See §8                                                                                                                                                                                                                                                                                                                                                             |

## 5. 35=9 OrderCancelReject Body

| Tag | Name             | Range and format                 | Description                                                                                                                         |
|-----|------------------|----------------------------------|-------------------------------------------------------------------------------------------------------------------------------------|
| 1   | Account          | Seven digits                     |                                                                                                                                     |
| 37  | OrderID          | Decimal u64                      | Original order's `order_id`                                                                                                         |
| 11  | ClOrdID          | Same as 35=8                     | ClOrdID of the rejected request: the cancel request's `C` or the replace request's `R` ClOrdID                                      |
| 41  | OrigClOrdID      | Same as 35=8                     | Original order's `N` ClOrdID, following the same rule as 35=8                                                                       |
| 39  | OrdStatus        | `0`, `1`, `2`, `4`, `8`, or `C`  | Current status of the original order; `8` if the original order is not found or belongs to another account                          |
| 434 | CxlRejResponseTo | `1` Cancel, `2` Replace          | Type of rejected request                                                                                                            |
| 102 | CxlRejReason     | `0`, `1`, `3`, or `99`           | `0` Too late (original order is terminal), `1` Unknown order, `3` Already pending (defined but not currently generated), `99` Other |
| 58  | Text             | `K{code} {slug}[ {description}]` | Required                                                                                                                            |
| 60  | TransactTime     | UTC                              |                                                                                                                                     |

35=9 has no Tags 17, 55, or 207; deduplication always uses (49,56,34). The market can only be inferred from Tag 49. If Tag 49 is not `KUNLUN-FX` or `KUNLUN-CNA` (order `[report]` allows overrides), `decode_report` treats it as FX. This affects only the trading-day calculation for the deduplication key, not report application.

35=9 generation scenarios:

| Scenario                                                         | Producer          | 39                                      | 102  | 58                                                                       |
|------------------------------------------------------------------|-------------------|-----------------------------------------|------|--------------------------------------------------------------------------|
| Original order is terminal (order index)                         | order             | Original status (`2`, `4`, `8`, or `C`) | `0`  | `K5012 order_already_closed`                                             |
| Request account differs from original order account              | order             | `8`                                     | `1`  | `K5006 order_not_found`                                                  |
| Engine cannot find original order or account differs             | Simulation engine | `8`                                     | `1`  | `K5006 order_not_found`                                                  |
| Engine determines original order is terminal                     | Simulation engine | Original status                         | `0`  | `K5012 order_already_closed`                                             |
| Market does not support replacement (default for China A-shares) | Simulation engine | Original status                         | `99` | `K5008 replace_not_supported`                                            |
| Attempt to replace the price of a market order                   | Simulation engine | Original status                         | `99` | `K5011 replace_field_conflict market order price cannot be replaced`     |
| Invalid replacement price                                        | Simulation engine | Original status                         | `99` | `K5005 invalid_price ...`                                                |
| Replacement quantity does not exceed CumQty                      | Simulation engine | Original status                         | `99` | `K5004 invalid_quantity new qty {new_qty} must exceed cum qty {cum_qty}` |
| Invalid replacement quantity (board lot or maximum)              | Simulation engine | Original status                         | `99` | `K5004 invalid_quantity ...`                                             |
| Engine cannot process cancel/replace request                     | order             | Status in order index                   | `99` | `K6003 downstream_unavailable engine unavailable`                        |

If order cannot find the original order for a cancel/replace request, it cannot identify the market and therefore cannot determine Tag 49. In this case it does not generate 35=9; it returns an envelope Reject (`K5006 order_not_found ...`) to account, which notifies the client with `Reject`.

## 6. ExecType/OrdStatus and Quantity Fields

| Scenario                                                            | 150 | 39                                       | 38                 | 14              | 151       | Other fields                                                                                                        |
|---------------------------------------------------------------------|-----|------------------------------------------|--------------------|-----------------|-----------|---------------------------------------------------------------------------------------------------------------------|
| Order acknowledged                                                  | `0` | `0`                                      | Order quantity     | `0`             | `= 38`    | `6=0`                                                                                                               |
| New order rejected                                                  | `8` | `8`                                      | Order quantity     | `0`             | `0`       | `58`, `103`; `6=0`                                                                                                  |
| Partial fill                                                        | `F` | `1`                                      | Order quantity     | Cumulative fill | `38 − 14` | `31`, `32`                                                                                                          |
| Full fill                                                           | `F` | `2`                                      | Order quantity     | `= 38`          | `0`       | `31`, `32`                                                                                                          |
| Cancel successful                                                   | `4` | `4`                                      | Order quantity     | Cumulative fill | `0`       | `11` is the cancel request's `C` ClOrdID; `41` the original `N` ClOrdID; canceled quantity = `38 − 14`              |
| Replace successful                                                  | `5` | `0` (no fills) or `1` (partially filled) | New order quantity | Cumulative fill | `38 − 14` | `11` is the replace request's `R` ClOrdID; `41` the original `N` ClOrdID; for a price change, `44` is the new price |
| IOC/FOK remainder canceled, unmarketable IOC/FOK, or DAY expiration | `C` | `C`                                      | Order quantity     | Cumulative fill | `0`       | `58` explains the event; expired quantity = `38 − 14`                                                               |

Quantity invariants:

- **Active** (150=`0`; 150=`F` with 39=`1`; or 150=`5`): `151 = 38 − 14`, equivalently `38 = 14 + 151`.
- **Terminal** (150=`F` with 39=`2`; 150=`4`; or 150=`C`): `151 = 0` and `14 ≤ 38`; the unfilled terminal quantity is `38 − 14` (zero for a full fill). Except for a full fill, terminal reports do **not** satisfy `38 = 14 + 151`.
- **Rejected** (150=`8`): `14 = 0`, `151 = 0`, and Tag 38 is the original order quantity.
- `dialect::check_quantities` checks a decoded 35=8 against these rules. It treats a `4`, `C`, `8`, or `3` in either Tag 150 or Tag 39 as terminal and requires `151 = 0` and `14 ≤ 38`. All other combinations, including a full fill F/2, require `38 = 14 + 151`. A violation returns `DialectError::QtyMismatch` (reason code `invalid_value`).
- account runs `check_quantities` on every 35=8. A report that fails is stored only in the report cache and is not applied to order state or risk managements. Neither `validate_report` nor `decode_report` checks quantity relationships itself.

Tag 58 text for 150=C:

| 58                                        | Scenario                                                                                                          |
|-------------------------------------------|-------------------------------------------------------------------------------------------------------------------|
| `IOC remainder expired`                   | Remainder canceled after a partial IOC fill                                                                       |
| `FOK order cannot be fully filled`        | FOK cannot be filled in full immediately, so the entire order is canceled; FOK never partially fills              |
| `no executable price`                     | IOC/FOK has no executable price because a reference price exists but does not satisfy the limit                   |
| `DAY order expired at end of trading day` | DAY order remained active at the trading-day rollover; this report's Tags 17 and 34 belong to the new trading day |

Other rules:

- The dialect generates only the Tag 150/39 combinations above. For logging, the parser also recognizes FIX 4.4 Tag 150 values `3`, `6`, `A`, `D`, `E`, and `H` and Tag 39 values `3`, `6`, `A`, and `E`, but kunlun never emits them.
- FIX 4.2 Tag 150=`1` (Partial fill) and 150=`2` (Fill) are **not accepted**. Every fill uses 150=`F`, with Tag 39 distinguishing partial from full fills. `decode_report` returns `invalid_value` for 150=`1` or `2`.
- After a successful replace, the new quantity must exceed CumQty; therefore LeavesQty is always positive for 150=5.
- China A-shares do not support order replacement (`replace_supported = false` in market parameters). Every replace request receives 35=9 with 434=2, 102=99, and `K5008`.

## 7. Price Format

Prices are represented internally as `(mantissa, scale)` (`market::Price`, value = `mantissa × 10^-scale`) without floating-point arithmetic.

**Output (`format_price`/`format_scaled`)**

- The number of decimal places is exactly `scale`: `(108345, 5)` → `1.08345`, `(151234, 3)` → `151.234`, and `(168800, 2)` → `1688.00`.
- When `scale = 0`, no decimal point is emitted. Values below 1 receive a leading zero (`(5, 3)` → `0.005`). Scientific notation, thousands separators, and whitespace are not used.
- Market price precision comes from market parameters: FX defaults to `price_scale = 5`, with JPY quote currencies set to 3 via `quote_ccy_scales`; therefore EURUSD has five decimal places and USDJPY has three. China A-shares use two decimal places. Individual instruments may override this with `symbol_scales`.
- Tag 44 preserves the price sent by the client: its scale equals the client's scale, subject only to the price being an integer multiple of the tick size. The number of decimal places may therefore differ from market precision (for example, EURUSD `1.0834`). Tag 31 is the engine-determined fill price (the configured reference price, or the order price when no reference is configured). Compare numeric values, not strings.

**Parsing (`parse_price`/`parse_scaled`)**

| Rule                                                                                               | Example                                                                              |
|----------------------------------------------------------------------------------------------------|--------------------------------------------------------------------------------------|
| Optional sign followed by an integer part and, optionally, one decimal point and a fractional part | `1.08345` → `(108345, 5)`; `+7` → `(7, 0)`; `-0.05` → `(-5, 2)`                      |
| `scale` equals the number of fractional digits in the string                                       | `1688.00` → `(168800, 2)` and `1688` → `(1688, 0)`; the values are numerically equal |
| Digits are required on both sides of a decimal point                                               | `.5` and `5.` are invalid                                                            |
| Only one decimal point is allowed                                                                  | `1.2.3` is invalid                                                                   |
| Scientific notation, whitespace, thousands separators, and other characters are not allowed        | `1e5`, ` 1`, and `1,000` are invalid                                                 |
| At most 18 fractional digits                                                                       | `0.1234567890123456789` is invalid                                                   |
| Value must fit in `i64`                                                                            |                                                                                      |

**Tag 6 AvgPx**

- No fills: `6=0`, decoded as no average price.
- All fill prices are numerically equal: emit that fill price directly with the same scale.
- Different fill prices: `average_price` computes `Σ(price × quantity) / Σquantity`. Prices are first aligned to the greatest input scale. The result uses `greatest scale + 4` decimal places, capped at 18, and is truncated toward zero. For example, `1.08340 × 1` and `1.08350 × 2` produce `1.083466666` (nine places); `1688.00 × 100` and `1689.00 × 200` produce `1688.666666` (six places).

## 8. Rejection Reasons (Tags 103 and 58)

**103 OrdRejReason**（`engine::ord_rej_reason`）

| Value | Meaning                | Currently generated                                    |
|-------|------------------------|--------------------------------------------------------|
| `0`   | Broker/Exchange option | No                                                     |
| `1`   | Unknown symbol         | No                                                     |
| `3`   | Order exceeds limit    | Yes: quantity exceeds market parameter `max_order_qty` |
| `5`   | Unknown order          | No                                                     |
| `6`   | Duplicate order        | No                                                     |
| `99`  | Other                  | Yes: all other rejections                              |

**58 Text**

Tag 58 on rejection reports (150=8 and 35=9) always begins with a rejection code:

```text
K{code:04} {slug}[ {description}]
```

- `code` is the four-digit `RejectCode`; `slug` is its snake_case name from `RejectCode::fix_text()`. See [error codes](../error-codes.md) for their meanings. The optional description is free-form English text.
- Receivers identify the code from the token before the first space: `K` followed by four digits. Branch on the code or slug; do not parse the descriptive text.

150=8 generation scenarios:

| Scenario                                                                       | Producer          | 58                                                                          | 103  |
|--------------------------------------------------------------------------------|-------------------|-----------------------------------------------------------------------------|------|
| Quantity is zero                                                               | order pre-check   | `K5004 invalid_quantity qty must be positive`                               | `99` |
| Quantity exceeds the market's per-order maximum                                | order pre-check   | `K5004 invalid_quantity qty {quantity} exceeds max {maximum}`               | `3`  |
| Quantity is not a board-lot multiple (China A-share buy orders use 100 shares) | order pre-check   | `K5004 invalid_quantity qty {quantity} is not a multiple of lot {lot_size}` | `99` |
| Limit price is not positive                                                    | order pre-check   | `K5005 invalid_price limit price must be positive`                          | `99` |
| Price is not an integer multiple of the tick size                              | order pre-check   | `K5005 invalid_price price {price} is not a multiple of tick {tick_size}`   | `99` |
| Market order has no reference price                                            | order pre-check   | `K5005 invalid_price market order requires a reference price`               | `99` |
| Session checking is enabled and the market is not accepting orders             | order pre-check   | `K5009 market_halted market is closed`                                      | `99` |
| Engine cannot accept the new order                                             | order             | `K6003 downstream_unavailable engine unavailable`                           | `99` |
| Chaos mode selects the order for rejection                                     | Simulation engine | `K5010 risk_rejected simulated reject`                                      | `99` |

After order restarts, the engine reruns pre-checks on accepted new orders that have not received any report. In that case, the engine generates any pre-check rejection with the same Tags 58 and 103.

## 9. Deduplication

**Deduplication key**

- The key is (49, 56, 34). All three values remain unchanged on replay (`43=Y`), allowing duplicates to be detected.
- `dialect::dedup_key(49, 56, 34)` packs the three values into a `u64`, using the same scheme as `risk_management::exchange_reply_seq`:

```text
h   = FNV-1a 32-bit (offset basis 0x811c_9dc5; prime 0x0100_0193, or 16777619)
      applied to bytes(49) ‖ b'|' ‖ bytes(56)
key = (1 << 63) | ((h & 0x7fff_ffff) << 32) | (34 & 0xffff_ffff)
```

  Bit 63 is always 1, and the low 32 bits contain Tag 34 directly for easy journal inspection.

- Examples calculated by `dedup_key`:

| 49           | 56           | 34 | Deduplication key    |
|--------------|--------------|----|----------------------|
| `KUNLUN-FX`  | `KUNLUN-ORD` | 1  | `0x894B0CE400000001` |
| `KUNLUN-FX`  | `KUNLUN-ORD` | 2  | `0x894B0CE400000002` |
| `KUNLUN-CNA` | `KUNLUN-ORD` | 2  | `0xA85E144800000002` |

- Tag 34 resets to 1 each trading day, so the key is unique only within a trading day. Persisted deduplication sets must be partitioned by trading day.

**account**

- Trading day: for 35=8, use the date embedded in Tag 17. Because 35=9 has no Tag 17, convert Tag 60 using the market parameters identified by Tag 49; treat an unrecognized Tag 49 as FX.
- Store deduplication sets by trading day and retain the latest three trading days. Rebuild them from the report-cache WAL at startup.
- Skip previously seen keys and increment the duplicate counter; do not reapply them to order state or risk controls.

**Client**

- dispatch sends each report to **every** session bound to the account. Each session receives the same frame with the same `reply_seq`.
- A single session may also receive duplicates. When order replays with `43=Y`, reply allocates a new `reply_seq`; when an inter-service channel retransmits, the same frame with the same `reply_seq` may arrive again.
- Clients therefore **must not deduplicate on `reply_seq`**. Deduplicate on (49,56,34) plus the trading day, which 35=8 can obtain from Tag 17.
- `43=Y` only means the message may be a replay, not that the client necessarily received it before; the original may have been lost in transit. On receipt of `43=Y`, check the deduplication set and process it normally if unseen.
- `kunlun-cli` parses with `decode_report` and deduplicates on `(trading_day, dedup_key)` in an in-process set. It obtains the trading day from Tag 17; for 35=9, which has no Tag 17, it converts Tag 60 using the market rollover rule identified by Tag 49, falling back to Tag 60's UTC date if Tag 49 is unrecognized. It marks duplicates `[duplicate]` and replays `[43=Y]`.

## 10. Ingress Validation and Decoding

### 10.1 reply Ingress Validation (`validate_report`)

After receiving a K6a payload, reply first checks whether the source IP is in `[intake] allowed_peers`. For a disallowed peer it does not inspect the payload and writes the original bytes to the dead-letter queue with `peer_not_allowed`. It then performs the checks below in order. Any failure is written to the dead-letter queue and committed normally without allocating a `reply_seq`.

| Order | Check                                                                  | Reason code on failure     |
|------|-----------------------------------------------------------------------|----------------------------|
| 1    | First payload byte is `0x01` (FixReport)                               | `unsupported_payload_kind` |
| 2    | Begins with `8=FIX.4.4<SOH>`                                          | `parse_error`              |
| 3    | Ends in SOH; final seven bytes are `10=nnn<SOH>`; preceding byte is SOH | `parse_error`              |
| 4    | CheckSum is correct                                                    | `parse_error`              |
| 5    | Second field is `9=`, numeric, and equals the actual BodyLength        | `parse_error`              |
| 6    | Tag 35 is present                                                      | `missing_tag`              |
| 7    | Tag 35 is `8` or `9`                                                   | `unsupported_msgtype`      |
| 8    | Tags 49, 56, and 34 are present                                       | `missing_tag`              |
| 9    | Tag 34 is a decimal integer                                            | `invalid_value`            |
| 10   | Tag 57 is present and contains four alphanumeric characters           | `missing_57_or_1`          |
| 11   | Tag 1 is present and contains seven digits                            | `missing_57_or_1`          |
| 12   | Tag 37 is present                                                      | `missing_tag`              |
| 13   | For 35=8, Tags 17, 150, and 39 are present                            | `missing_tag`              |
| 14   | For 35=8, Tags 150 and 39 are valid FIX 4.4 values; FIX 4.2 Tag 150=`1`/`2` is rejected | `invalid_value` |
| 15   | Tags 57 and 1 resolve to an account through `InlineTagResolver`       | `missing_57_or_1`          |

reply checks only these conditions. Downstream `decode_report` validates all other field ranges and determines whether quantities and prices can be parsed. See [error codes §6](../error-codes.md#6-reply-dead-letter-reason-codes) for dead-letter files and reason codes.

### 10.2 Additional `decode_report` Requirements

account and client tools use `decode_report` to decode FIX into `ExecReport`/`CancelReject`. In addition to checks 2–14 in §10.1, it requires:

| Scope | Requirement                                                    | Failure                    |
|------|---------------------------------------------------------------|---------------------------|
| Common | Tag 37 is a decimal u64                                      | `invalid_value`           |
| 35=8 | Tags 11, 55, 54, 40, 59, and 38 are present                    | `missing_tag`             |
| 35=8 | Tag 54 is `1` or `2`; Tag 40 is `1` or `2`; Tag 59 is `0`, `3`, or `4`; Tag 38 is a u64 | `invalid_value` |
| 35=8 | Tags 14, 151, and 32, when present, are integers (missing means 0); Tag 103, when present, is an integer | `invalid_value` |
| 35=8 | Tags 44, 31, and 6, when present, follow §7 parsing rules (`6=0` means no average price) | `invalid_value` |
| 35=8 | Tag 207, when present, is `XSHG` or `XSHE`                       | `invalid_value`           |
| 35=9 | Tags 11, 39, and 434 are present                                | `missing_tag`             |
| 35=9 | Tag 39 is recognized; Tag 434 is `1` or `2`; Tag 102, when present, is an integer (missing means 0) | `invalid_value` |
| 35=8 | Market can be identified as described below                      | `invalid_value` (Tag 49)  |

If Tag 60 cannot be parsed, decoding does not fail and substitutes zero. Tags 41 and 58 may be omitted. Quantity relationships among Tags 38, 14, and 151 are not checked here; consumers separately call `check_quantities` (§6).

**Market-identification order**

1. Tag 49 `KUNLUN-FX` means FX; `KUNLUN-CNA` means China A-shares.
2. Otherwise, Tag 207 `XSHG` or `XSHE` means China A-shares.
3. Otherwise, inspect Tag 55: a six-digit symbol prefixed by `60`, `68`, `00`, or `30` means China A-shares; six uppercase letters whose first and last three characters are distinct ISO 4217 currencies mean FX. The `90` and `20` B-share prefixes do not imply the A-share market.
4. If none applies, return `invalid_value`.

Because 35=9 has neither Tag 207 nor Tag 55, it can identify the market only from Tag 49. An unrecognized Tag 49 is treated as FX without error; the market is used only to calculate the trading day for deduplication. Consequently, after `[report] sender_comp_id_*` is customized, the trading day for 35=9 is always calculated using the FX rollover rule.

## 11. Examples

Every example below follows `dialect::encode_exec_report`/`encode_cancel_reject` and passes `validate_report` and `decode_report`, including correct BodyLength and CheckSum values. Common settings: account `A001` + `0000001`, with default Tags 49 and 56. FX trading days are calculated in `America/New_York` and China A-share trading days in `Asia/Shanghai`; both resolve to `20260105` at the example times. ClOrdIDs are illustrative: real tokens depend on the deployment's key and the trading day ([client-v1 §3.2](client-v1.md#32-server-assigned-clordid)).

| Order (Tag 37) | New order (`N`) | Later request                   |
|----------------|-----------------|---------------------------------|
| `5000101`      | `NQxK53ULPunV`  | Cancel `CY2GMxgq9fe5` (§11.8)   |
| `5000102`      | `NBudFJhwuOZc`  |                                 |
| `5000103`      | `Nfu9eB0Tw4Bk`  | Replace `RGUaqCk8aj56` (§11.5)  |
| `5000201`      | `NqUF4pwVPVb3`  | Replace `R2zkidrNUT9L` (§11.10) |
| `5000202`      | `Nv9F55QlgxN4`  | Cancel `Cif6DRdHEmK6` (§11.4)   |
| `5000203`      | `NsHbGvrzXHCX`  |                                 |

### 11.1 FX New-Order Acknowledgment

Buy 250,000 EURUSD at a 1.08345 limit, DAY. Tags 150=0/39=0, `151 = 38`, and `6=0`; Tag 11 is the order's `N` ClOrdID.

```text
8=FIX.4.4|9=232|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=1|52=20260105-14:30:00.125|57=A001|1=0000001|37=5000101|11=NQxK53ULPunV|17=F202601050000000001|150=0|39=0|55=EURUSD|54=1|38=250000|40=2|44=1.08345|59=0|14=0|151=250000|6=0|60=20260105-14:30:00.120|10=174|
```

BodyLength 232, CheckSum 174, deduplication key `0x894B0CE400000001`.

### 11.2 FX Full Fill

The same order fills completely at 1.08340 in one execution. Tags 150=F/39=2; Tags 31 and 32 appear only on fill reports; `14 = 38` and `151 = 0`.

```text
8=FIX.4.4|9=259|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=2|52=20260105-14:30:00.324|57=A001|1=0000001|37=5000101|11=NQxK53ULPunV|17=F202601050000000002|150=F|39=2|55=EURUSD|54=1|38=250000|40=2|44=1.08345|59=0|14=250000|151=0|6=1.08340|31=1.08340|32=250000|60=20260105-14:30:00.320|10=204|
```

BodyLength 259, CheckSum 204, deduplication key `0x894B0CE400000002`.

### 11.3 China A-Share Partial Fill (Including Tag 207)

Buy 300 shares of 600519 at a 1688.00 limit; 100 shares fill. Tag 49=`KUNLUN-CNA`, Tag 207=`XSHG`, prices use two decimal places, and `151 = 38 − 14 = 200`.

```text
8=FIX.4.4|9=262|35=8|49=KUNLUN-CNA|56=KUNLUN-ORD|34=2|52=20260105-01:35:00.214|57=A001|1=0000001|37=5000201|11=NqUF4pwVPVb3|17=A202601050000000002|150=F|39=1|55=600519|207=XSHG|54=1|38=300|40=2|44=1688.00|59=0|14=100|151=200|6=1688.00|31=1688.00|32=100|60=20260105-01:35:00.210|10=037|
```

BodyLength 262, CheckSum 037, deduplication key `0xA85E144800000002`.

### 11.4 Successful Cancel

Buy 1,000 shares of 000001 (Tag 207=`XSHE`) at a 12.34 limit, then cancel after 300 shares fill. Tag 37 identifies the original order, Tag 11 is the cancel request's ClOrdID `Cif6DRdHEmK6`, and Tag 41 is the original order's ClOrdID `Nv9F55QlgxN4`. Tag 38 remains the 1,000-share order quantity, Tag 14=300, Tag 151=0, and canceled quantity = `38 − 14 = 700`.

```text
8=FIX.4.4|9=255|35=8|49=KUNLUN-CNA|56=KUNLUN-ORD|34=5|52=20260105-01:40:00.053|57=A001|1=0000001|37=5000202|11=Cif6DRdHEmK6|41=Nv9F55QlgxN4|17=A202601050000000005|150=4|39=4|55=000001|207=XSHE|54=1|38=1000|40=2|44=12.34|59=0|14=300|151=0|6=12.34|60=20260105-01:40:00.050|10=226|
```

BodyLength 255, CheckSum 226, deduplication key `0xA85E144800000005`.

### 11.5 Successful Replace

Sell 500,000 USDJPY at a 151.234 limit (three decimal places), then increase the order quantity to 800,000 after 200,000 fills. Tag 11 is the replace request's ClOrdID `RGUaqCk8aj56`, Tag 41 the original order's ClOrdID `Nfu9eB0Tw4Bk`, Tag 39=1 because the order is partially filled, Tag 38 is the new order quantity, and `151 = 800000 − 200000`. Later fills of this order carry `11=RGUaqCk8aj56` and no Tag 41.

```text
8=FIX.4.4|9=259|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=8|52=20260105-14:32:10.052|57=A001|1=0000001|37=5000103|11=RGUaqCk8aj56|41=Nfu9eB0Tw4Bk|17=F202601050000000008|150=5|39=1|55=USDJPY|54=2|38=800000|40=2|44=151.234|59=0|14=200000|151=600000|6=151.234|60=20260105-14:32:10.050|10=103|
```

BodyLength 259, CheckSum 103, deduplication key `0x894B0CE400000008`.

### 11.6 New-Order Rejection

A China A-share buy order for 150 shares is rejected by the order pre-check because it is not a multiple of the 100-share board lot. Tag 38 is the order quantity, Tags 14=0, 151=0, and 6=0; Tag 58 begins with `K5004 invalid_quantity`, and Tag 103=99.

```text
8=FIX.4.4|9=304|35=8|49=KUNLUN-CNA|56=KUNLUN-ORD|34=6|52=20260105-01:41:00.002|57=A001|1=0000001|37=5000203|11=NsHbGvrzXHCX|17=A202601050000000006|150=8|39=8|55=600519|207=XSHG|54=1|38=150|40=2|44=1688.00|59=0|14=0|151=0|6=0|60=20260105-01:41:00.000|58=K5004 invalid_quantity qty 150 is not a multiple of lot 100|103=99|10=219|
```

BodyLength 304, CheckSum 219, deduplication key `0xA85E144800000006`.

### 11.7 IOC Remainder Canceled

Buy 300,000 EURUSD IOC at a 1.08350 limit. After 120,000 fills (Tag 34=4, not shown), the remaining 180,000 is canceled. Tag 38 remains the order quantity, Tag 14=120000, Tag 151=0, expired quantity = `38 − 14 = 180,000`, and Tag 58 is an explanation without an error code.

```text
8=FIX.4.4|9=263|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=5|52=20260105-14:31:05.212|57=A001|1=0000001|37=5000102|11=NBudFJhwuOZc|17=F202601050000000005|150=C|39=C|55=EURUSD|54=1|38=300000|40=2|44=1.08350|59=3|14=120000|151=0|6=1.08340|60=20260105-14:31:05.210|58=IOC remainder expired|10=226|
```

BodyLength 263, CheckSum 226, deduplication key `0x894B0CE400000005`.

### 11.8 35=9 Cancel Rejection

A cancel request (ClOrdID `CY2GMxgq9fe5`) for the fully filled order in Example 2. Tag 41 is that order's ClOrdID `NQxK53ULPunV`, Tag 39=2 (original order status), Tag 434=1 (cancel), Tag 102=0 (too late), and Tag 58=`K5012 order_already_closed`. A 35=9 message has no Tag 17.

```text
8=FIX.4.4|9=195|35=9|49=KUNLUN-FX|56=KUNLUN-ORD|34=9|52=20260105-14:33:00.012|57=A001|1=0000001|37=5000101|11=CY2GMxgq9fe5|41=NQxK53ULPunV|39=2|434=1|102=0|58=K5012 order_already_closed|60=20260105-14:33:00.010|10=184|
```

BodyLength 195, CheckSum 184, deduplication key `0x894B0CE400000009`.

### 11.9 Replay with 43=Y

Replay version of Example 2: Tags 49, 56, and 34 and the body (including Tags 17 and 60) remain unchanged; `43=Y` is added, Tag 52 is updated to the replay time, and Tags 9 and 10 are recalculated. The deduplication key matches Example 2.

```text
8=FIX.4.4|9=264|35=8|49=KUNLUN-FX|56=KUNLUN-ORD|34=2|43=Y|52=20260105-14:35:00.000|57=A001|1=0000001|37=5000101|11=NQxK53ULPunV|17=F202601050000000002|150=F|39=2|55=EURUSD|54=1|38=250000|40=2|44=1.08345|59=0|14=250000|151=0|6=1.08340|31=1.08340|32=250000|60=20260105-14:30:00.320|10=194|
```

BodyLength 264, CheckSum 194, deduplication key `0x894B0CE400000002`.

### 11.10 China A-Share Replace Rejected (Market Does Not Support Replacement)

A replace request (ClOrdID `R2zkidrNUT9L`) for the order in Example 3. Tag 41 is that order's ClOrdID `NqUF4pwVPVb3`, Tag 434=2 (replace), Tag 102=99, Tag 58=`K5008 replace_not_supported`, and Tag 39 is the original order's current status, 1.

```text
8=FIX.4.4|9=198|35=9|49=KUNLUN-CNA|56=KUNLUN-ORD|34=7|52=20260105-01:42:00.001|57=A001|1=0000001|37=5000201|11=R2zkidrNUT9L|41=NqUF4pwVPVb3|39=1|434=2|102=99|58=K5008 replace_not_supported|60=20260105-01:42:00.000|10=016|
```

BodyLength 198, CheckSum 016, deduplication key `0xA85E144800000007`.
