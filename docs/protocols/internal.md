# Internal Protocols (K2, K4–K19, K22–K31)

This document defines wire formats and protocol-layer behavior between kunlun services. For the client-facing protocol, see [`client-v1.md`](client-v1.md); for FIX execution-report content, see [`fix-dialect.md`](fix-dialect.md); for the complete system JSON protocol (ranges, control, directory, launcher, emergency channel, administration interface), see [`../../services/system/PROTOCOL.md`](../../services/system/PROTOCOL.md). The manager-app's frames and JSON operations on K24 are defined in [`client-v1.md`](client-v1.md); the trading App's update frames on K29 in [`update-v1.md`](update-v1.md).

---

## 1. Connection Overview

Deployment: gateway runs on the Gateway host (for example, `192.0.2.10`); dispatch, account, reply, system, data, and position run on the Middle Office host (for example, `198.51.100.20`); order and quote run on the Trading Platform host (for example, `203.0.113.30`).

| Link | Direction (client → server) | Server address (default) | Format | Channel label | Ack model | slot_count | Server role | Client role |
|---|---|---|---|---|---|---|---|---|
| K2 | gateway → dispatch relay | `198.51.100.20:8080` | 32-byte RelayHeader + transparent client frame v1 | — | — | — | — | — |
| K4 | dispatch → account | `127.0.0.1:9101` | envelope + `wire::link` | `account_link` | Cumulative | 1 | `account ` | `dispatch` |
| K5 | account → order | `203.0.113.30:9999` | envelope + `wire::order` | `order_forward` | Resend (retain for 30,000 ms) | 2 | `order   ` | `account ` |
| K6a | order → reply | `198.51.100.20:4880` | envelope + `[0x01][FIX]` | `reply_intake` | Cumulative | 2 | `reply   ` | `order   ` |
| K6b | reply → dispatch | `127.0.0.1:9102` | envelope + `[0x06][Ver=11]` | `reply_dispatch` | Cumulative | 1 | `dispatch` | `reply   ` |
| K7 | account → system | `127.0.0.1:7777` | envelope + `[kind][JSON]` (ranges, the risk baseline, control, the `trading` directory view) | `system` | Cumulative | 1 | `system  ` | `account ` |
| K10 | reply → system | `127.0.0.1:7777` | envelope + `[kind][JSON]` | `system` | Cumulative | 1 | `system  ` | `reply   ` |
| K8 | system → order | `203.0.113.30:9999` (same port as K5) | Six-byte Ver=6 heartbeat | — | — | — | — | — |
| K9 | system → child service | `127.0.0.1:9101`/`9102`/`4880` | TCP-connect readiness probe | — | — | — | — | — |
| K11 | account, dispatch → data | `127.0.0.1:9110` | envelope + `[0x10][LogBatch JSON]` | `data_log` | Cumulative | 1 (2 from another host) | `data    ` | `account ` / `dispatch` |
| K12 | system → data queries | `127.0.0.1:9110` (shared with K11) | envelope + `[0x11][DataQuery JSON]` with the `system_*` kinds and the instrument master kinds (`cna_instrument_days`, `cna_instruments`); reply: result JSON | `system_store` (shared with K28) | Cumulative | 1 | `data    ` | `system  ` (the gateway's bar and instrument master queries are K23) |
| K13 | system → data | `127.0.0.1:9110` | TCP-connect readiness probe | — | — | — | — | — |
| K14 | reply → position | `127.0.0.1:9120` | envelope + `[0x06][Ver=11]` (the K6b bytes) | `reply_position` | Cumulative | 1 | `position` | `reply   ` |
| K15 | dispatch → position | `127.0.0.1:9120` (shared with K14) | envelope + `[0x12][u64 session_id][client Query]` or `[0x19][u64 session_id][client TargetSet]`; reply: client `QueryResponse` frames | `position_query` | Cumulative | 1 | `position` | `dispatch` |
| K16 | system → position | `127.0.0.1:9120` | TCP-connect readiness probe | — | — | — | — | — |
| K17 | position → data | `127.0.0.1:9110` (shared with K11) | envelope + `[0x13][PositionBatch JSON]` (positions, PnL, and `target_events`) | `position_data` | Cumulative | 1 | `data    ` | `position` |
| K18 | position → quote | `203.0.113.30:9130` (position `[quote] addr`) | envelope + `[0x15][QuoteControl JSON]` (reply: `QuoteControlAck` JSON) and server push `[0x16][QuoteEventBatch JSON]`; with `[quote] source = "service"`, `[0x14][QuoteRequest JSON]` (reply: `QuoteResponse` JSON) | `position_quote` | Cumulative | 2 | `quote   ` | `position` |
| K19 | order → quote | `127.0.0.1:9130` (order `[quote_link] addr`) | envelope + `[0x15]` control; server push `[0x16]` | `order_quote` | Cumulative | 1 | `quote   ` | `order   ` |
| K22 | gateway → quote | `203.0.113.30:9130` (gateway `[market] quote_addr`) | envelope + `[0x15]` control (with `features: ["instruments"]` when the gateway's `[instruments]` is on); server push `[0x16]` | `gateway_quote` | Cumulative | 1 (2 from another host) | `quote   ` | `gateway ` |
| K23 | gateway → data; position → data | `198.51.100.20:9110` (gateway `[bars] data_addr`, `[instruments] data_addr` and `[fills] data_addr`, one channel when they are equal; shared with K11); position: its `[bars]` address, by default that of K17 | envelope + `[0x11][DataQuery JSON]`; reply: `BarsPage`, `InstrumentsPage` or `FillsPage` JSON (position: `cna_bars` only, §11.6) | `gateway_data` (gateway); `position_bars` (position) | Cumulative | 2 (gateway); 1 (position) | `data    ` | `gateway ` / `position` |
| K24 | gateway → system manager relay | `198.51.100.20:7778` (gateway `[manager] system_addr`, system `[manager] bind`) | 32-byte RelayHeader + transparent client frame v1 manager frames (§17) | — | — | — | — | — |
| K25 | dispatch → system | `127.0.0.1:7777` (dispatch `[directory] system_addr`) | envelope + `[kind][JSON]`: `subscribe_directory`, `0x06` push, `0x07` ack (the `auth` view, §18); `subscribe_announcements`, `0x08` push, `0x09` ack on the same connection (system announcements, §18.4) | `system` | Cumulative | 1 | `system  ` | `dispatch` |
| K26 | position → system | `127.0.0.1:7777` (position `[directory] system_addr`) | envelope + `[kind][JSON]`: `subscribe_directory`, `0x06` push, `0x07` ack with `txn_results` (the `funding` view, §18) | `system` | Cumulative | 1 | `system  ` | `position` |
| K27 | system → position | `127.0.0.1:9120` (system `[position_query] addr`; shared with K14) | envelope + `[0x17][PositionAdminQuery JSON]`; reply: `PositionAdminAnswer` JSON (§19) | `position_admin` | Cumulative | 1 | `position` | `system  ` |
| K28 | system → data | `127.0.0.1:9110` (system `[store] data_addr`; shared with K11) | envelope + `[0x18][StoreRequest JSON]`; reply: `OpenReply` / `WriteReply` / `StatusReply` JSON (§20) | `system_store` | Cumulative | 1 | `data    ` | `system  ` |
| K29 | gateway → system client-update relay | `198.51.100.20:7780` (gateway `[client_update] system_addr`, system `[client_update] bind`) | 32-byte RelayHeader + transparent client frame v1 update frames ([`update-v1.md`](update-v1.md)) | — | — | — | — | — |
| K30 | account → quote | `203.0.113.30:9130` (account `[calendar] quote_addr`) | envelope + `[0x15]` control with `features: ["calendar"]` and no symbol; server push `[0x16]` (calendar events only) (§22) | `account_quote` | Cumulative | 2 | `quote   ` | `account ` |
| K31 | system → quote | `203.0.113.30:9130` (system `[quote_admin] addr`) | envelope + `[0x1A][QuoteAdminQuery JSON]`; reply: `QuoteAdminAnswer` JSON (§12.12, §23) | `quote_admin` | Cumulative | 2 | `quote   ` | `system  ` |

- A role is eight ASCII bytes, right-padded with spaces (`0x20`). It is carried in Handshake/HandshakeAck to verify that the connection reached the intended service.
- Channel parameters (ack model, slot count, heartbeat, backoff, and others) are set by `[redundant_channel.defaults]` and `[redundant_channel.overrides.<label>]` in each service configuration. The table shows default deployment values.
- All integer fields are big-endian unless explicitly marked **LE** (little-endian).
- kunlun-quote's listener (`[listener] bind`, default `127.0.0.1:9130`, `0.0.0.0:9130` in the templates) serves K18,
  K19, K22, K30, and K31 (the read-only admin queries `0x1A`, §12.12), and admits the sources of
  `[listener] allowed_peers` (the order host itself, the proxy host, the gateway host); K18, K30, and K31 come from the
  proxy host. `[redundant_channel.overrides.quote_intake]` sets its acknowledgment batching. kunlun-data's listener serves
  K23 only when `[ingest] bind` is reachable from the gateway host and `allowed_peers` lists it. K28 and K12 are
  admitted only from `[system_store] allowed_peers` (default loopback).
- K24 and K29 are the only links into kunlun-system that cross hosts: system's manager listener (`0.0.0.0:7778` in the
  templates) admits relayed connections from `[manager] allowed_peers` (the gateway host) and direct connections from
  loopback, and its client-update listener (`0.0.0.0:7780`) does the same with `[client_update] allowed_peers`.
  Outbound, kunlun-system reaches the order host with K8 (order) and K31 (quote).
- K21 is kunlun-quote's HTTP requests to the external sources it is configured with, outside the envelope protocol:
  the K-line endpoints, and with `[markets.cna.instruments] enabled` the instrument master's list and ex-dividend
  endpoints (no defaults; none with the templates). There is no K20.

---

## 2. RedundantChannel envelope

K4, K5, K6a, K6b, K7, K10, K11, K14, K15, K17, K18, K19, K22, K23, K30, and K31 use `RedundantChannel<TcpTransport>` on the client side and the envelope wire format in `kunlun_common::redundant_envelope_tcp`. Servers use `kunlun_common::redundant_tcp_server`; order's K5 ingress independently implements the same wire behavior (§5.4).

### 2.1 Outer Frame

```text
[u32 BE total_len][u8 0xC4][u8 0x01][u8 kind][u16 BE cid_len][cid][u64 LE seq][u32 BE payload_len][payload]
```

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 4 | `u32` BE | `total_len` | Bytes following this field; excludes the field itself; `17..=268435456` (256 MiB) |
| 4 | 1 | `u8` | `magic` | `0xC4` |
| 5 | 1 | `u8` | `version` | `0x01` |
| 6 | 1 | `u8` | `kind` | `FrameKind`; see §2.2 |
| 7 | 2 | `u16` BE | `cid_len` (L) | `0` (no channel ID) or `16` |
| 9 | L | bytes | `channel_id` | 16 bytes (UUID v4) |
| 9+L | 8 | `u64` **LE** | `seq` | Interpreted according to `kind` |
| 17+L | 4 | `u32` BE | `payload_len` (P) | Maximum 64 MiB; must equal `total_len - 17 - L` |
| 21+L | P | bytes | `payload` | Business payload for `Request`; inner control frame for every other kind (§2.3) |

`total_len = 17 + L + P`. If the fifth byte is not `0xC4`, the receiver treats the peer as not speaking the envelope protocol and closes the connection.

### 2.2 `kind` (`FrameKind`)

| Value | Name | Direction | Outer `cid` | Outer `seq` | `payload` |
|---|---|---|---|---|---|
| `0x00` | `Request` | client → server | Present | Channel sequence number (starts at 1) | Business payload itself, with no additional inner frame |
| `0x01` | `ProcessReply` | server → client | Present | Corresponding request sequence; server push uses `0x8000_0000_0000_0000 \| n` | Inner ProcessReply |
| `0x02` | `CumulativeAck` | server → client | Present | 0 | Inner CumulativeAck |
| `0x03` | `Handshake` | client → server | Present | 0 | Inner Handshake |
| `0x04` | `HandshakeAck` | server → client | Present | 0 | Inner HandshakeAck |
| `0x05` | `Heartbeat` | client → server | Absent | 0 | Inner Heartbeat |
| `0x06` | `HeartbeatAck` | server → client | Absent | 0 | Inner HeartbeatAck |
| `0x07` | `Nack` | server → client | Present | 0 | Inner Nack |
| `0x08` | `Reject` | server → client | Present | Rejected sequence number | Inner Reject |

A kind received in the wrong direction (for example, a server receiving `CumulativeAck`) is ignored.

### 2.3 Inner Control Frame

For a control kind, `payload` is a complete inner frame encoded by `kunlun_common::uds_mux_protocol`. It begins with a two-byte magic value, one-byte version `0x04`, and one-byte kind. Sequence and time fields in the inner frame are **LE**; length and count fields are BE.

| Inner frame | Bytes | Length |
|---|---|---|
| Handshake | `[C3 FE][04][03][cid 16][u64 LE client_last_acked][role 8][u16 BE shard_id]` | 38 |
| HandshakeAck | `[C3 FD][04][04][cid 16][u64 LE server_last_acked][role 8][u8 status][u16 BE err_len][err]` | 39 + E |
| CumulativeAck | `[C3 F2][04][02][cid 16][u64 LE ack_up_to]` | 28 |
| Nack | `[C3 F3][04][07][cid 16][u16 BE count][count × u64 LE seq]` | 22 + 8n |
| Reject | `[C3 F4][04][08][cid 16][u64 LE seq][u16 BE reason_len][reason UTF-8]` | 30 + R |
| ProcessReply | `[C3 F1][04][01][cid 16][u64 LE seq][u8 status][u32 BE payload_len][payload]` | 33 + P |
| Heartbeat/HeartbeatAck | `[C3 FC][04][05 or 06][u64 LE client_ts][u64 LE server_ts]` | 20 |

- `shard_id`: `0xFFFF` means unsharded.
- HandshakeAck `status`: `0x00` accepted; `0x01` rejected, with the reason in `err`.
- HandshakeAck `server_last_acked`: greatest contiguous sequence committed for the channel, not merely received. It is scoped by channel ID and shared across connections; K5 (order) always sends 0.
- ProcessReply `status`: `0x00` OK; `0x01` ERR, with error text in `payload`.
- Nack `count` is capped at 1024; Reject `reason` and HandshakeAck `err` are capped at 1024 bytes.
- Heartbeat `client_ts` is the sender's Unix time in milliseconds and `server_ts` is 0. HeartbeatAck echoes `client_ts` and fills `server_ts` with the server's Unix time in milliseconds.

### 2.4 Channel Sequence Numbers and Handshake

- **Channel ID**: at startup, each client channel instance generates a random 16-byte UUID v4 shared by all slots (primary and redundant connections) in the channel. The server keys sequence state by channel ID, so sequence numbers continue rather than reset when the client switches or reconnects.
- **seq**: the client assigns every `Request` a sequence number starting at 1 and incrementing by 1 across all slots. Retransmission preserves the same number. `RedundantChannel::send` returns the allocated number so callers can correlate later acknowledgments. The `AckTicket` returned by `send_with_ack` directly tracks the request's final result (`Acked`, `Rejected`, or `Dropped`) and continues to identify the same request after sequence rebasing.
- **Handshake**: after establishing each TCP connection, the client sends Handshake with the channel ID, `client_last_acked`, role, and shard ID, then immediately begins sending `Request` frames without waiting for HandshakeAck. When HandshakeAck arrives under the Cumulative model with `server_last_acked > 0`, the client treats queued items with sequence numbers `<= server_last_acked` as acknowledged. `server_last_acked` and every subsequent `CumulativeAck` always mean the greatest contiguous sequence committed by that channel. The server sequencer and in-flight barrier are scoped by channel ID, and all of a client's primary, redundant, and reconnected connections share one commit position. A new connection therefore cannot cause the client to remove requests that the business layer is still processing. After reconnecting, the client retransmits all unacknowledged items; the server sequencer classifies repeats as Dedup.
- **Server classification** (`ChannelSequencer`, stored globally by channel ID):

| Received `seq` | Classification | Behavior |
|---|---|---|
| First sequence for this channel | Establish baseline on first sight | Process immediately and use this number as the baseline |
| `= last + 1` | Process | Pass to the business layer |
| `<= last` | Dedup | Silently ignore the duplicate caused by retransmission or gap filling |
| `> last + 1` | Gap | Do not process; return `Nack` listing sequence numbers in `[last+1, seq)`, capped at 1024 |

  Establishing a baseline on first sight lets a restarted server, whose in-memory sequence state was cleared, resume from a client's high sequence number without getting stuck on a Gap. The tradeoff is that the server cannot detect a missing sequence at the instant it restarts.
- **Client receives Nack**: on the same connection, retransmit queued items in order whose sequence numbers are at least the smallest missing number. If the requested sequence is no longer in the queue (sequence desynchronization), rebase and continue or enter degraded state so `send` fails, according to channel configuration. Items that may already have been sent on another connection are not retransmitted; instead, notify the business layer with `RejectNotifier::on_dropped(reason = "seq_desync_rebase")`.
- **Heartbeat**: a server receiving an envelope Heartbeat returns HeartbeatAck. The `RedundantChannel` client does not proactively send envelope Heartbeat frames; channel `heartbeat_*` settings do not generate them. Connection liveness is detected through read/write errors and TCP keepalive, probing every 10 seconds after 30 seconds idle.

### 2.5 Ack Models

| Model | Server response | Client pending queue | Users |
|---|---|---|---|
| `Cumulative` | Proactively return `CumulativeAck{ack_up_to}`; return `Nack` for a gap | Retain until covered by `ack_up_to`; retransmit every unacknowledged item in order after reconnecting or switching slots | K4, K6a, K6b, K7, K10, K11, K14, K15, K17, K18, K19, K22, K23 |
| `Resend { retention_ms }` | Return `Nack` for a gap and `Reject` for a business rejection; may also return `CumulativeAck` to let the client clear items early | Retain for `retention_ms`; if not requested by the server during that interval, consider processed and remove. Notify the business layer with `on_dropped(reason = "outbox_retention_expired")` if an item expires without ever reaching the wire | K5 |
| `FireAndForget` | None required | Remove immediately after sending | Not used by internal links |

`CumulativeAck` semantics: `ack_up_to = K` guarantees that the server business layer has finished and committed every sequence `<= K`. The server sends an acknowledgment every `ack_batch_size` commits (default 16) or every `ack_batch_interval_ms` (default 5 ms). When business work runs concurrently and commit order differs from sequence order, `K` never advances past an uncommitted sequence. This barrier spans every connection in the channel; a commit on a new connection cannot advance `K` past a smaller sequence still running on an old connection. Each connection has a periodic flush that sends an update whenever that connection's last ack trails the channel commit position. Thus, even when a commit occurs on a connection that has closed, another live connection can deliver the progress to the client.

When all slots are disconnected, `send` fails immediately without entering the pending queue; the caller decides whether to reject the order or retry.

### 2.6 Query/Reply and Server Push

- **Query/reply**: the client sends `Request` through `send_request(payload, timeout)`. After processing, the server returns `ProcessReply` through `commit_with_reply(seq, status, payload)`, with both outer and inner `seq` equal to the request sequence, while also advancing the ack. The client correlates the waiting request by sequence; `status = 0x01` returns an error. K7/K10 range allocation and subscription, K15 position queries and target changes, the quote service's control requests and queries (K18, K19, K22; §12), and data queries (K23; §11) use this pattern.
- **Server push**: through a connection's push handle, the server proactively sends `ProcessReply` with `seq = 0x8000_0000_0000_0000 | n`, where `n` is the channel push counter starting at 1, and `status = 0x00`. The high bit prevents collisions with request sequences. A client passes a `ProcessReply` that does not match a pending request to `ServerPushHandler`. Pushes are neither acknowledged nor retransmitted. Delivery first uses the connection that owns the push handle; if it has closed, delivery uses the channel's newest live connection, so the handle remains valid across client reconnects. Push fails when no connection is live. Replies from `commit_with_reply` and `Reject` use the same routing rule. K4 downstream traffic, K7 order-halt pushes, and the market events of the quote service (K18, K19, K22; §12.4) use this pattern.

### 2.7 Business Rejection (`Reject`, Resend Model)

- A server returns `Reject{seq, reason}` to indicate that the sequence was received but rejected and will not be processed. The client does not retransmit it.
- The client retrieves the original payload for that sequence from the pending queue, accepting only the item sent on that same connection, and passes it to `RejectNotifier::on_reject(seq, payload, reason)`. If not found, `payload` is `None`.
- On a given connection, `Reject` is always written before any `CumulativeAck` that covers its sequence.

### 2.8 Commit Timing

An acknowledgment covers a server-side `Request` only after the business layer calls `commit(seq)` or `commit_with_reply`. Rules:

1. **Commit only after processing**: commit after the cache write completes, the item enters the next queue, or the decision to discard is final. kunlun-data commits a K11 payload only after its rows are committed to the database or written to its spool (§10.4).
2. **Commit upstream only after downstream ack**: a forwarding node waits for downstream confirmation before committing upstream, preserving end-to-end at-least-once delivery:
   - dispatch: after forwarding a K6b report to account through K4 `ReplyForward`, commit the K6b sequence only after account's K4 ack covers its K4 sequence.
   - reply: after forwarding a K6a report to dispatch through K6b, commit the K6a sequence only after dispatch's K6b ack covers its K6b sequence.
3. **Commit parse failures**: commit messages with unparseable payloads, disallowed source IPs, or failed content validation, scheduling them after earlier forwarded items when necessary. Otherwise the cumulative ack would stop at that message and stall the channel.
4. **Commit duplicates**: when the business layer detects an already-seen idempotency key, commit the duplicate normally.

### 2.9 Channel Configuration

| Label | Link | Ack model | slot_count | Notes |
|---|---|---|---|---|
| `account_link` | K4 | Cumulative | 1 | Same host; configured under `[account_link]` on dispatch |
| `order_forward` | K5 | Resend, `resend_retention_ms = 30000` | 2 | Cross-host; slot count comes from account's order endpoint configuration. With multiple shards, select a channel by account hash |
| `reply_intake` | K6a | Cumulative | 2 | Cross-host; both slots connect to the same address |
| `reply_dispatch` | K6b | Cumulative | 1 | Same host |
| `system` | K7, K10 | Cumulative | 1 | Same host; one per process |
| `data_log` | K11 | Cumulative (forced) | 1 | Same host; 2 for a sender on another host. Any other `ack_model` is replaced by cumulative with a warning (§10.4) |
| `data_query` | — | Cumulative | 1 | Label reserved for data's query path; no service opens a channel with it (system's K12 queries use `system_store`, the K23 queries of the gateway `gateway_data` and of position `position_bars`) |
| `reply_position` | K14 | Cumulative | 1 | Same host |
| `position_query` | K15 | Cumulative | 1 | Same host |
| `position_data` | K17 | Cumulative (forced) | 1 | Same host; shares the K11 listener |
| `position_quote` | K18 | Cumulative (forced) | 2 | Cross-host; one slot unless configured |
| `order_quote` | K19 | Cumulative (forced) | 1 | Same host |
| `gateway_quote` | K22 | Cumulative (forced) | 1 | One slot unless configured; 2 when kunlun-quote runs on another host |
| `gateway_data` | K23 | Cumulative (forced) | 2 | Cross-host; two slots unless configured |
| `position_bars` | K23 | Cumulative (forced) | 1 | Same host; one slot unless configured; opened with position's `[bars] enabled` |
| `system_store` | K28, K12 | Cumulative (forced) | 1 (forced) | Same host; system keeps one write set in flight; set on both system and data (`[redundant_channel.overrides.system_store]`) |
| `position_admin` | K27 | Cumulative (forced) | 1 (forced) | Same host; configured on system |
| `account_quote` | K30 | Cumulative (forced) | 2 | Cross-host; follows `[redundant_channel.defaults]` unless configured; `slot_count = 0` is refused |
| `quote_admin` | K31 | Cumulative (forced) | 2 | Cross-host; configured on system; follows `[redundant_channel.defaults]` unless configured; `slot_count = 0` is refused while `[quote_admin] enabled` |
| `quote_intake` | K18, K19, K22, K30, K31 (server side) | — | — | kunlun-quote's listener; only `ack_batch_size` and `ack_batch_interval_ms` apply |

### 2.10 Examples

Every example below uses channel ID `5A 1C 2E 7F 90 3B 4D 61 8A 52 C3 0E 6F 11 24 35`.

Handshake (client role `dispatch`, `client_last_acked = 0`, `shard_id = 0xFFFF`):

```text
00 00 00 47 C4 01 03 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 00 00 00 26 C3 FE 04 03 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 64 69 73 70 61 74 63 68 FF FF
```

（75 bytes）

HandshakeAck (server role `account `, `server_last_acked = 0`, accepted):

```text
00 00 00 48 C4 01 04 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 00 00 00 27 C3 FD 04 04 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 61 63 63 6F 75 6E 74 20 00 00 00
```

（76 bytes）

Request (`seq = 1`, payload is K4 `Hello`; see §4.5):

```text
00 00 00 3F C4 01 00 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 01 00 00 00 00 00 00
00 00 00 00 1E 7E 00 00 00 00 00 00 00 00 00 00
00 00 00 00 00 00 00 00 00 01 23 45 67 89 AB CD
EF 00 02
```

（67 bytes）

```text
00 00 00 3F                                       total_len = 63
C4 01                                             magic, version
00                                                kind = Request
00 10                                             cid_len = 16
5A 1C 2E 7F 90 3B 4D 61 8A 52 C3 0E 6F 11 24 35   channel_id
01 00 00 00 00 00 00 00                           seq = 1 (LE)
00 00 00 1E                                       payload_len = 30
7E 00 … 00 02                                     payload = K4 Hello (30 bytes)
```

CumulativeAck (`ack_up_to = 1`):

```text
00 00 00 3D C4 01 02 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 00 00 00 1C C3 F2 04 02 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 01 00 00 00 00 00 00
00
```

（65 bytes）

Nack (missing 5 and 6):

```text
00 00 00 47 C4 01 07 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 00 00 00 00 00 00
00 00 00 00 26 C3 F3 04 07 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 00 02 05 00 00 00 00
00 00 00 06 00 00 00 00 00 00 00
```

（75 bytes）

Reject (`seq = 7`, reason `K5002 unknown_market unknown market: symbol=ABC123`):

```text
00 00 00 71 C4 01 08 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 07 00 00 00 00 00 00
00 00 00 00 50 C3 F4 04 08 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 07 00 00 00 00 00 00
00 00 32 4B 35 30 30 32 20 75 6E 6B 6E 6F 77 6E
5F 6D 61 72 6B 65 74 20 75 6E 6B 6E 6F 77 6E 20
6D 61 72 6B 65 74 3A 20 73 79 6D 62 6F 6C 3D 41
42 43 31 32 33
```

（117 bytes）

Server push (first push, `seq = 0x8000000000000001`, payload is K4 `HelloAck`):

```text
00 00 00 4E C4 01 01 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 01 00 00 00 00 00 00
80 00 00 00 2D C3 F1 04 01 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 01 00 00 00 00 00 00
80 00 00 00 00 0C FE 03 0F ED CB A9 87 65 43 21
00 02
```

（82 bytes）

Heartbeat (`client_ts = 1700000000000`) and HeartbeatAck (`server_ts = 1700000000002`):

```text
00 00 00 25 C4 01 05 00 00 00 00 00 00 00 00 00
00 00 00 00 14 C3 FC 04 05 00 68 E5 CF 8B 01 00
00 00 00 00 00 00 00 00 00
```

（41 bytes）

```text
00 00 00 25 C4 01 06 00 00 00 00 00 00 00 00 00
00 00 00 00 14 C3 FC 04 06 00 68 E5 CF 8B 01 00
00 02 68 E5 CF 8B 01 00 00
```

（41 bytes）

---

## 3. K2: gateway → dispatch Relay

For each Internet client it accepts, after completing the TLS handshake and reading the initial `Login`, gateway opens a TCP connection to dispatch's relay ingress (`[relay] bind`, default `0.0.0.0:8080`). It writes a 32-byte RelayHeader and the client's `Login` frame in one operation, then forwards client frame v1 in both directions; the market-data requests it serves itself (`[market]`, `[bars]`) never reach dispatch (§3.2). Implementation: `kunlun_common::wire::relay`, shared by gateway encoding and dispatch decoding.

### 3.1 RelayHeader

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 4 | ASCII | `magic` | `KLRH` (`4B 4C 52 48`) |
| 4 | 1 | `u8` | `version` | `1` |
| 5 | 1 | `u8` | `ip_family` | `4` for IPv4; `6` for IPv6 |
| 6 | 16 | bytes | `client_ip` | IPv4 occupies offsets 6–9 and offsets 10–21 must be zero; IPv6 uses all 16 bytes |
| 22 | 2 | `u16` | `client_port` | Client source port |
| 24 | 8 | `u64` | `accept_ts_ms` | Unix time in milliseconds when gateway accepted the client |

- Fixed at 32 bytes with no length field. An IPv4-mapped address received by a dual-stack listener (`::ffff:a.b.c.d`) is always normalized to IPv4 (`ip_family = 4`).
- dispatch validates magic, version, IP family, and IPv4 padding. Any mismatch closes the connection and attributes the failure to gateway's IP.

Golden vector (`127.0.0.1:12345`, `accept_ts_ms = 0x0000018F3C2A1B00` = 1714701343488; the `wire::relay` unit test validates encoding and decoding against these same bytes):

```text
4B 4C 52 48 01 04 7F 00 00 01 00 00 00 00 00 00
00 00 00 00 00 00 30 39 00 00 01 8F 3C 2A 1B 00
```

（32 bytes）

```text
4B 4C 52 48                                   magic = "KLRH"
01                                            version = 1
04                                            ip_family = IPv4
7F 00 00 01                                   client_ip = 127.0.0.1
00 00 00 00 00 00 00 00 00 00 00 00           padding (must be zero)
30 39                                         client_port = 12345
00 00 01 8F 3C 2A 1B 00                       accept_ts_ms
```

### 3.2 Behavior

1. dispatch's relay ingress accepts connections only from `[relay] allowed_peers` (gateway IPs); it silently rejects other sources.
2. Within `[relay] handshake_timeout_ms` (default 10,000 ms from accept), dispatch reads the complete 32-byte header and checks the **client IP** in the header against the blocklist.
3. The first frame that follows must be password `Login` (`kind = 1`).
4. Thereafter, gateway validates each client → dispatch frame length (`1..=max_frame_bytes`) and rejects a second `Login` by closing both ends. Completion in either direction closes both ends.
   - With `[market]` and `[bars]` both off, it forwards all other frames verbatim without parsing them, and the dispatch → client direction is a raw byte copy.
   - With either on, the gateway answers market-data requests itself and never forwards them: with `[market]` the whole family `0x20..=0x2F` (types it does not serve, `0x22 BarsRequest` included while `[bars]` is off, get a local `Reject 4004`), with `[bars]` alone only `0x22 BarsRequest`. Every other frame is forwarded verbatim. Toward the client it reads dispatch's output as whole frames and merges them with its own frames (answers, bar pages, the latest value of each subscribed symbol, notices): a ready dispatch frame is written first and never cut, the gateway's frames go between whole frames, and values of the same symbol replace each other while they wait. The first `LoginResponse` from dispatch tells the gateway whether the connection is logged in. Message formats: [client-v1](client-v1.md); the gateway's links to quote and data are K22 (§12) and K23 (§11).
5. Each Internet client maps to one K2 connection; the session lifetime matches the K2 connection lifetime.

---

## 4. K4: dispatch ↔ account (`wire::link`)

- dispatch is the client (role `dispatch`); account is the server (role `account `; `[account_link] bind` defaults to `127.0.0.1:9101`).
- Upstream (dispatch → account): the output of `LinkUp::encode()` is used directly as the envelope `Request` payload.
- Downstream (account → dispatch): account sends `LinkDown::encode()` through server push (§2.6) with `status = 0x00`.
- Implementation: `kunlun_common::wire::link`.

### 4.1 Upstream `LinkUp`

```text
[u8 kind][u64 session_id][11B full_account][body]
```

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 1 | `u8` | `kind` | See the table below |
| 1 | 8 | `u64` | `session_id` | dispatch session ID; 0 for a message not associated with a session |
| 9 | 11 | Account | `full_account` | Eleven `0x00` bytes when no account applies |
| 20 | … | | `body` | Depends on `kind` |

| `kind` | Name | `session_id` | `full_account` | `body` |
|---|---|---|---|---|
| `0x01` | `SessionOpened` | This session | Account bound to the session | `SessionInfo` (below) |
| `0x02` | `SessionClosed` | This session | Account bound to the session | `[u8 reason]` (`CloseReason`) |
| `0x10` | `NewOrder` | Source session | Order account | Client `NewOrder` payload ([client-v1 §4.2](client-v1.md#42-neworder-0x10)) |
| `0x11` | `Cancel` | Source session | Order account | Client `Cancel` payload |
| `0x12` | `Replace` | Source session | Order account | Client `Replace` payload |
| `0x13` | `Query` | Source session | Query account | Client `Query` payload |
| `0x20` | `ReplyForward` | 0 | Account owning the report | Ver=11 frame verbatim through end (§6.3) |
| `0x7E` | `Hello` | 0 | 11 × `0x00` | `[u64 boot_id][u16 protocol_version]` |
| `0x7F` | `Heartbeat` | 0 | 11 × `0x00` | `[u64 ts_ms]` |

`SessionInfo`:

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 1 | `u8` | `origin` | `1` relay (Internet); `2` is reserved for another session origin; other values are a format error |
| 1 | 1 | `u8` | `ip_family` | `4` or `6` |
| 2 | 4 or 16 | bytes | `ip` | Client IP; for Internet clients, the real address from the K2 header |
| 6 or 18 | 2 | `u16` | `port` | Client port |
| Following | 8 | `u64` | `opened_ms` | Session open time in Unix milliseconds |
| Following | 1 + U | `str8` | `user_id` | Empty string for Internet clients (`U = 0`) |

`CloseReason`:

| Value | Name | Description |
|---|---|---|
| `1` | `ClientClosed` | Client disconnected |
| `2` | `Timeout` | Idle timeout |
| `3` | `SlowConsumer` | Slow consumer disconnected |
| `4` | `ProtocolError` | Protocol error |
| `5` | `Shutdown` | Service shutdown |
| `0xFF` | `Other` | Other, such as an administrative block; all unknown values are treated as `Other` |

### 4.2 Downstream `LinkDown`

```text
[u8 kind][u8 target_type][target][body]
```

| `target_type` | `target` | Recipient |
|---|---|---|
| `1` Session | `u64 session_id` | Specified session |
| `2` Account | 11B `full_account` | Every session bound to the account |
| `3` All | None | Every session |

| `kind` | Name | `body` | Client `msg_type` |
|---|---|---|---|
| `0x81` | `OrderStatus` | Client `OrderStatus` payload | `0x91` |
| `0x82` | `QueryResponse` | Client `QueryResponse` payload | `0x92` |
| `0x83` | `Reject` | Client `Reject` payload | `0x93` |
| `0x84` | `Notification` | Client `Notification` payload | `0x94` |
| `0xFE` | `HelloAck` | `[u64 boot_id][u16 protocol_version]` | Not forwarded |
| `0xFF` | `HeartbeatAck` | `[u64 ts_ms]` | Not forwarded |

The downstream business `body` is byte-for-byte identical to the client payload. dispatch substitutes the corresponding client `msg_type` to build the client frame and fans it out by `target`; the frame is encoded once and shared across sessions. dispatch handles `HelloAck`/`HeartbeatAck` itself, with `target` set to `All`.

account downstream targets: `OrderStatus`, cancel/replace `Reject`, and `QueryResponse` target the source `Session`; market order-halt/resume `Notification` targets `All`. An order of account's off-hours queue gets its queued `OrderStatus` (`'A'`) on the source `Session` and every later `OrderStatus` (`'0'`, `'8'`, `'4'`, `'C'`) on `Account`, with `client_ref` 0: the source session may have closed before the release, and every session of the account sees the order ([client-v1 §7.2](client-v1.md#72-orderstatus)). dispatch delivers an `Account` target to every session bound to the account, as for execution reports.

### 4.3 Rules

- **Account consistency**: the header account for `NewOrder`, `Cancel`, `Replace`, or `Query` must be present and match the account in the body. Both encoder and decoder check this; a mismatch is format error `4005`.
- **Unknown kind**: upstream accepts only `0x01`, `0x02`, `0x10..=0x13`, `0x20`, `0x7E`, and `0x7F`; downstream accepts only `0x81..=0x84`, `0xFE`, and `0xFF`. Other values produce `UnknownType`. Trailing bytes after the body are a format error.
- **Hello/HelloAck**: whenever K4 establishes a new connection (each new Handshake), dispatch sends `Hello{boot_id, protocol_version = LINK_PROTOCOL_VERSION}`. `boot_id` is a random `u64` generated at each dispatch startup. dispatch retransmits every `hello_retry_ms` (default 2,000 ms) until `HelloAck` arrives. account returns `HelloAck` with its own `boot_id` and `LINK_PROTOCOL_VERSION`. dispatch considers account ready only after receiving `HelloAck`. If `HelloAck.boot_id` differs from the previous value, meaning account restarted or connected for the first time, dispatch resends `SessionOpened` for every live session.
- **Protocol version**: `LINK_PROTOCOL_VERSION` is `3`. K4 carries client order frames unchanged, so both ends must use the same client frame layout. account answers only a `Hello` of its own version; for any other version it logs `account.link: hello.version.mismatch` and sends no `HelloAck`. dispatch treats the link as ready only after a `HelloAck` of its own version; a `HelloAck` of another version is logged (`dispatch.link: hello.ack.version.mismatch`) and ignored. A dispatch and an account built from different releases therefore never exchange orders: clients receive `Reject 6003` "account temporarily unavailable".
- **Send prerequisites**: orders, queries, and `ReplyForward` may be sent only after readiness (receipt of a matching `HelloAck`); `Hello` and `SessionClosed` require only a connection. When account is unavailable, dispatch returns `Reject 6003` to the client and does not buffer the order.
- **Correlation**: downstream `OrderStatus` and `Reject` bodies carry the `client_ref` of the request they answer ([client-v1 §3.1](client-v1.md#31-identifiers)); the `Reject` frames dispatch builds itself echo it the same way. dispatch does no ClOrdID handling: account assigns every ClOrdID (§5.1).
- **Session before order**: dispatch sends `SessionOpened` before returning `LoginResponse` to the client. If account is not ready, it defers the message but guarantees delivery before that session's first order. `SessionClosed` is sent only for a session whose `SessionOpened` was sent.
- **Heartbeat**: account responds to `Heartbeat(ts)` with `HeartbeatAck(ts)`. Channel-layer logic determines connection liveness; dispatch does not rely on this message.
- **Downstream delivery**: account retains the push handle for the connection that carried the most recent upstream message and updates it on every upstream receipt. If no handle is available or a push fails, the downstream message is dropped without retransmission; the client recovers through a query.
- **Commit**: account commits each upstream message only after processing: after an order enters its shard queue or is rejected; after every query response is delivered; after `ReplyForward` is written to cache and WAL and deduplicated; and after the response to `Hello`/`Heartbeat` is delivered. Decode failures and requests from IPs outside `allowed_peers` are committed immediately.

### 4.4 `encode_framed`

`LinkUp::encode_framed()`/`LinkDown::encode_framed()` prepend `[u32 BE len]`, where `len` excludes its own four bytes, for transports without an outer length. `decode_framed` requires `len != 0` and an exact match with the remaining byte count. Envelope transport always uses the unframed `encode()`.

### 4.5 Examples

`Hello` (`boot_id = 0x0123456789ABCDEF`, `protocol_version = 2`):

```text
7E 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
00 00 00 00 01 23 45 67 89 AB CD EF 00 02
```

（30 bytes）

The same message using `encode_framed()`:

```text
00 00 00 1E 7E 00 00 00 00 00 00 00 00 00 00 00
00 00 00 00 00 00 00 00 01 23 45 67 89 AB CD EF
00 02
```

（34 bytes）

`SessionOpened` (`session_id = 0x006553F100000001`, relay, `127.0.0.1:50000`, `opened_ms = 1700000000120`):

```text
01 00 65 53 F1 00 00 00 01 41 30 30 31 30 30 30
30 30 30 31 01 04 7F 00 00 01 C3 50 00 00 01 8B
CF E5 68 78 00
```

（37 bytes）

`SessionClosed`（`SlowConsumer`）：

```text
02 00 65 53 F1 00 00 00 01 41 30 30 31 30 30 30
30 30 30 31 03
```

（21 bytes）

`NewOrder` (body matches [client-v1](client-v1.md) §10.2):

```text
10 00 65 53 F1 00 00 00 01 41 30 30 31 30 30 30
30 30 30 31 41 30 30 31 30 30 30 30 30 30 31 00
00 00 01 01 06 45 55 52 55 53 44 01 02 00 00 00
00 00 00 01 A7 39 05 00 00 00 00 00 01 86 A0
```

（63 bytes）

`Heartbeat`：

```text
7F 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
00 00 00 00 00 00 01 8B CF E5 68 00
```

（28 bytes）

`ReplyForward` (`reply_seq = 1`; for brevity, FIX contains only `8=FIX.4.4<SOH>`):

```text
20 00 00 00 00 00 00 00 00 41 30 30 31 30 30 30
30 30 30 31 0B 00 00 00 00 00 01 41 30 30 31 30
30 30 30 30 30 31 38 3D 46 49 58 2E 34 2E 34 01
```

（48 bytes）

Downstream `HelloAck` (`target = All`, `boot_id = 0x0FEDCBA987654321`, `protocol_version = 2`):

```text
FE 03 0F ED CB A9 87 65 43 21 00 02
```

（12 bytes）

Downstream `OrderStatus` (`target = Session(0x006553F100000001)`, body matches client-v1 §10.8):

```text
81 01 00 65 53 F1 00 00 00 01 41 30 30 31 30 30
30 30 30 30 31 00 00 00 00 00 00 03 E9 0C 4E 59
45 5A 4C 74 51 32 6B 6F 58 62 00 00 00 01 30 00
00 00 06 0A 24 18 25 38 55 00 08 61 63 63 65 70
74 65 64
```

（67 bytes）

Downstream `Reject` (`target = Session`, body matches client-v1 §10.9):

```text
83 01 00 65 53 F1 00 00 00 01 17 71 10 00 00 00
06 00 0C 72 61 74 65 20 6C 69 6D 69 74 65 64
```

（31 bytes）

Downstream `Notification` (`target = All`, `MarketHalted`, FX):

```text
84 03 00 02 01 00 00 01 8B CF E5 68 00 00 00
```

（15 bytes）

Encoding for `target = Account` (using `HeartbeatAck` to demonstrate the target field):

```text
FF 02 41 30 30 31 30 30 30 30 30 30 31 00 00 01
8B CF E5 68 00
```

（21 bytes）

---

## 5. K5: account → order (`wire::order`)

- account is the client (role `account `, label `order_forward`, Resend model); order is the server (role `order   `, `[order] bind` defaults to `0.0.0.0:9999`).
- The output of `OrderRequest::encode()` is used directly as the envelope `Request` payload; the first byte is the message type.
- Implementation: `kunlun_common::wire::order`.

### 5.1 Message Format

`OrderNew` (`0x01`):

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 1 | `u8` | `type` | `0x01` |
| 1 | 8 | `u64` | `order_id` | Order ID; must not be 0 |
| 9 | 11 | Account | `full_account` | |
| 20 | 1 | `u8` | `cl_len` (C) | `12` for account-assigned ClOrdIDs; the decoder accepts `1..=20` |
| 21 | C | ASCII | `client_order_id` | The order's `N` ClOrdID assigned by account (FIX Tag 11) |
| 21+C | 1 | `u8` | `market` | `0` let order infer; `1` FX; `2` China A-shares (preserves client value) |
| 22+C | 1 | `u8` | `symbol_len` (S) | `1..=16` |
| 23+C | S | ASCII | `symbol` | |
| 23+C+S | 1 | `u8` | `side` | |
| 24+C+S | 1 | `u8` | `ord_type` | |
| 25+C+S | 1 | `u8` | `tif` | |
| 26+C+S | 8 | `i64` | `price_mantissa` | 0 for a market order |
| 34+C+S | 1 | `u8` | `price_scale` | |
| 35+C+S | 8 | `u64` | `qty` | |

Length = `43 + C + S`: the fields of the client `NewOrder`, with `client_ref` replaced by the ClOrdID, prefixed by `[0x01][u64 order_id]`. `client_ref` does not travel over K5.

`OrderCancel` (`0x02`):

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 1 | `u8` | `type` | `0x02` |
| 1 | 8 | `u64` | `order_id` | ID of **this cancel request**; must not be 0 |
| 9 | 8 | `u64` | `orig_order_id` | Original order ID; must not be 0 |
| 17 | 11 | Account | `full_account` | |
| 28 | 1 | `u8` | `cl_len` (C) | `12` |
| 29 | C | ASCII | `client_order_id` | ClOrdID account assigned to the cancel request (`C` prefix; FIX Tag 11) |
| 29+C | 1 | `u8` | `orig_cl_len` (O) | `12` |
| 30+C | O | ASCII | `orig_client_order_id` | `N` ClOrdID of the original new order (FIX Tag 41) |

`OrderReplace` (`0x03`): identical to `OrderCancel`, with the replace request's `R` ClOrdID in `client_order_id`, followed by `replace_change` (`[u8 1][i64 mantissa][u8 scale]` or `[u8 2][u64 qty]`).

- The client names the original order by its `order_id` only. account looks it up within the request's account and fills `orig_order_id` and `orig_client_order_id`; the latter is always the original new order's `N` ClOrdID, also after replaces.
- `client_order_id` is the ClOrdID account assigned to this message ([client-v1 §3.2](client-v1.md#32-server-assigned-clordid)): `N` plus the token of the order's `order_id` for `OrderNew`, `C` or `R` plus the token of the request's own `order_id` for `OrderCancel` and `OrderReplace`. order copies it into report Tag 11 and `orig_client_order_id` into Tag 41 without interpreting either.
- system allocates every `order_id` and `orig_order_id` from the K7 `order_id` range. New orders and cancel/replace requests share one ID space.
- String-field rules match the client protocol ([client-v1 §3](client-v1.md#3-shared-encoding-rules)); ClOrdID fields accept 1–20 printable ASCII characters excluding `=` and `|`. Trailing bytes at the end of a payload are a format error.

### 5.2 Idempotency

- `order_id` is order's idempotency key: a new order uses the order's own ID, while a cancel/replace uses the request's own ID. A repeated `order_id` caused by channel retransmission or Nack recovery is silently ignored and committed normally without generating a report.
- A cancel/replace request ID that matches any new-order ID is also a duplicate.

### 5.3 Rejection and Failure

order produces two result classes based on the acceptance stage:

| Stage | Condition | Response |
|---|---|---|
| Intake (before acceptance) | Payload parse failure, unidentified market, disabled market engine, original order not found for cancel/replace, or journal write failure | Envelope `Reject{seq, reason}` |
| After acceptance | Pre-check failure, engine unable to accept, cancel/replace rejected because the original order is terminal, and similar conditions | New order: FIX `150=8`; cancel/replace: FIX `35=9`; sent through K6a over the normal report path |

The envelope Reject `reason` begins with `RejectCode::fix_text()` in the format `K{four-digit code} {slug}`, followed by details:

| Condition | Example `reason` |
|---|---|
| Market cannot be identified | `K5002 unknown_market unknown market: symbol=ABC123` |
| Exchange cannot be identified for a China A-share symbol | `K5002 unknown_market unknown market: exchange of symbol=... cannot be determined` |
| Engine disabled | `K6003 downstream_unavailable engine cna disabled` |
| Original order not found for cancel/replace | `K5006 order_not_found orig_order_id=1001 not found` |
| Payload parse failure | `K4005 invalid_field ...`, `K4004 unsupported_message ...`, or `K5001 invalid_account ...` |
| Journal write failure | `K9000 internal_error journal write failed` |

When account receives `Reject`, it extracts the `RejectCode` from the leading `Kdddd` or `Edddd` in `reason`, falling back to `6005 forward_dropped` if parsing fails. For a new order it returns `OrderStatus '8'` to the client and releases reserved limits; for a cancel/replace it returns client `Reject`. A channel-initiated drop (`on_dropped`) always maps to `6005`.

### 5.4 order-Side Wire Behavior

order's K5 ingress is wire-compatible with `redundant_tcp_server` and also handles K8 heartbeat traffic on the same port (§8.2):

- Handshake: create without resetting the channel sequence state, then return `HandshakeAck{server_last_acked = 0, role = "order   "}`.
- `Request`: classify sequences as in §2.4, globally on the server by channel ID with baseline established on first sight. Requests on one connection are processed sequentially, not concurrently, so new, cancel, and replace requests for the same order cannot be reordered.
- On rejection, write envelope `Reject` first, with outer `seq` equal to the rejected sequence, then commit.
- Return `CumulativeAck` according to `ack_batch_size`/`ack_batch_interval_ms`. Although the Resend model does not require it, the client uses it to clear the pending queue early. The in-flight barrier is channel-scoped and shared across connections: `ack_up_to` is always the greatest contiguous committed sequence for the channel; an ack on a new connection cannot pass a sequence still processing on an old connection. A connection's periodic flush sends an update only when channel progress exceeds the last ack sent on that connection.
- Return `Nack` for Gap and `HeartbeatAck` for Heartbeat.

### 5.5 Examples

ClOrdIDs are illustrative (client-v1 §10): order 1001 is `NYEZLtQ2koXb`, cancel request 1002 is `CsGeH7LIQ9g9`, and replace request 1003 is `RA51I9hMwlSY`.

`OrderNew` (`order_id = 1001`, ClOrdID `NYEZLtQ2koXb`; other fields match client-v1 §10.2):

```text
01 00 00 00 00 00 00 03 E9 41 30 30 31 30 30 30
30 30 30 31 0C 4E 59 45 5A 4C 74 51 32 6B 6F 58
62 01 06 45 55 52 55 53 44 01 02 00 00 00 00 00
00 01 A7 39 05 00 00 00 00 00 01 86 A0
```

（61 bytes）

`OrderCancel` (request `order_id = 1002`, original order 1001, `CsGeH7LIQ9g9`/`NYEZLtQ2koXb`):

```text
02 00 00 00 00 00 00 03 EA 00 00 00 00 00 00 03
E9 41 30 30 31 30 30 30 30 30 30 31 0C 43 73 47
65 48 37 4C 49 51 39 67 39 0C 4E 59 45 5A 4C 74
51 32 6B 6F 58 62
```

（54 bytes）

`OrderReplace` (request `order_id = 1003`, original order 1001, `RA51I9hMwlSY`/`NYEZLtQ2koXb`, new price 1.08350):

```text
03 00 00 00 00 00 00 03 EB 00 00 00 00 00 00 03
E9 41 30 30 31 30 30 30 30 30 30 31 0C 52 41 35
31 49 39 68 4D 77 6C 53 59 0C 4E 59 45 5A 4C 74
51 32 6B 6F 58 62 01 00 00 00 00 00 01 A7 3E 05
```

（64 bytes）

Wrapped in envelope `Request` (`seq = 1`):

```text
00 00 00 5E C4 01 00 00 10 5A 1C 2E 7F 90 3B 4D
61 8A 52 C3 0E 6F 11 24 35 01 00 00 00 00 00 00
00 00 00 00 3D 01 00 00 00 00 00 00 03 E9 41 30
30 31 30 30 30 30 30 30 31 0C 4E 59 45 5A 4C 74
51 32 6B 6F 58 62 01 06 45 55 52 55 53 44 01 02
00 00 00 00 00 00 01 A7 39 05 00 00 00 00 00 01
86 A0
```

（98 bytes）

---

## 6. K6a/K6b: Reports

### 6.1 `PayloadKind`

When a channel must distinguish business payload types, prefix the envelope payload with a one-byte discriminator (`kunlun_common::payload_kind::PayloadKind`):

| Value | Name | Link | Following content |
|---|---|---|---|
| `0x01` | `FixReport` | K6a order → reply | One FIX 4.4 message (`35=8` or `35=9`) |
| `0x06` | `Ver11Reply` | K6b reply → dispatch | One Ver=11 frame |
| `0x10` | `LogBatch` | K11 service → data | UTF-8 JSON of one `LogBatch` (§10) |
| `0x11` | `DataQuery` | K23 gateway → data (`cna_bars`, `cna_instruments`, `cna_fills`); K12 system → data (`system_*` kinds, `cna_instrument_days`, `cna_instruments`) | UTF-8 JSON of one `DataQuery` (§11, §21); the answer is the result JSON in the reply |
| `0x12` | `PositionQuery` | K15 dispatch → position | `[u64 session_id][client Query payload]` (§14); the answer is the client `QueryResponse` frames in the reply |
| `0x13` | `PositionBatch` | K17 position → data | UTF-8 JSON of one `PositionBatch` (`kunlun_common::position::data`) |
| `0x14` | `QuoteQuery` | K18 position → quote | UTF-8 JSON of one `QuoteRequest` (§12.7); the answer is the `QuoteResponse` JSON in the reply |
| `0x15` | `QuoteControl` | K18 position, K19 order, K22 gateway, K30 account → quote | UTF-8 JSON of one `QuoteControl` (§12.2); the answer is the `QuoteControlAck` JSON in the reply |
| `0x16` | `QuoteEvent` | quote → K18, K19, K22, K30 subscribers (server push) | UTF-8 JSON of one `QuoteEventBatch` (§12.3) |
| `0x17` | `PositionAdminQuery` | K27 system → position | UTF-8 JSON of one `PositionAdminQuery` (§19); the answer is the `PositionAdminAnswer` JSON in the reply |
| `0x18` | `SystemStore` | K28 system → data | UTF-8 JSON of one `StoreRequest` (§20); the answer is the `OpenReply`, `WriteReply`, or `StatusReply` JSON in the reply |
| `0x19` | `PositionTarget` | K15 dispatch → position | `[u64 session_id][client TargetSet payload]` (§14); the answer is one client `QueryResponse` frame in the reply |
| `0x1A` | `QuoteAdminQuery` | K31 system → quote (the quote listener) | UTF-8 JSON of one `QuoteAdminQuery` (§12.12, §23); the answer is the `QuoteAdminAnswer` JSON in the reply |

Range: `0x01..=0x7F` are production types, `0x80..=0xFE` are reserved, and `0xFF` is prohibited. K4 and K5 messages carry their own types and do not use this discriminator.

### 6.2 K6a: order → reply

- order is the client (role `order   `, label `reply_intake`, Cumulative, two slots); reply is the server (role `reply   `, default `0.0.0.0:4880`).
- Payload: `[0x01][FIX]`. order encodes FIX using the report dialect ([`fix-dialect.md`](fix-dialect.md)): Tag 49 is `KUNLUN-FX` or `KUNLUN-CNA`, Tag 56 is `KUNLUN-ORD`, Tag 34 increments from 1 by `(49,56)` each trading day, and every report carries Tags 57 and 1.
- order journals and flushes a report to disk before sending it over K6a. Replays caused by unacknowledged startup records, channel drops, or sequence rebasing carry `43=Y`, preserve the initially sent Tags 49, 56, 34, 17, and 60, and update only Tag 52.
- Quantity fields use standard FIX 4.4 semantics: Tag 38 is order quantity, Tag 14 is cumulative filled quantity, and Tag 151 is remaining quantity. A terminal report has `151 = 0`; canceled or expired quantity is `38 - 14`.
- A single reply worker processes messages in receipt order: write FIX log → validate with `dialect::validate_report` → allocate `reply_seq` → send K6b. A report with a discriminator other than `0x01` or failed validation is written to the dead-letter queue, consumes no `reply_seq`, and is committed normally after earlier forwarded records. If the source IP is outside `[intake] allowed_peers`, reply neither forwards nor validates the content; it writes the original bytes to dead-letter with `peer_not_allowed`, logs a warning, increments the counter, and commits normally.
- Commit timing: each forwarded K6a sequence is committed only after its K6b acknowledgment ticket (`AckTicket`) resolves (§2.8). Coverage by dispatch's cumulative ack means acknowledged. A rejection or channel drop is logged as an error and counted in `dispatch_dropped`, then committed as well. reply waits for tickets one by one in receipt order. Dead-letter reports have no ticket and are committed after all earlier records resolve.

### 6.3 Ver=11 frame

```text
[u8 11][u48 BE reply_seq][4B fund][7B account][FIX]
```

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 1 | `u8` | `ver` | `11` |
| 1 | 6 | `u48` BE | `reply_seq` | `1..=281474976710655` (`2^48 - 1`, `MAX_REPLY_SEQ`) |
| 7 | 4 | ASCII | `fund` | Four-character fund code (= FIX Tag 57) |
| 11 | 7 | ASCII | `account` | Seven-digit account (= FIX Tag 1) |
| 18 | To end | bytes | `fix` | Original FIX bytes, unchanged; BodyLength and CheckSum are not recalculated |

- The header is fixed at 18 bytes. The frame has no length field; the outer envelope supplies it.
- reply allocates `reply_seq` from ranges requested from system through K10. system caps the `reply_seq` range at `MAX_REPLY_SEQ`. Within a range, values increase in processing order; `[reply_seq] increment_max` defaults to 1, and values greater than 1 produce a random increment in `1..=increment_max`. A reply restart always obtains a new range.
- Downstream services route by the account in the header without parsing FIX. `parse_full` validates account format.

### 6.4 K6b: reply → dispatch

- reply is the client (role `reply   `, label `reply_dispatch`, Cumulative, one slot); dispatch is the server (role `dispatch`, `[reply_ingress] bind` defaults to `127.0.0.1:9102`).
- Payload: `[0x06][Ver=11 frame]`.
- dispatch selects a lane by header account. The same account always uses one lane and is processed in order; different accounts run concurrently. For each report:
  1. Build client `ExecReport` (`[u64 reply_seq][fund][account][FIX]`) and push it on a best-effort basis to sessions bound to that account.
  2. Forward the unmodified Ver=11 frame to account through upstream K4 `ReplyForward`, regardless of whether any session is online. When account is unavailable, retry indefinitely with exponential intervals starting at 50 ms and capped by `forward_retry_max_ms` (default 2,000 ms); the lane remains blocked on this report.
  3. Send each `ReplyForward` with a K4 acknowledgment ticket (`AckTicket`). Commit the K6b sequence only after the ticket shows that account's K4 ack covers it, or after account rejects it, which logs a warning. If K4 drops the item, forward it again and wait on a new ticket; account deduplicates by `(49,56,34)`.
- If the discriminator is not `0x06`, Ver=11 parsing fails, or the source IP is outside `[reply_ingress] allowed_peers`, log and commit immediately.
- account deduplicates reports by `(49,56,34)` and commits duplicate `ReplyForward` messages normally.

### 6.5 Examples

The examples use the same `150=0` report as client-v1 §10.10 (252 FIX bytes).

Beginning of K6a payload (`[0x01]` plus the first 15 FIX bytes):

```text
01 38 3D 46 49 58 2E 34 2E 34 01 39 3D 32 32 39
```

（16 bytes）

The K6a payload is 253 bytes (1 + 252) inside an envelope `Request`.

Ver=11 header (`reply_seq = 1`, `A0010000001`):

```text
0B 00 00 00 00 00 01 41 30 30 31 30 30 30 30 30
30 31
```

（18 bytes）

Beginning of K6b payload (`[0x06]` + Ver=11 header + first five FIX bytes):

```text
06 0B 00 00 00 00 00 01 41 30 30 31 30 30 30 30
30 30 31 38 3D 46 49 58
```

（24 bytes）

The K6b payload is 271 bytes (1 + 18 + 252). See client-v1 §10.10 for the client `ExecReport` frame dispatch builds from it; `reply_seq` expands from six bytes to eight.

Header with `reply_seq = MAX_REPLY_SEQ` and empty FIX:

```text
0B FF FF FF FF FF FF 41 30 30 31 30 30 30 30 30
30 31
```

（18 bytes）

---

## 7. K7/K10: Service → system

account (K7) and reply (K10), and the directory clients of dispatch (K25) and position (K26, §18), connect through the shared `SystemClient` (`kunlun_common::system_redundant_client`, label `system`, Cumulative, one slot) to system (`[system] bind`, default `127.0.0.1:7777`, loopback only). See [`../../services/system/PROTOCOL.md`](../../services/system/PROTOCOL.md) for the full protocol; the following is a summary.

### 7.1 Kind Prefix

Byte 0 of the envelope payload is the kind, followed by UTF-8 JSON:

| First byte | Constant | Direction | Mode | Purpose |
|---|---|---|---|---|
| `0x01` | `KIND_PREFIX_QUERY` | client → system | Query/reply (`ProcessReply` returns JSON) | Range allocation (§7.2); the risk baseline of account (§7.5) |
| `0x02` | `KIND_PREFIX_HEARTBEAT` | client → system | Ack only | Heartbeat; system does not parse the content |
| `0x03` | `KIND_PREFIX_SUBSCRIBE` | client → system | Query/reply | Subscribe to control channel for per-market order halts |
| `0x04` | `KIND_PREFIX_STOP_SENDING` | system → client | Server push | Order-halt and resume push; both `stop_sending` and `resume_sending` use this kind |
| `0x05` | `KIND_PREFIX_READY` | client → system | Ack only | Report that in-flight orders have drained after an order halt |
| `0x06` | `KIND_PREFIX_DIRECTORY_PUSH` | system → client | Server push | One view of a directory publication (§18) |
| `0x07` | `KIND_PREFIX_DIRECTORY_ACK` | client → system | Ack only | The consumer's outcome of a directory push (§18) |

`0x03` carries `subscribe_control` (§7.3) or `subscribe_directory` (§18), told apart by `action`. For any other first byte, system logs a warning and acknowledges without replying. Every JSON reply includes `ok`; failure is `{"ok":false,"error":"<reason>"}`.

### 7.2 Range Allocation (`0x01`)

```json
{"action":"allocate_range","kind":"order_id","service":"kunlun-account"}
{"action":"allocate_range","kind":"reply_seq","service":"kunlun-reply"}
```

Successful reply `{"ok":true,"kind":"reply_seq","start":1,"end":1000000}`:

- Ranges are **inclusive at both ends** (`start..=end`); the default range size is 1,000,000.
- Bounds: `order_id` is `1..=9223372036854775807` and never allocates 0; `reply_seq` is `1..=281474976710655` (u48).
- system writes the range to the distribution log and calls fsync before replying. IDs do not repeat across dates or restarts, and every later range is greater than earlier ranges. A restarted requester simply obtains a new range, leaving a gap.

### 7.3 Control Channel

- Subscription: `[0x03]{"action":"subscribe_control","service":"kunlun-account"}` → `{"ok":true}`. Subscriptions are keyed by the client's channel ID; a repeated subscription overwrites the prior one. Pushes target the connection on which that client most recently sent a message, falling back to the client's newest live connection if that connection closes. The client resubscribes **after every connection is established**; `SystemClient::subscribe_reconnects()` notifies it after each connection completes its handshake. This restores order-halt state to the client after a system restart. On subscription, system immediately pushes the **complete state**: `stop_sending` with `reason = "state_sync"` and the causes of each halted market, and `resume_sending` for all others. The client uses these messages to align local flags.
- Push: `[0x04]{"action":"stop_sending","market":"fx"|"cna"|"all","reason":"schedule"|"order_stop"|"state_sync","causes":["schedule","order_stop"]}` or `[0x04]{"action":"resume_sending","market":"…"}`. Apart from the full state sync on subscription, a push occurs only when the market state or its causes change: `stop_sending` when markets halt **and again for a halted market whose causes change** (a cause added or removed), `resume_sending` when markets resume. The client applies messages in arrival order.
- ready: after receiving `stop_sending` and draining in-flight orders, send `[0x05]{"action":"ready","market":"<same market>"}`.
- Order-halt sources: the session schedule (`[markets.<market>]`) or an order heartbeat response of `Stop` (§8). Either condition halts order submission.

`stop_sending` fields:

| Field | Meaning |
|---|---|
| `market` | `fx`, `cna`, or `all`; `all` only when every market halts with the same causes, one push per market otherwise |
| `reason` | What triggered this push: `schedule`, `order_stop`, or `state_sync` |
| `causes` | Every cause holding the markets of the push, in this order: `schedule` (outside the session schedule), `order_stop` (order heartbeat `Stop`) |

`causes` is an added field: account versions that predate it ignore it. When account receives a `stop_sending` without `causes` (an earlier system), it takes the cause the `reason` names (`schedule` or `order_stop`) and counts `state_sync`, any other reason, and an absent reason as an operational halt. account treats `schedule` as a scheduled halt and every other cause as operational; a market whose session schedule account's off-hours queue owns ignores scheduled halts (`account.ctrl: schedule.halt.ignored`) and halts only for operational ones (configuration §4.13 and §8.1).

Example: A-shares closed by the schedule, then order stops, then order resumes.

```text
{"action":"stop_sending","market":"cna","reason":"schedule","causes":["schedule"]}
{"action":"stop_sending","market":"fx","reason":"order_stop","causes":["order_stop"]}
{"action":"stop_sending","market":"cna","reason":"order_stop","causes":["schedule","order_stop"]}
{"action":"resume_sending","market":"fx"}
{"action":"stop_sending","market":"cna","reason":"order_stop","causes":["schedule"]}
```

Lines 2 and 3 are one change (order stops): FX halts and A-shares gain a cause, in separate pushes because their causes differ. Lines 4 and 5 are order resuming: FX resumes, and A-shares stay halted by the schedule alone, which an account whose queue owns the A-share schedule reads as open.

### 7.4 Examples

K10 range-allocation payload (payload of envelope `Request`):

```text
01 7B 22 61 63 74 69 6F 6E 22 3A 22 61 6C 6C 6F
63 61 74 65 5F 72 61 6E 67 65 22 2C 22 6B 69 6E
64 22 3A 22 72 65 70 6C 79 5F 73 65 71 22 2C 22
73 65 72 76 69 63 65 22 3A 22 6B 75 6E 6C 75 6E
2D 72 65 70 6C 79 22 7D
```

（72 bytes）

K7 ready payload:

```text
05 7B 22 61 63 74 69 6F 6E 22 3A 22 72 65 61 64
79 22 2C 22 6D 61 72 6B 65 74 22 3A 22 61 6C 6C
22 7D
```

（34 bytes）

### 7.5 Risk Baseline (`0x01`, `risk_baseline`)

account's risk engines (architecture §4.12) start every risk day from the cash and positions kunlun-system reads from
kunlun-position at its start. account asks with `SystemClient::risk_baseline` on its K7 connection; kunlun-system
answers each request on a task of its own, so the wait never holds up range requests. Types:
`kunlun_common::risk::{RiskBaselineRequest, RiskBaselineReply}`; full rules in
[`../../services/system/PROTOCOL.md` §14](../../services/system/PROTOCOL.md#14-risk-control-k7-risk_baseline-risk-publications).

```json
{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"modes":{"cna":"shadow"},
 "service":"kunlun-account"}

{"status":"ok","day":"2026-11-10","generation":41,"funding_generation":41,"synced_us":1762732803000000,
 "markets":["cna"],
 "accounts":[{"full_account":"A0010000001","fund_code":"A001",
              "cash":[{"ccy":"CNY","cash":"1200000","margin":"0"}],
              "positions":[{"market":"cna","symbol":"600519","qty":2000,"q_open":2000}],
              "reply_seq_hwm":88123}]}
{"status":"not_ready","retry_after_ms":5000}
{"status":"unavailable","retry_after_ms":5000}
```

| Field | Meaning |
|---|---|
| `day` | The risk day: the Asia/Shanghai date of the first `scheduled` or `catch_up` publication of the day |
| `generation` | That publication; kunlun-system answers a new day only once kunlun-position acknowledged (`applied` or `stale`) a `funding` view of at least this generation, so the day's transfers are in the cash |
| `markets`, `modes` | The markets account tracks (`shadow`, `enforce`) and their modes; the answer carries positions of these markets only |
| `funding_generation` | The `funding` generation kunlun-position had acknowledged when the rows were read |
| `synced_us` | Time of the read; a position added later in the day carries its own `synced_us` |
| `accounts` | Every account kunlun-position books: cash per currency (`cash`, and `margin`, the unrealized loss of its FX positions; decimal strings) and the cash-class (`trade_class` 0) positions of `markets` (`qty` now, `q_open` at the start of the market's trading day) |
| `reply_seq_hwm` | The highest FX report sequence kunlun-position applied for the account (K27, §19); FX fills above it are not in `qty` yet. Absent when kunlun-position does not say |

| Answer | When | account |
|---|---|---|
| `ok` | The rows are stored (`risk_baseline`, one row per account and day, and one `system.baseline` `risk_setting_event` row per account and currency) | Every shard receives it (`ShardMessage::RiskBaseline`) and keeps its own accounts: `DayStarted`, or `MarketBaselineAdded` for a market added to the current day |
| `not_ready` | kunlun-position has not acknowledged the `funding` view within `[risk] baseline_ack_timeout_ms` (30,000) | Asks again after `[risk] baseline_retry_ms` (5,000) |
| `unavailable` | kunlun-position does not answer K27, or the rows cannot be stored | As `not_ready` |
| `{"ok":false,"error":…}` | An invalid request, a day older than the one kunlun-system holds, `[position_query]` or `[directory]` off, or a kunlun-system that does not know the action | Logs `account.risk: baseline.refused` and asks again after `baseline_retry_ms` |
| No answer within 60 s | The request or its answer was lost | Asks again after `baseline_retry_ms` |

- **Same day again.** A day kunlun-system already holds is answered from the stored rows, unchanged (`synced_us`
  and `generation` included), so a restart of account gets the same baseline. A request naming a market the held
  day lacks reads that market's positions then and adds them; the cash stays the morning's.
- Until the answer arrives the tracked markets refuse new orders with 6000 `risk engine not ready: baseline pending`;
  `off` markets are not affected.
- One answer is one ProcessReply: 300 accounts with 10 positions each are about 150 KB.
- account logs `account.risk: baseline.request|baseline.received|baseline.retry|baseline.refused|baseline.applied` and
  counts `risk_baseline_requests`, `risk_baseline_retries`, `risk_baseline_received`; kunlun-system logs
  `system.risk: baseline.*` and counts `system_risk_baselines_total{result}`.

---

## 8. K8: system → order Heartbeat (Ver=6)

### 8.1 Format

Fixed at six bytes (`kunlun_common::heartbeat_protocol`):

| Offset | Length | Type | Field | Description |
|---|---|---|---|---|
| 0 | 4 | `u32` BE | `len` | Always `2` |
| 4 | 1 | `u8` | `ver` | `6` |
| 5 | 1 | `u8` | `status` | See below |

| `status` | Name | Description |
|---|---|---|
| `0x00` | `Alive` | Operating normally |
| `0x01` | `Start` | Startup just completed |
| `0x02` | `Stop` | Halt order submission |
| `0x03` | `Restart` | Reserved |
| `0x04` | `Reload` | Reserved |
| `0x05` | `Drain` | Reserved |
| `0x06` | `Degraded` | Reserved |

`0x00..=0x7F` are normal statuses; `0x80..=0xFF` are reserved error statuses. An unknown value is a parse error.

### 8.2 Demultiplexing on the K5 Port

order accepts K5 and K8 on the same listener (`[order] bind`, default `0.0.0.0:9999`) and demultiplexes a new connection by its first five bytes:

| Condition | Decision |
|---|---|
| `len` in first four bytes is 0 or greater than 16 MiB | Close connection |
| Fifth byte is `0xC4` | K5 envelope connection; return the first five bytes to envelope decoding |
| Fifth byte is `6` and `len = 2` | K8 heartbeat connection |
| Fifth byte is `6` but `len != 2` | Close connection |
| Any other value | Log and close connection |

Close the connection unless five bytes arrive within `first_frame_timeout_ms` (default 30,000 ms) after establishment. After demultiplexing, the connection uses only one protocol.

### 8.3 Behavior

- system proactively connects to order at `[order_heartbeat] addr`, sends `Start` on connection, and then sends `Alive` every `interval_ms` (default 25,000 ms). After disconnection it reconnects every `reconnect_backoff_ms` (default 2,000 ms). Transmission is one-way and does not wait for a response.
- On receipt of `Start` or `Alive`, order replies with its **current status** when `[heartbeat] reply_alive` is enabled, as it is by default. During an order-halt interval, from a configured `[heartbeat.stop_times]` cutoff until that market's local date rolls, it returns `Stop`; otherwise it returns `Alive`. Other statuses are only logged.
- At each `[heartbeat.stop_times]` cutoff in the market's local time, order also proactively broadcasts one `Stop` to every heartbeat connection without waiting for the next heartbeat. A heartbeat connection established during an order halt receives `Stop` in response to its first heartbeat. Ver=6 has no market field, so each of the two markets broadcasts at its own cutoff, and order returns `Stop` while either market is halted.
- When system receives `Stop`, it halts all markets by pushing `stop_sending` with `market = "all"` and `reason = "order_stop"`. On `Alive`/`Start`, if the halt came from order and `resume_on_alive = true` (default), it removes the order-induced halt and pushes `resume_sending`; the session schedule still governs effective state.
- Because order returns its current state each time, with default settings on both sides an order-induced `Stop` persists until the halt ends at the market's local date rollover and order returns `Alive`. No change to `resume_on_alive` or `reply_alive` is required.
- A disconnected heartbeat link does not change order-halt state. system does not send `Stop` when it exits.

### 8.4 Examples

```text
00 00 00 02 06 01
```

（6 bytes）

```text
00 00 00 02 06 00
```

（6 bytes）

```text
00 00 00 02 06 02
```

（6 bytes）

---

## 9. K9: Child-Service Readiness Probe

When `[launcher] enabled = true`, system's launcher starts child services in order and runs a TCP-connect probe against each listener immediately after launch:

| Order | Child service | Probe address |
|---|---|---|
| 1 | `kunlun-data` | `127.0.0.1:9110` (K11 ingress; this probe is K13) |
| 2 | `kunlun-position` | `127.0.0.1:9120` (K14/K15 ingress, bound after recovery; this probe is K16) |
| 3 | `kunlun-account` | `127.0.0.1:9101` (K4 ingress) |
| 4 | `kunlun-dispatch` | `127.0.0.1:9102` (K6b ingress) |
| 5 | `kunlun-reply` | `127.0.0.1:4880` (K6a ingress) |

- The probe only performs a TCP connect. A successful connection means ready; it closes immediately without sending any bytes. On failure it retries every `probe_interval_ms` (default 200 ms) until `probe_timeout_ms` (default 15,000 ms).
- A timeout only logs a warning, and startup proceeds to the next child. `[launcher.<name>] probe_addr` may override the probe address.
- The probed envelope server observes and logs a connection that closes without sending Handshake; this does not affect the service.
- kunlun-data binds its K11 listener before it connects to the database, so its probe (K13) succeeds while the database is still unreachable; the launcher never waits for the database.
- At shutdown the launcher stops the children in reverse order (reply, dispatch, account, position, data), so data receives the final audit records of account and dispatch and the final export of position.

---

## 10. K11: Service → data (Log Events and Audit Records)

account and dispatch send business log events and audit records to kunlun-data through `DataLogReporter` (`kunlun_common::data_log`). The channel is a `RedundantChannel<TcpTransport>` labelled `data_log` to data's `[ingest] bind` (default `127.0.0.1:9110`), server role `data    `. The client role is the sending service's own label (`account `, `dispatch`).

### 10.1 Payload

```text
envelope payload = [0x10 PayloadKind::LogBatch][UTF-8 JSON of one LogBatch]
```

No length prefix or extra header follows `0x10`; the envelope frame carries the length. One envelope payload holds exactly one `LogBatch`, and kunlun-data never splits a payload across database batches.

```json
{ "boot_id": 4611686018427387904, "service": "account",
  "events": [ { "seq": 1, "level": "INFO", "source": "account_order", "text": "order.accepted id=7",
                "ts_us": 1767600000000000, "full_account": "A0010000001", "order_id": 7 } ],
  "audits": [ { "seq": 2, "ts_us": 1767600000000000, "service": "account", "kind": "order_accepted",
                "full_account": "A0010000001", "order_id": 7, "detail": { "qty": 100 } } ] }
```

| Field | Type | Required | Meaning |
|---|---|---|---|
| `boot_id` | u64 in `1..=9223372036854775807` | Yes | Reporter process identity |
| `service` | String, 1–32 characters | Yes | Sending service (`account`, `dispatch`) |
| `events` | Array of log events | No (omitted when empty) | |
| `audits` | Array of audit records | No (omitted when empty) | |

Each item is a JSON object whose `seq` sits next to the item's own fields (flattened):

| Log event field | Type | Required | Meaning |
|---|---|---|---|
| `seq` | u64 | Yes | Item number within the `boot_id` |
| `level` | `"TRACE"`, `"DEBUG"`, `"INFO"`, `"WARN"`, `"ERROR"`, `"FATAL"` | Yes | Stored as 0 to 5. An event without `level` fails to decode, so the whole payload is dead-lettered (`bad_json`) |
| `source` | String, 1–64 characters | Yes | Emitting component, for example `account_order` |
| `text` | String | Yes | Message |
| `ts_us` | i64 | Yes | Event time, UTC unix microseconds |
| `context` | String | No | Extra text, for example JSON |
| `instance_id` | u32 | No | Instance number |
| `full_account`, `session_id`, `order_id` | String, u64, u64 | No | Business keys; `full_account` is an 11-character account and an invalid one fails decoding |

| Audit record field | Type | Required | Meaning |
|---|---|---|---|
| `seq` | u64 | Yes | Item number; shares one counter with the log events |
| `ts_us` | i64 | Yes | Event time, UTC unix microseconds |
| `service` | String, 1–32 characters | Yes | Service that produced the audit event |
| `kind` | String, 1–32 characters | Yes | For example `login`, `login_failed`, `session_closed`, `order_accepted`, `order_rejected`, `market_halt`, `admin` |
| `full_account`, `session_id`, `order_id` | String, u64, u64 | No | Business keys |
| `detail` | JSON value | No (omitted when null) | Event-specific details, stored as text |

- Optional fields are omitted when unset. Unknown fields are ignored, so a sender may add optional fields without breaking an older receiver.
- Names (`service`, `source`, `kind`) must not contain control characters. A batch with a bad `boot_id` or batch `service` is rejected whole (`invalid_batch`); a bad item is rejected alone (`invalid_event`, `invalid_audit`) and the rest is stored.
- `text` and `context` have no length limit on the wire; kunlun-data cuts them to its `[ingest] max_text_bytes` at a character boundary and stores the row with `truncated = 1`.
- An audit record has the same fields as `kunlun_common::audit::AuditEvent`, and its JSON matches the lines of `FileAuditSink`.

### 10.2 Identity and Deduplication

- A reporter draws a random `boot_id` once when it starts.
- Log events and audit records share one `seq` counter that starts at 1 and is assigned when a batch is sealed, so every `(boot_id, seq)` names exactly one item.
- `log_event` and `audit_event` each have a unique key on `(boot_id, seq)`. kunlun-data skips an item whose key is already stored (`INSERT IGNORE` on MySQL, `INSERT OR IGNORE` on SQLite) and counts it as a duplicate. A resend after a reconnect, a resend to a restarted kunlun-data, and a repeated spool replay therefore never store an item twice, and a restarted reporter never collides with its earlier run.

### 10.3 Sender Behavior

| Step | Behavior |
|---|---|
| Recording | `record()` / `record_audit()` count the item and `try_send` it into a bounded queue (`queue_capacity`); they never await, lock, or perform I/O. A full queue drops the item and counts it |
| Batching | A batch is sealed after `buffer_size` items plus `delay_timer_ms`, every `flush_interval_ms`, and on a flush request |
| Splitting | `max_send_bytes / estimated_event_size_bytes` items per payload, halved until each encoded payload fits `max_send_bytes`; an item too large on its own is dropped and counted |
| Delivery | `send_bounded` with a one-second limit. A payload the channel does not take keeps its content and numbers, stays first in line, and is offered again as soon as a connection comes up, otherwise after a backoff of 100 ms doubling to 1 s |
| Backpressure | While a payload waits, the buffer stops at twice `buffer_size`; the queue then fills and further items are dropped on the caller side |
| Flush | `flush()` sends everything recorded before the call and waits, at most `flush_timeout_ms`, until the outbox is empty, that is, until kunlun-data has stored it. `shutdown()` flushes, stops the task, and counts the rest as abandoned |

Items are lost only when the queue is full, when one item exceeds `max_send_bytes`, or when the reporter stops with items unacknowledged; each case has its own counter in the reporter's log lines.

### 10.4 Server Behavior and Acknowledgment

- Ack model: **cumulative**, fixed. A client override with another `ack_model` is replaced by cumulative with a warning, because any other model would release the outbox before the rows are stored or never release it.
- One intake worker handles payloads in arrival order: source check (`[ingest] allowed_peers`), decoding, item validation, truncation, then the rows enter the writer queue together with the payload's acknowledgment. A `0x11` data query is handed to the query service before any of this and answered on its own task (§11.3).
- kunlun-data commits the payload's sequence only after every row of it is committed to the database, or written to the local spool while the database is unavailable. Commits are issued in order, so `ack_up_to` never passes a payload whose rows are not durable.
- Bad input is never answered with `Reject`: a payload that is empty, of another kind, undecodable, or from a disallowed source, and items that break the rules, go to the dead-letter file and the payload is committed normally (reasons in [error codes §7](../error-codes.md)).
- While the spool is full (or disabled) and the database is down, commits stop: the client outbox grows to its high-water mark and the reporter then drops on the caller side. Writing resumes and commits catch up once the database or the spool takes rows again.
- After a kunlun-data restart, clients retransmit everything not yet acknowledged; rows that were already stored are skipped as duplicates.

### 10.5 Example

Envelope payload of a batch with one audit record (`0x10` followed by JSON, shown as text):

```text
10 7B 22 62 6F 6F 74 5F 69 64 22 3A ...    = 0x10 + {"boot_id":
{"boot_id":4611686018427387904,"service":"dispatch","audits":[{"seq":1,"ts_us":1767600000000000,
 "service":"dispatch","kind":"login","full_account":"A0010000001","session_id":7,
 "detail":{"origin":"dma","peer":"127.0.0.1:50211","user_id":"dma01"}}]}
```

---

## 11. K23: gateway → data (Bar, Instrument Master and Fill History Queries)

kunlun-gateway asks kunlun-data for pages of A-share 5-minute bars on behalf of its clients (`0x22 BarsRequest`,
[client-v1](client-v1.md)), for pages of the daily instrument master (`0x23 InstrumentsRequest`, §11.5), and for
pages of the fill history of a client's own account (`0x24 FillsRequest`, §11.7). Bars and the master are what
kunlun-quote stores in its database, the fills what kunlun-position hands to kunlun-data (K17, `position_fill`);
kunlun-data reads them read-only. kunlun-position sends the same `cna_bars`
queries for the daily low and high of the symbols of its drawdowns (§11.6).
The gateway's channel is a `RedundantChannel<TcpTransport>` labelled `gateway_data` to the gateway's `[bars] data_addr`
(kunlun-data's `[ingest] bind`, shared with K11), client role `gateway `, server role `data    `, cumulative
acknowledgments, two slots unless configured. Each page is one `send_request`; kunlun-data answers with
`commit_with_reply` (§2.6), which also acknowledges it. Types and rules: `kunlun_common::data_query`. The same `0x11`
query path of the K11 listener also serves kunlun-system's `system_*` queries (K12, §21).

### 11.1 Payloads

```text
request = envelope payload [0x11 PayloadKind::DataQuery][UTF-8 JSON of one DataQuery]
reply   = ProcessReply payload, status 0x00: UTF-8 JSON of the kind's result (no kind byte)
          status 0x01: reason text (query refused before it was read)
```

`DataQuery` is tagged by `"kind"`. The gateway sends `cna_bars`, answered with a `BarsPage`, `cna_instruments`
(§11.5) and `cna_fills` (§11.7); kunlun-position sends `cna_bars` only:

```json
{ "kind": "cna_bars", "request_id": 9, "market": 2, "symbol": "600519", "period_s": 300,
  "from_us": 1793583000000000, "to_us": 1793602800000000, "cursor_us": 0, "limit": 500, "include_forming": false }
```

```json
{ "request_id": 9, "result": "ok",
  "bars": [ { "bar_end_us": 1793583300000000, "open": "1699.00", "high": "1701.50", "low": "1696.00",
              "close": "1697.20", "volume": 300, "final": true, "rev": 1 } ],
  "next_cursor_us": 1793583300000000, "has_more": true }
```

| `cna_bars` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the sender (the gateway and kunlun-position number their own requests); echoed in the page |
| `market` | u8 | Yes | `2` (A-shares) |
| `symbol` | String, 1–16 characters | Yes | Six-digit A-share symbol |
| `period_s` | u32 | Yes | Bar period; only `300` exists |
| `from_us`, `to_us` | i64 | Yes | Range, UTC unix microseconds on whole minutes, `from_us <= to_us` |
| `cursor_us` | i64 | No (default 0) | Keyset cursor, exclusive: only bars with `bar_end_us > cursor_us`; `0` starts at `from_us` |
| `limit` | u16 | No (default 0) | Bars per page; `0` means 500, at most 1,000 |
| `include_forming` | bool | No (default `false`) | Also return the last bar while it is still forming |

| `BarsPage` field | Type | Meaning |
|---|---|---|
| `request_id` | u64 | The query's `request_id` |
| `result` | String | `ok`, `unknown_symbol`, `unsupported_period`, `invalid_range`, `unavailable`, or `rate_limited` (codes 0–5 on the client wire) |
| `bars` | Array of bars | Ascending `bar_end_us`; the fields of a `CnaBar` (§12.3): end, four decimal-string prices at the instrument's scale, `volume` in shares, `final`, `rev` |
| `next_cursor_us` | i64 | End of the page's last bar (the query's cursor when the page is empty); the cursor of the next page |
| `has_more` | bool | Whether more bars follow in the range |
| `detail` | String, omitted when empty | Why the result is not `ok` |

### 11.2 Page Rules

| Rule | Meaning |
|---|---|
| Range | Bars lying wholly inside `[from_us, to_us]`: `bar_end_us - period >= from_us` and `bar_end_us <= to_us`. 09:30–10:00 Shanghai time returns the bars ending 09:35 … 10:00 |
| Cursor | Driven by the client: the next page is asked for with the last page's `next_cursor_us` while `has_more` is set. Nothing is kept between pages, so a client that stops asking has cancelled |
| Size | At most `limit` bars and at most 48 KiB of client wire bars (53 bytes each), so a page holds at most 927 bars and always fits one client frame |
| More | kunlun-data reads `limit + 1` rows; the extra row only sets `has_more`. A query ends with `has_more = false`, never with a timeout |
| Empty | `ok` with no bars means the range has none (non-trading day, lunch break, before the open); `unknown_symbol` means the symbol never had a bar |

| `result` | Code | When |
|---|---|---|
| `ok` | 0 | Bars found, or the range has none |
| `unknown_symbol` | 1 | Not market 2, a malformed symbol, or a symbol without any stored bar |
| `unsupported_period` | 2 | `period_s` other than 300 |
| `invalid_range` | 3 | `from_us > to_us`, an end not on a whole minute, or a cursor that is neither 0 nor inside the range |
| `unavailable` | 4 | No readable bar store (§11.3), over the time limit, too many queries waiting; the gateway also answers it when kunlun-data does not answer, answers with an error, or sends an unreadable page |
| `rate_limited` | 5 | Decided by the gateway only (per-connection limits); kunlun-data never sends it |

### 11.3 Server Behavior (kunlun-data)

| Step | Behavior |
|---|---|
| Intake | The intake worker hands every `0x11` payload to the query service before anything else and never waits for it; logs, audits, and position records are not held up by a slow query |
| Task | Each query runs in a task of its own; more than 256 running or waiting at once are answered `unavailable` ("too many data queries are waiting") at once |
| Refusals | A source outside `[ingest] allowed_peers` gets `STATUS_ERR` "peer not allowed" (no dead-letter record); with `[query] enabled = false`, `STATUS_ERR`; a payload that is not a data query (bad JSON, unknown kind), `STATUS_ERR` with the reason |
| Checks | The query's own rules (`unknown_symbol`, `unsupported_period`, `invalid_range`) are answered without reading the store |
| Turns | At most `[query] max_concurrent` (default 4) queries read at once; waiting for a turn and reading together must finish within `[query] timeout_ms` (default 5,000 ms) from arrival, otherwise `unavailable` ("the query timed out") |
| Read | One keyset page on the primary key `(symbol, period_s, bar_end_us)` of `quote_cna_bar`, `n + 1` rows with `n = min(limit, 927)`; an empty page checks whether the symbol ever had a bar |
| Reply | `commit_with_reply(seq, STATUS_OK, BarsPage JSON)` |

`[bars] source` selects where the bars are read:

| `source` | Reads | Usable when |
|---|---|---|
| `none` | Nothing; every page is `unavailable` | Never |
| `mysql_cross_db` | `{[bars] database}.quote_cna_bar` through kunlun-data's own MySQL connection (a `SELECT` grant on the quote database of the same instance) | kunlun-data's database is MySQL and connected |
| `sqlite_file` | kunlun-quote's SQLite file on the same host, opened read-only with a small pool of its own | The file exists |

Before the first page and after any failure kunlun-data reads the newest applied version from kunlun-quote's
migration table (`[bars] migrations_table`, `_quote_migrations`) and requires `[bars] required_schema_version`. A failed
check answers `unavailable` with the reason and is repeated after 5 s; the change between usable and unavailable is
logged once (an error when it becomes unavailable). `/ready` shows the state under `bars` without affecting readiness.

### 11.4 Client Behavior (kunlun-gateway, `[bars] enabled = true`)

| Step | Behavior |
|---|---|
| Before sending | Login and account checks, the query's own rules (answered at once), then the per-connection limits (`max_inflight_per_session`, `max_pages_per_sec`; over them `rate_limited`) |
| Limit | `limit` 0 becomes `[bars] default_limit`; larger ones are capped by `max_limit` and the byte budget `max_page_bytes` |
| Request | `send_request` with `[bars] request_timeout_ms` plus 100 ms; the gateway's own `request_id` |
| Answer | The page's bars become client `BarItem`s (prices as `Price`); a page larger than the budget, or with a price that cannot be read, is cut there with `has_more` set and the cursor at the last bar kept |
| No answer | Link down, timeout, `STATUS_ERR`, an unreadable page, or a page of another `request_id`: `unavailable` |

### 11.5 Instrument Master Queries

kunlun-quote stores the daily instrument master in `quote_instrument_day` (one header per market and trading day) and
`quote_cna_instrument` (the rows of each ready day's current revision; a publication replaces rows and header in one
transaction). Two kinds read it; the gateway sends `cna_instruments` over K23, kunlun-system sends both over K12
(§21) for its `instrument.*` manager operations.

```json
{ "kind": "cna_instrument_days", "request_id": 7 }
{ "kind": "cna_instruments", "request_id": 8, "trading_day": 0, "rev": 0, "cursor": "", "limit": 1000, "max_bytes": 49152 }
```

| `cna_instruments` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the sender; echoed in the answer |
| `trading_day` | u32 | No (default 0) | `YYYYMMDD`; `0` for the newest ready day |
| `rev` | u32 | No (default 0) | `0` for any; otherwise the day's revision must still be this one (else `changed`) |
| `cursor` | String | No (default empty) | Keyset cursor, exclusive: only codes after it |
| `limit` | u32 | No (default 0) | Rows per page; `0` means 1,000, at most `[instruments] max_rows` (2,000) |
| `max_bytes` | u32 | No (default 0) | Budget of client wire rows per page (the gateway's `[instruments] max_page_bytes`); `0` for none; a page holds at least one row |

```json
{ "request_id": 7, "result": "ok", "latest_day": 20261113, "latest_status": "pending",
  "days": [ { "trading_day": 20261113, "status": "pending", "rev": 0, "phase": null, "rows": 0, "board_counts": {},
              "digest": null, "source": null, "limit_computed": 0, "mismatch": 0, "name_outside_gb2312": 0,
              "attempts": 0, "last_error": null, "started_us": null, "published_us": null, "updated_us": 1794499200000000 },
            { "trading_day": 20261112, "status": "ready", "rev": 2, "phase": "confirmed", "rows": 5310,
              "board_counts": { "chinext": 1390, "sse_main": 1700, "star": 590, "szse_main": 1630 },
              "digest": "sha256:…", "source": "eastmoney", "limit_computed": 0, "mismatch": 3, "name_outside_gb2312": 0,
              "attempts": 2, "last_error": null, "started_us": 1794446398000000, "published_us": 1794446400000000,
              "updated_us": 1794446400000000 } ] }

{ "request_id": 8, "result": "ok", "trading_day": 20261112, "rev": 2, "phase": "confirmed", "total": 5310, "px_scale": 2,
  "published_us": 1794446400000000, "latest_day": 20261113, "latest_status": "pending",
  "rows": [ { "symbol": "000001", "exchange": 2, "board": 3, "name": "平安银行", "status": 1, "flags": 0,
              "prev_close_m": 1171, "limit_up_m": 1288, "limit_down_m": 1054, "limit_source": 2, "limit_pct": 10,
              "min_qty": 100, "qty_step": 100, "list_date": 19910403, "total_shares": 19405918198,
              "float_shares": 19405684991, "industry": "银行Ⅱ" } ],
  "next_cursor": "000001", "has_more": true }
```

| Answer field | Meaning |
|---|---|
| `result` | `ok`, `unavailable`, `not_found`, `changed`, `invalid` (codes 0–4 of the client wire; `rate_limited`, 5, is the gateway's own) |
| `latest_day`, `latest_status` | The newest header of the market (kunlun-quote writes it at the day start: `pending` or `non_trading`), on every answer including `not_found`, so a client can tell whether today's master is ready |
| `days` | The newest 31 headers, newest first: status, revision, phase, rows, rows per board, digest of the rows, source, rows with computed limits, differences from the replaced revision, names outside GB2312, attempts, the last error, times |
| `trading_day`, `rev`, `phase`, `total`, `px_scale`, `published_us` | The head of the day the rows belong to (with `changed`, the current revision; no rows) |
| `rows` | Ascending code; prices are mantissas at `px_scale` (2), `null` without a value; `total_shares`, `float_shares` and `industry` are not on the client wire |
| `next_cursor`, `has_more` | Code of the page's last row (the query's cursor when empty); whether more rows of the revision follow |
| `detail` | Why the result is not `ok` (omitted when empty) |

kunlun-data answers `invalid` for a cursor that is not a symbol or a `trading_day` that is not a date; `not_found`
when the asked day has no ready version or no day is ready; `changed` when `rev` is set and differs from the day's
current one; `unavailable` with `detail` when the store is not readable. The header and the rows of one page are read
in one read transaction, so a publication between them never gives a mixed page. `[instruments] source`
(`none` | `mysql_cross_db` | `sqlite_file`, as `[bars] source`), its schema check (`required_schema_version = 4`,
repeated 5 s after a failure) and `/ready` (`instruments`) follow §11.3; the queries share `[query]`'s turns and
time limit. The gateway passes `max_bytes = [instruments] max_page_bytes`, answers the market (`cna` only), the
query's own rules and its per-connection limits itself, turns `not_found`, `changed` and `unavailable` into the client
page with the head they carry, and answers `unavailable` with the request's cursor when kunlun-data does not answer.

### 11.6 Client Behavior (kunlun-position)

kunlun-position reads bars to know each A-share symbol's low and high of a trading day, the range its max drawdown
values a position at before the close ([architecture §4.6](../architecture.md#46-positions-and-pnl)). It sends
`cna_bars` with `period_s = 300` over a channel of its own to kunlun-data on the same host (position's `[bars]`
settings, by default the address of its export, K17; client role `position`), and follows the page rules of §11.2,
asking for the next page while `has_more` is set. It reads today's bars of a symbol at startup and when the symbol
joins its subscriptions (the bars kunlun-quote pushes over K18 keep the range current after that), and once, for
the one-time recomputation of its drawdown windows, the bars of every symbol of its end-of-day history over the days
of that history. Of each bar it keeps the low and the high, the latest revision of a bar replacing the earlier
ones. A page that is not `ok`, or no answer, is logged as a warning and leaves the range without those bars; a
failure of the one-time recomputation is retried at the next start. kunlun-data answers these queries as the
gateway's (§11.3).

| Step | Behavior |
|---|---|
| Channel | `position_bars` to position's `[bars] data_addr` (empty: `[data_export] addr`), one slot unless configured, cumulative acknowledgments, opened before position recovers its state; only with `[bars] enabled` |
| Range | Whole trading days: `from_us` the start of the first day (midnight Shanghai), `to_us` the start of the day after the last; today with `include_forming = true`, the history with `include_forming = false` |
| Request | `limit` 1,000 (kunlun-data's byte budget makes it 927 at most), `request_id` numbered by position, one page at a time; before a page position waits for the link at most `[bars] request_timeout_ms`, then `send_request` with that timeout plus 100 ms |
| Trading day | A bar belongs to the trading date of its start (`bar_end_us − 300 s`), local time |
| `unknown_symbol` | The symbol never had a bar: no bars, not a failure |
| Failure | Any other result than `ok`, no link, no answer, `STATUS_ERR`, an unreadable page or one of another `request_id`, a page with more to come that does not move the cursor, a bar that is not a price range (`0 < low ≤ high`): the symbol's read fails; at startup one failure fails the whole recomputation |
| Engine | The reads never run on the engine task: the recomputation reads before the engine runs, today's bars are read by a task of their own and handed to the engine's quote lane |

---

### 11.7 Fill History Queries

The gateway reads the fill history of the account a client connection logged in as (`0x24 FillsRequest`,
[client-v1 §7.14](client-v1.md#714-fill-history)) with `cna_fills`, answered with a `FillsPage`:

```json
{ "kind": "cna_fills", "request_id": 12, "full_account": "A0010000001", "symbol": "600519",
  "from_us": 1793583000000000, "to_us": 1793669400000000, "cursor": "", "limit": 1000, "max_bytes": 49152 }
{ "request_id": 12, "result": "ok",
  "rows": [ { "exec_id": "F202611020000000007", "order_id": 9, "side": 1, "trade_class": 0, "qty": 300,
              "px": "1455.0000000000", "transact_us": 1793584020000000 } ],
  "next_cursor": "1793584020000000:F202611020000000007", "has_more": false }
```

| `cna_fills` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the sender, echoed in the page |
| `full_account` | string | Yes | The account whose fills are read; the gateway sets the one the connection logged in as |
| `symbol` | string | Yes | A six-digit A-share code |
| `from_us`, `to_us` | i64 | Yes | Fills with `from_us <= transact_us < to_us` (UTC microseconds), `0 <= from_us < to_us` |
| `cursor` | string | No (default `""`) | Fills after it (exclusive): `"{transact_us}:{exec_id}"` of the last fill of the page before; empty for the first page |
| `limit` | u32 | No (default 0) | Fills per page; `0` means 1,000, at most 2,000 |
| `max_bytes` | u32 | No (default 0) | Budget of client wire fills per page (the gateway's `[fills] max_page_bytes`); `0` for none |

| `FillsPage` field | Meaning |
|---|---|
| `result` | `ok`, `invalid` (not an A-share code, a malformed range or cursor), `unavailable` (database down, over the time limit, too many queries waiting) |
| `rows` | Fills in ascending `(transact_us, exec_id)` order: ExecID, order, side (1 buy, 2 sell), trade class, quantity in shares, price as the column's decimal text, time |
| `next_cursor`, `has_more` | Cursor of the page's last fill (the query's own when empty); whether more fills of the range follow |
| `detail` | Why the result is not `ok` (omitted when empty) |

kunlun-data reads `position_fill` in its own database (the pool the log writer uses; `unavailable` while it is not
connected) with one keyset query on `full_account`, `market = 2`, `symbol`, the range and the cursor, ordered by
`(transact_us, exec_id)`, `limit + 1` rows, and cuts the page to `max_bytes`. The query shares `[query]`'s turns and
time limit; there is no source setting and no schema check (the table is kunlun-data's own). The gateway passes
`max_bytes = [fills] max_page_bytes`, answers the market (`cna` only), the query's own rules, the account check
(another account than the connection's is rejected with 2206, never asked) and its per-connection limits itself, and
answers `unavailable` with the request's cursor when kunlun-data does not answer or a fill cannot be put on the client
wire.

## 12. K18, K19, K22, K30: Subscribers → quote

kunlun-quote runs on the order host. It fetches A-share 5-minute bars for the symbols its subscribers need and pushes
every new or changed bar to them; it also keeps the A-share trading calendar and pushes it to the subscribers that
declare the `calendar` feature. Its listener (`[listener] bind`, `0.0.0.0:9130` in the templates, server role
`quote   `) admits the sources of `[listener] allowed_peers` and serves four subscribers, each over its own
`RedundantChannel<TcpTransport>` with cumulative acknowledgments:

| Link | Subscriber | Client | Channel label, slots | Subscribed set | Catch-up start (`since_us`) | Features |
|---|---|---|---|---|---|---|
| K19 | `order-cna` | kunlun-order, A-share engine with `fill_mode = "quote_bar"` (`[quote_link]`) | `order_quote`, 1 | Symbols with orders resting for bars | Acceptance time of the symbol's earliest resting order | `calendar` with `[calendar] source = "quote"` |
| K18 | `position` | kunlun-position with `[quote] source = "subscribe"` | `position_quote`, 2 | The poll list (§12.10) | None: the current value only | `calendar` with `[calendar] source = "quote"` |
| K22 | `gateway` | kunlun-gateway with `[market] enabled = true` | `gateway_quote`, 1 (2 from another host) | Symbols that at least one client connection subscribes; the empty set at startup | None | None |
| K30 | `account` | kunlun-account with `[calendar] source = "quote"` and the A-share off-hours queue (§22) | `account_quote`, 2 | Always empty | None | `calendar` |

Control requests are `send_request`s answered with `commit_with_reply` (§2.6); market data is server push on the same
channel. The contracts live in `kunlun_common::quote` (`sub` for control and events, `cna` for A-share bars, `client`
for the subscriber side shared by all four, `admin` for the admin queries of §12.12) and
`kunlun_common::market::trading_calendar` (the calendar snapshot). K21 is kunlun-quote's HTTPS request to the external
K-line source; the calendar's requests to the exchange sites are outside the envelope protocol as well.

### 12.1 Payloads

```text
control request = envelope payload [0x15 PayloadKind::QuoteControl][UTF-8 JSON of one QuoteControl]
control answer  = ProcessReply payload, status 0x00: UTF-8 JSON of one QuoteControlAck (no kind byte)
push            = server push (§2.6), status 0x00: [0x16 PayloadKind::QuoteEvent][UTF-8 JSON of one QuoteEventBatch]
query           = envelope payload [0x14 PayloadKind::QuoteQuery][UTF-8 JSON of one QuoteRequest] (§12.7)
query answer    = ProcessReply payload, status 0x00: UTF-8 JSON of one QuoteResponse (no kind byte)
admin query     = envelope payload [0x1A PayloadKind::QuoteAdminQuery][UTF-8 JSON of one QuoteAdminQuery] (§12.12)
admin answer    = ProcessReply payload, status 0x00: UTF-8 JSON of one QuoteAdminAnswer (no kind byte)
```

A payload from a source outside `[listener] allowed_peers`, a query that cannot be decoded, and any other kind are
answered with `STATUS_ERR`; an admin query that cannot be decoded is answered with status `0x00` and the error
`invalid` (§12.12). A control request that cannot be decoded is answered with an acknowledgment whose `error`
is `4006`. Prices are positive decimal strings, never JSON numbers; optional fields are omitted when unset; unknown
fields are ignored, so either side may add optional fields.

### 12.2 Subscription Control (`0x15`)

```json
{ "request_id": 7, "subscriber": "order-cna", "instance": 42, "op": "sync",
  "items": [ { "market": 2, "symbol": "600519", "since_us": 1793583900000000 },
             { "market": 2, "symbol": "000001" } ] }
```

| `QuoteControl` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the subscriber; echoed in the answer |
| `subscriber` | String, 1–32 characters | Yes | Subscriber name; must be on the allowlist `[registry.subscribers.<name>]` |
| `instance` | u64 | Yes | Random number drawn at every subscriber start; identifies the session only |
| `op` | String | Yes | `sync`, `add`, `remove`, or `list` |
| `items` | Array, at most 500 | No (default empty) | `{market, symbol, since_us}`; `since_us` (UTC unix microseconds, optional) asks for the bars ending after it; empty for `list` |
| `features` | Array of strings, at most 8, each 1–32 characters without spaces or control characters | No (omitted when empty) | Optional kinds of data the session wants besides the bars of its symbols; the declaration of the latest request counts, and names the service does not know are ignored |

| Feature | Answer carries | Pushed |
|---|---|---|
| `calendar` | `calendar`: the current A-share trading calendar (§12.3), in every successful answer (`sync`, `add`, `remove`, `list`) | A `calendar` event whenever the effective calendar changes |
| `instruments` | Nothing | An `instruments` event whenever kunlun-quote publishes a version of the daily instrument master (`[markets.cna.instruments] enabled`); the gateway declares it with `[instruments]` on |

A session that did not declare `calendar` never gets the snapshot in an answer nor a `calendar` event, and one that did
not declare `instruments` never gets an `instruments` event. A request without `features` declares none, so older
subscribers keep their behavior.

| `op` | Effect | Answer carries |
|---|---|---|
| `sync` | `items` is the subscriber's **complete** set: every item is subscribed, every subscribed symbol outside it is removed | `active`, `removed`, `snapshots`, `catch_up` |
| `add` | The items are subscribed; ones already subscribed stay as they are | `active`, plus `snapshots` and `catch_up` of every accepted item |
| `remove` | The items are removed; ones not subscribed are ignored | `active` |
| `list` | Nothing changes | `active` |

A subscription is keyed by `(subscriber, market, symbol)` and lasts until it is removed: by the subscriber (`remove`,
or a `sync` that leaves it out) or by an operator (kunlun-quote's administration interface or `kunlun-quote subs
remove`). A disconnect is not a removal: while a subscriber is away, its symbols are still fetched. Every subscriber
computes its `sync` set from its own state, so a removal it never sent (for example because it stopped) is applied at
its next `sync`. A `sync` that removes more than `[registry] bulk_remove_warn` (default 20) symbols logs a warning.

```json
{ "request_id": 7, "server_epoch": 3, "next_push_seq": 18,
  "active":    [ { "market": 2, "symbol": "000001" }, { "market": 2, "symbol": "600519" } ],
  "removed":   [ { "market": 2, "symbol": "300750" } ],
  "snapshots": [ { "market": 2, "symbol": "600519", "trading_day": 20261102, "last": "1697.20",
                   "prev_close": "1700.00", "ts_us": 1793584200000000, "status": "normal",
                   "fresh_until_us": 1793584530000000, "bar_end_us": 1793584200000000,
                   "period_s": 300, "bar_final": true } ],
  "catch_up":  [ { "market": "cna", "symbol": "600519", "period_s": 300, "trading_day": 20261102,
                   "bars": [ { "bar_end_us": 1793584200000000, "open": "1699.00", "high": "1701.50",
                               "low": "1696.00", "close": "1697.20", "volume": 300, "final": true, "rev": 1 } ],
                   "fetched_us": 1793584231000000, "source": "sina", "fresh_until_us": 1793584530000000 } ],
  "schedules": [ { "market": 2, "cycle_s": 300, "bar_period_s": 300, "state": "open",
                   "fresh_until_us": 1793584530000000 } ] }
```

| `QuoteControlAck` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | The request's `request_id` |
| `server_epoch` | u64 | Yes | Start counter of kunlun-quote, raised at every start; a change means the subscriber must `sync` |
| `next_push_seq` | u64 | Yes | `push_seq` of the next push batch of this subscriber's session |
| `error` | `{code, text}` | No | The whole request was refused and nothing changed |
| `active` | Array of symbols | No (default empty) | The subscriber's complete set after the request (authoritative) |
| `removed` | Array of symbols | No | `sync` only: symbols removed because they were outside the set |
| `snapshots` | Array of `QuoteSnapshot` (§12.7) | No | Current value of every requested symbol that has data |
| `unknown` | Array of symbols | No | Requested symbols the market does not know (not subscribed), and subscribed symbols the source reported unknown |
| `rejected` | Array of `{market, symbol, code}` | No | Refused items with their error catalog code |
| `catch_up` | Array of market events (§12.3) | No | Bars after each item's `since_us`, or the newest bar of an item without one, in time order |
| `truncated` | bool | No (default `false`) | `catch_up` stopped at `[hub] max_catch_up_bars` (default 2,000) |
| `schedules` | Array | No | Every served market: `market`, `cycle_s` (effective fetch cycle), `bar_period_s`, `state` (`open`, `break`, `closed`, `non_trading`), `fresh_until_us` (the market's freshness deadline), `session_closed_day` (latest day announced closed, omitted before the first) |
| `calendar` | `CalendarSnapshot` (§12.3) | No | With the `calendar` feature: the trading calendar, read after `next_push_seq`. Omitted while kunlun-quote has no calendar (`[calendar] enabled = false`, or no version yet) and in refused answers |

Refusals carry codes of the error catalog ([error codes](../error-codes.md)):

| Code | Name | Scope | When |
|---|---|---|---|
| 2207 | `quote_subscriber_not_allowed` | Request (`error`) | The subscriber name is not on the allowlist; nothing changes and no session starts |
| 4006 | `quote_control_invalid` | Request or item | The request breaks a message rule, or an item's symbol is malformed (A-shares: not six digits) |
| 4007 | `quote_market_not_served` | Item | The market is not served (FX) |
| 6006 | `quote_subscriber_limit` | Item | The subscriber already has `max_symbols` symbols |
| 6007 | `quote_fetch_capacity` | Item | A new symbol beyond the market's fetch capacity (`[markets.cna.schedule] max_symbols`, or one cycle's capacity with `overflow = "reject"`) |

A six-digit A-share symbol without a known exchange (not in the instrument file, no `60`/`68`/`00`/`30` prefix) is
listed in `unknown` and not subscribed. A symbol the source reports unknown (`null`) stays subscribed, is announced once
with `symbol_unknown`, is listed in `unknown` of later answers, and is asked for again every twelfth round.

### 12.3 Pushed Events (`0x16`)

```json
{ "server_epoch": 3, "push_seq": 18, "events": [
    { "market": "cna", "symbol": "600519", "period_s": 300, "trading_day": 20261102,
      "bars": [ { "bar_end_us": 1793584500000000, "open": "1697.20", "high": "1699.00", "low": "1696.80",
                  "close": "1698.50", "volume": 41200, "final": false, "rev": 1 } ],
      "fetched_us": 1793584531000000, "source": "sina", "fresh_until_us": 1793584830000000 } ] }
```

| `QuoteEventBatch` field | Type | Meaning |
|---|---|---|
| `server_epoch` | u64 | Start counter of kunlun-quote |
| `push_seq` | u64 | Consecutive number of the batch in the subscriber's session |
| `events` | Array of market events | In order; kunlun-quote sends one event per batch |

A market event is tagged by `"market"`: `cna` carries the fields of a `CnaBarUpdate` next to the tag, `notice` carries
a `notice` object tagged by `"kind"`, `calendar` carries a `CalendarSnapshot` under `"calendar"` (the snapshot's
own `"market"` field stays inside it), and `instruments` carries an `InstrumentsHead` under `"head"`. A tag the
receiver does not know is skipped, so a market, a notice, or an event kind can be added without breaking older
subscribers.

| `cna` field | Type | Meaning |
|---|---|---|
| `symbol` | String | Six-digit symbol, without any source prefix |
| `period_s` | u32 | Bar period (300) |
| `trading_day` | u32 `YYYYMMDD` | Trading day of the newest bar |
| `bars` | Array of `CnaBar`, ascending `bar_end_us` | The bars of one fetch that are new or changed |
| `fetched_us` | i64 | When the source answered (UTC unix microseconds) |
| `source` | String, 1–16 characters | `sina`, `file`, or `scripted` |
| `fresh_until_us` | i64 | Time until which kunlun-quote vouches for the symbol's price, derived from its fetch schedule (it covers the lunch break, the night, and non-trading days) |

| `CnaBar` field | Type | Meaning |
|---|---|---|
| `bar_end_us` | i64 | End of the bar, UTC unix microseconds on the period's grid; the bar covers `(bar_end - period, bar_end]` |
| `open`, `high`, `low`, `close` | Price string | At the instrument's price scale; `low <= min(open, close) <= max(open, close) <= high` |
| `volume` | u64 | Traded quantity in **shares** (fund units for ETFs) over every price of the bar |
| `final` | bool | `true` once the bar is complete (30 s after its end by the source's clock); a forming bar is pushed with `false` and again as it changes and completes |
| `rev` | u32 ≥ 1 | Revision of the bar's content, raised by one on every change (also when a complete bar is corrected) |

Subscribers process bars idempotently by `(symbol, bar_end_us, rev)`: a revision not newer than one already seen is
ignored.

| Notice `kind` | Fields | Meaning |
|---|---|---|
| `session_closed` | `market`, `trading_day` | The close sweep of the day finished; the day's last bars were pushed before it |
| `market_state` | `market`, `state`, `fresh_until_us` | The market changed state (`open`, `break`, `closed`, `non_trading`); its prices stay fresh until `fresh_until_us` |
| `non_trading_day` | `market`, `trading_day` | The day is not a trading day: the trading calendar (or the holiday file without it) lists it, a calendar change closed it during the day, or the detection after `holiday_probe_after` judged it so |
| `source_degraded` | `market`, `reason`, `until_us` | The market's source is failing: no fetch before `until_us`, freshness is not extended meanwhile |
| `source_recovered` | `market` | The source works again |
| `shutting_down` | — | kunlun-quote is stopping as planned |
| `symbol_unknown` | `market`, `symbol` | The source does not know the symbol |

```json
{ "server_epoch": 3, "push_seq": 19, "events": [
    { "market": "notice", "notice": { "kind": "market_state", "market": 2, "state": "break",
                                      "fresh_until_us": 1793596230000000 } } ] }
```

Bars and `symbol_unknown` go to the subscribers of that symbol; `calendar` and `instruments` events go to the sessions
that declared the feature of that name; every other notice goes to every session.

```json
{ "server_epoch": 3, "push_seq": 20, "events": [
    { "market": "calendar", "calendar": { "market": "cna", "version": 4, "sha256": "sha256:…",
      "years": [2025, 2026, 2027], "holidays": ["2025-01-01", "…", "2027-10-07"], "provisional": [],
      "overrides": [], "as_of_us": 1797400000000000 } } ] }
```

| `CalendarSnapshot` field | Type | Meaning |
|---|---|---|
| `market` | String | Always `cna` |
| `version` | u64 | Raised by one on every change of the effective calendar (its dates, the years with an applied version, or the emergency changes in force) |
| `sha256` | String | `sha256:` and 64 lowercase hex digits over `holidays` and `provisional` |
| `years` | Array of i32, ascending | Years with an applied version; a consumer treats every other year as not covered (its holiday file decides it) |
| `holidays` | Array of `YYYY-MM-DD`, ascending, at most 1,000 | Weekday closures, emergency changes applied |
| `provisional` | Array of `YYYY-MM-DD` | 1 January of this year and next year when it is a weekday and its year has no applied version; consumers treat it as a holiday |
| `overrides` | Array of `{id, date, closed, reason, actor, created_us}` | Emergency changes in force, for display |
| `as_of_us` | i64 | When the snapshot was built (UTC unix microseconds) |

A receiver checks a snapshot before using it (`market`, ascending dates without duplicates, the limits, and a
`sha256` that matches the dates) and drops one that fails; unknown fields are ignored.

```json
{ "server_epoch": 3, "push_seq": 21, "events": [
    { "market": "instruments", "head": { "market": 2, "trading_day": 20261112, "rev": 2, "phase": "confirmed",
      "rows": 5310, "published_us": 1794446400000000, "limit_computed": 0, "mismatch": 3 } } ] }
```

| `InstrumentsHead` field | Type | Meaning |
|---|---|---|
| `market` | u8 | `2` (A-shares) |
| `trading_day` | u32 `YYYYMMDD` | The day of the published version |
| `rev` | u32 ≥ 1 | Its revision |
| `phase` | String | `preopen`, `confirmed`, or `manual` |
| `rows` | u32 | Rows of the version |
| `published_us` | i64 | Publication time (UTC unix microseconds) |
| `limit_computed`, `mismatch` | u32 | Rows whose limits kunlun-quote computed; differences from the revision it replaced |

The gateway turns each `instruments` event into the client `MarketNotice` kind 6 for every logged-in connection
([client-v1 §5.11](client-v1.md)); the rows themselves are read from kunlun-data (§11.5).

### 12.4 Push Sequence and Catch-Up

- **Session**: a subscriber's session is the push handle of its last control request. Its batches enter one bounded
  queue (`[hub] session_queue_batches`, default 256) and leave in order, so `session_closed` of a day follows that
  day's last bars.
- **Numbering**: `push_seq` is given when a batch is queued and continues across the subscriber's sessions; every
  control answer carries `next_push_seq`, read before the answer's catch-up, so every change numbered below it is in
  the catch-up.
- **Best effort**: pushes are neither acknowledged nor resent. A batch dropped because the queue is full keeps its
  number, so the subscriber sees a gap. A push that finds no live connection ends the session: its queue is dropped and
  nothing is queued until the next control request.
- **Repair**: a subscriber that sees a gap, a new `server_epoch`, or a new link sends `sync`; each item's `since_us`
  is the end of the last complete bar it received for the symbol, so the answer's `catch_up` fills the gap (`since_us`
  exclusive; without it, the newest bar only). A truncated catch-up is followed by another `sync` from the last bar
  received.

### 12.5 Server Behavior (kunlun-quote)

| Step | Behavior |
|---|---|
| Worker | One worker answers every payload in arrival order with `commit_with_reply`; the answer never waits for the store |
| Control | Allowlist (2207 as a whole) → the session is attached to the push hub with the request's `features` → each item's verdict (4006, 4007, unknown) → the registry applies the operation (6006, 6007) → symbols that became active get a first fetch at once, symbols left without subscribers stop being fetched (after `[registry] linger_ms`) → subscriptions added or removed are queued for the store → for `sync` and `add`, snapshots and catch-up → with the `calendar` feature, the calendar → `active` and every market's schedule. The control log line (`quote.server: control …`) ends with `calendar=v<version>` or `calendar=-` |
| Calendar | A change of the effective calendar is queued as one `calendar` event for every session that declared the feature, after everything already queued for it; the answer reads the calendar after `next_push_seq`, so a calendar pushed before the answer is never newer than the answer's. `/admin/subscriptions` shows each subscriber's `features`; a change of them logs `quote.hub: features` |
| Instruments | Each published version of the instrument master (after its transaction committed) is queued as one `instruments` event for every session that declared the feature; nothing is carried in answers, and a session that was offline learns of later versions from kunlun-data (§11.5) |
| Start | Every stored subscription is restored (subscribers offline until they reconnect), the stored bars of active symbols are loaded so revisions continue and nothing already pushed is pushed again, and every active symbol is fetched at once; the listener binds afterwards. `server_epoch` is raised |
| Stop | The worker stops, a fetch in flight finishes, `shutting_down` is queued behind everything already queued and the queues drain for up to `[shutdown] grace_ms`, then the listener closes |
| Orphans | Subscriptions of a subscriber whose last session ended more than `[registry] orphan_alert_after_days` (default 7) ago, or whose name is not on the allowlist, are shown by `GET /admin/subscriptions?orphans=1` and logged once a day; they are removed only by an operator, or after `orphan_auto_remove_after_days` when that is set |

### 12.6 Client Behavior (`SubscriptionClient`)

The four subscribers share `kunlun_common::quote::client::SubscriptionClient`; each only decides its desired set, the
features it declares, and what to do with the events.

| Step | Behavior |
|---|---|
| Desired set | The consumer hands over its whole set whenever it changes, each symbol with an optional catch-up start. Nothing is sent before the first declaration, so a consumer still rebuilding its state never sends an empty `sync` by accident; an empty declaration (the gateway at startup) is a real `sync` of nothing |
| Mirror | The set as kunlun-quote last reported it (`active`). While in step, the client sends `add` for desired symbols missing from it and `remove` for mirrored symbols outside the desired set; refused symbols are not asked for again until the next `sync` |
| `sync` | The whole desired set (at most 500 symbols): on every new link, on a new `server_epoch`, on a push gap, after a truncated catch-up, after a failed request (retried from 500 ms, doubling up to `resync_ms`), and every `resync_ms` (default 60,000 ms) |
| First request | Waits up to 2 s for the channel's first connection |
| Order | Batches are delivered strictly in `push_seq` order; a batch beyond the expected number is held back (at most 4,096) and a `sync` is sent. After a `sync` answer the consumer gets the answer, its catch-up, then the held batches below the answer's `next_push_seq` |
| Duplicates | A bar whose `rev` is not newer than one delivered for the same `(symbol, bar_end_us)` is dropped (128 bars remembered per symbol); bars of symbols outside the desired set and events of unknown markets are dropped |
| Link | A request that fails or times out (`request_timeout_ms`, default 3,000 ms, which also exposes half-open connections) reports the link down, the next answered request reports it up; a refusal is reported as such and retried at the reconciliation pace |
| Features | `SubscriptionClient::start_with_features(settings, features, channel)` sends the features with every control request (`start` declares none); the start log `quote.client: started` names them |
| Calendar | With `calendar` declared: the calendar of an answer is delivered as a `calendar` event first in the events that follow the answer (before its catch-up); pushed calendars in stream order. A calendar whose `sha256` equals the last one delivered is dropped, but the first one after a start is always delivered; one that fails its checks is dropped (`quote.client: calendar.invalid`). After a `sync` answer that carries a calendar, calendars in held batches numbered below its `next_push_seq` are dropped (they are older). Without the declaration every calendar is dropped. Each delivered calendar logs `quote.client: calendar.received subscriber=… version=… sha256=…` |
| Instruments | With `instruments` declared: every `instruments` event is delivered in stream order, without deduplication; without the declaration they are dropped |

How each subscriber uses it:

- **kunlun-order** (`order-cna`): the desired set is rebuilt from the journal before the engine starts, so its first
  request after a restart is a `sync` of exactly the symbols that still have resting orders, each with the acceptance
  time of its earliest order as `since_us`; a symbol whose last order filled, was canceled, or expired is removed.
  Complete bars drive the fills; `session_closed` (or a closed day in an answer's schedule, forwarded after that
  answer's catch-up) expires the day's resting orders; bars sent again by a catch-up fill nothing twice. With
  `[calendar] source = "quote"` it declares `calendar` and replaces the engine's holidays with every calendar it
  receives ([configuration §5.11](../configuration.md)).
- **kunlun-position** (`position`): the poll list without catch-up starts, declared once its state is recovered (§12.10).
  With `[calendar] source = "quote"` it declares `calendar`; every calendar it receives decides the target day of the
  clients' trading targets from then on and is cached ([configuration §13.17](../configuration.md)).
- **kunlun-gateway** (`gateway`): the empty set at startup, which removes whatever an earlier run left subscribed;
  afterwards the union of its client connections' symbols (`add` for a symbol's first connection, `remove` after its
  last). Pushed values are fanned out to the connections ([client-v1](client-v1.md)). With `[instruments]` on it
  declares `instruments` and sends every `instruments` event to every logged-in connection as `MarketNotice` kind 6.
- **kunlun-account** (`account`): the empty set with the `calendar` feature, declared once at start; the calendars go
  to the off-hours queue (§22).

### 12.7 Quote Query (`0x14`)

A query asks for the latest quotes of some symbols without subscribing them. kunlun-position uses it with
`[quote] source = "service"`; it also serves diagnostics. With `[calendar] source = "quote"` kunlun-position sets
`calendar: true` on its first request and then on the first request once 60 s of its engine clock have passed since the
last answered request that carried it (a request that fails or goes unanswered passes the turn to the next one); while
its poll list is empty it sends a request without symbols that asks for the calendar alone, once it is due.

```json
{ "request_id": 42, "client": "position",
  "symbols": [ { "market": 2, "symbol": "600519" }, { "market": 1, "symbol": "EURUSD" } ] }
```

```json
{ "request_id": 42,
  "quotes":  [ { "market": 2, "symbol": "600519", "trading_day": 20261030,
                 "last": "1710.00", "prev_close": "1700.00", "close": "1710.00",
                 "ts_us": 1793343600000000, "status": "normal",
                 "fresh_until_us": 1793583300000000, "bar_end_us": 1793343600000000,
                 "period_s": 300, "bar_final": true } ],
  "unknown": [ { "market": 1, "symbol": "EURUSD" } ] }
```

| `QuoteRequest` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the client; the response must carry the same value |
| `client` | String, 1–32 characters | Yes | Requesting service (`position`) |
| `symbols` | Array of `QuoteSymbol`, at most 500 (`MAX_QUOTE_SYMBOLS`) | Yes | Symbols whose latest quotes are wanted; may be empty when `calendar` is `true` |
| `calendar` | bool | No (default `false`, written only when `true`) | Also return the A-share trading calendar |

| `QuoteSymbol` field | Type | Required | Meaning |
|---|---|---|---|
| `market` | u8 | Yes | 1 FX, 2 A-shares |
| `symbol` | String, 1–16 characters, no spaces or control characters | Yes | Instrument symbol (`EURUSD`, `600519`) |

| `QuoteResponse` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | The request's `request_id` |
| `quotes` | Array of `QuoteSnapshot`, at most 500 | No (omitted when empty) | One snapshot per known symbol |
| `unknown` | Array of `QuoteSymbol`, at most 500 | No (omitted when empty) | Requested symbols the service does not know |
| `not_subscribed` | Array of `QuoteSymbol`, at most 500 | No (omitted when empty) | Known symbols that nobody subscribes and that have no data at all (a query never subscribes) |
| `calendar` | `CalendarSnapshot` (§12.3) | No | With `calendar: true` in the request: the trading calendar; omitted while kunlun-quote has none. The receiver checks it |

| `QuoteSnapshot` field | Type | Required | Meaning |
|---|---|---|---|
| `market`, `symbol` | as in `QuoteSymbol` | Yes | The symbol |
| `trading_day` | u32 `YYYYMMDD` | Yes | Trading day the quote belongs to, in that market's own calendar |
| `last` | Price string | No | Latest trade price (kunlun-quote: the close of the newest bar) |
| `bid`, `ask` | Price string | No | Best bid and best ask |
| `prev_close` | Price string | No | Close of the trading day before `trading_day` (the reference price) |
| `close` | Price string | No | Official close of `trading_day`, once the market has closed |
| `ts_us` | i64 ≥ 0 | Yes | Time of the quote at its source, UTC unix microseconds (kunlun-quote: the bar's end) |
| `status` | String | Yes | `normal`, `halted`, `no_trade`, `stale`, or `unknown` (§12.8) |
| `fresh_until_us` | i64 | No | Time until which the service vouches for the price |
| `bar_end_us` | i64 | No | End of the bar `last` comes from |
| `period_s` | u32 | No | Period of that bar in seconds (A-shares: 300) |
| `bar_final` | bool | No | Whether that bar is complete (`false` while it is still forming) |

- Prices are positive decimal strings (`"1710.00"`, `"1.08345"`), never JSON numbers, with at most 18 decimal places;
  their digits are kept exactly (`kunlun_common::market::parse_scaled`).
- A request or response that cannot be decoded, or breaks a message rule (a client name, a symbol count, a symbol of a
  request), fails as a whole. A snapshot that breaks its own rules (unknown market, empty or long symbol, a date that is
  not `YYYYMMDD`, a negative `ts_us`, a price that is not a positive decimal) is dropped by the client alone; so is a
  snapshot of a symbol that was not requested.
- Freshness: never while `stale`; with `fresh_until_us`, until that time; without it, within the client's own window
  (`[quote] stale_ms`) since it received the quote.
- kunlun-quote answers from memory with `commit_with_reply(seq, STATUS_OK, QuoteResponse JSON)`: a symbol with data
  gets its snapshot, `stale` and without `fresh_until_us` when nobody subscribes it (and `stale` while the source's
  breaker is open); a known symbol without data that nobody subscribes goes to `not_subscribed`; a symbol of a market it
  does not serve, or one the market does not know, goes to `unknown`. A query never starts a subscription.

### 12.8 Quote Status

| Status | Meaning | What position does |
|---|---|---|
| `normal` | Trading normally | The quote's price is the mark (§12.9) |
| `halted` | Trading halted; the prices are the last ones before the halt | Same as `normal` |
| `no_trade` | No trade yet on `trading_day` (typically only `prev_close`, or quotes without a trade) | Same as `normal`; the price rule picks what is present |
| `stale` | The service's own data for the symbol is out of date | Shown (`/admin/marks`, `stale = true`) but never the mark |
| `unknown` | Status not known; also every status name the receiver does not know | Same as `normal` |

### 12.9 Mark Price of a Quote

`mark_price_of(snapshot, price_scale)` is the single rule; the first one present wins:

| Order | Price | Mark source |
|---|---|---|
| 1 | `last` | `quote` |
| 2 | `(bid + ask) / 2`, when both are present | `quote` |
| 3 | `bid` or `ask`, when only one side is present (for example at a price limit) | `quote` |
| 4 | `prev_close` | `prev_close` |
| — | none of them | no mark from this quote |

The result keeps every digit it was given and has at least the instrument's price scale (`"1710"` at scale 2 is `1710.00`); the midpoint is exact, with one more decimal place when the two sides differ by an odd number of units (`1.08345`/`1.08346` → `1.083455`). The status does not enter the rule. A price that is not a positive decimal counts as absent.

### 12.10 Client Behavior (kunlun-position)

| Step | Behavior |
|---|---|
| Symbols | The poll list: every symbol any account holds; every symbol traded on its market's current trading day (a symbol nobody holds leaves `[quote] poll_linger_ms` after its last fill, or at the market's rollover when that is 0); the symbols of `[quote] watchlist_file`; and every enabled instrument of `[position] instruments` with `include_instruments`. Shown by `GET /admin/quote/watchlist` with each symbol's sources, latest quote, time received, freshness deadline, whether the service reported it unknown, and its subscription state |
| `source = "subscribe"` (default) | The poll list is position's subscribed set (§12.6), declared once its state is recovered and again on every change. Answer snapshots and pushed bars become one quote per symbol (`last` = the newest bar's close, `ts_us` = its end, the update's `fresh_until_us`, the previous close of the same trading day, `close` once the last bar of the day's sessions is complete); an older bar never replaces a newer quote. `market_state` re-sends every quote of the market fresh at least until the notice's deadline; `source_degraded` re-sends them `stale`. Nothing is polled; FX symbols are refused by the service with 4007 and shown as refused |
| `source = "service"` | Every `[quote] poll_interval_ms` (default 3 s), the list in chunks of `max_symbols_per_request` (default 500) as `0x14` queries, one at a time, each within `request_timeout_ms`. A chunk that fails or times out is counted (`quote_failures_total`, `quote_timeouts_total`) and the other chunks still run. Failures are logged once, then once more as an error if the service stays down, then once on recovery |
| `source = "file"` | Quotes read from a file (development and tests; a missing file behaves like a service outage) |
| Freshness | A quote is the mark until its `fresh_until_us`, or, without one, for `[quote] stale_ms` (default 30 s) after it was received; never while `stale`. Without a fresh quote the symbol falls back to its last trade, then its previous close. While the link to the service is down nothing changes: each quote stays fresh until its deadline. Fills, positions, and the export never wait for quotes |
| Mark priority | Manual mark → fresh quote → last trade → previous close (the close frozen at the rollover, else the quote's `prev_close` for the current trading day) → opening-lot price |
| Closes | At a market's rollover, a symbol's close is its manual mark, else the `close` a quote reported for the day that ends, else its current mark |
| Export | When a quote moves a mark (or turns stale), every node holding the symbol is sent to kunlun-data again within `[data_export] mark_refresh_ms` of its level, and the symbol's `position_mark` row follows |
| Day range | The low and high of the bars received (a revised bar replacing its earlier revision) make the symbol's range of the bar's trading day, completed from kunlun-data's bars (K23, §11.6): the prices the max drawdown values a position at before the close ([architecture §4.6](../architecture.md#46-positions-and-pnl)) |

With `[quote] enabled = false` nothing is subscribed or polled; the poll list is still kept and shown.

### 12.11 Example

Envelope payload of a `0x14` request for one symbol (`0x14` followed by JSON, shown as text) and the reply bytes:

```text
14 7B 22 72 65 71 75 65 73 74 5F 69 64 22 ...    = 0x14 + {"request_id"
{"request_id":7,"client":"position","symbols":[{"market":2,"symbol":"600519"}]}

reply (ProcessReply, status 0x00):
{"request_id":7,"quotes":[{"market":2,"symbol":"600519","trading_day":20261030,"bid":"1709.99",
 "ask":"1710.01","prev_close":"1700.00","ts_us":1793334000400000,"status":"no_trade"}]}
```

The snapshot has no `last`, so its mark is the midpoint `1710.00` with mark source `quote`.

Envelope payload of a `0x15` request of kunlun-gateway at startup, and its answer:

```text
15 7B 22 72 65 71 75 65 73 74 5F 69 64 22 ...    = 0x15 + {"request_id"
{"request_id":1,"subscriber":"gateway","instance":8812345,"op":"sync","items":[]}

reply (ProcessReply, status 0x00):
{"request_id":1,"server_epoch":3,"next_push_seq":1,"active":[],"removed":[{"market":2,"symbol":"600519"}],
 "schedules":[{"market":2,"cycle_s":300,"bar_period_s":300,"state":"closed","fresh_until_us":1793670030000000,
 "session_closed_day":20261102}]}
```

### 12.12 Admin Query (`0x1A`)

The listener also answers read-only admin queries: K31, kunlun-system's link for the manager-app's trading calendar
and quote subscriptions pages (channel label `quote_admin`, §23). A query changes nothing, never starts a crawl or a
fetch, and is answered from memory without waiting on the store. Types: `kunlun_common::quote::admin`.

```json
{ "request_id": 41, "client": "system", "kind": "calendar_status", "market": "cna" }
```

| `QuoteAdminQuery` field | Type | Required | Meaning |
|---|---|---|---|
| `request_id` | u64 | Yes | Chosen by the client; echoed in the answer |
| `client` | String, 1–32 characters, no spaces or control characters | Yes | Querying service; must be in quote's `[admin_query] clients` |
| `kind` | String, at most 32 characters | Yes | `calendar_status` or `fetch_status`; read as text, so an unknown kind still decodes |
| `market` | String, at most 8 characters | Yes | `cna` |

| `kind` | Field of the answer |
|---|---|
| `calendar_status` | `result`: the `CalendarStatus` below |
| `fetch_status` | `fetch`: the `FetchStatus` below |

An answer carries exactly one of `result`, `fetch` and `error`: `{"request_id":41,"result":{…}}`,
`{"request_id":42,"fetch":{…}}` or `{"request_id":43,"error":{"code":"unknown_kind","text":"…"}}`. kunlun-quote always
answers with status `0x00`:

| Check, in order | `error.code` |
|---|---|
| The query cannot be decoded or breaks a message rule (`request_id` echoed when it can be read, else 0) | `invalid` |
| `[admin_query] enabled = false` | `disabled` |
| `client` not in `[admin_query] clients` | `not_allowed` |
| `kind` other than `calendar_status` and `fetch_status` | `unknown_kind` |
| `market` other than `cna` | `invalid` |
| `calendar_status` with `[calendar] enabled = false` | `disabled` |

Otherwise a `calendar_status` query's `result` is the `CalendarStatus` of the trading calendar, the view of quote's
`GET /admin/calendar` ([configuration §14.15](../configuration.md)) limited to last year, this year, next year, and the
years with pending versions, and to at most 16 years, 16 pending versions, 16 alerts, 64 emergency changes, and 10
upcoming holidays:

```json
{ "market": "cna", "as_of_us": 1796311800000000, "enabled": true,
  "calendar_version": 3, "sha256": "sha256:…", "version_applied_us": 1795081800000000,
  "years": [
    { "year": 2026, "state": "applied", "revision": 2, "source": "sse", "decided_by": "auto",
      "applied_us": 1795081800000000, "holiday_count": 19, "cross_check": "szse_match", "replaced_source": "file" },
    { "year": 2027, "state": "missing", "provisional": ["2027-01-01"] } ],
  "pending": [],
  "last_run": { "trigger": "startup", "started_us": 1795081500000000, "finished_us": 1795081530000000,
                "outcome": "ok", "requests": 15, "detail": "" },
  "next_run_us": 1796823000000000, "retry": null,
  "alerts": [], "overrides": [], "upcoming_holidays": ["2027-01-01"] }
```

| `CalendarStatus` field | Meaning |
|---|---|
| `calendar_version`, `sha256`, `version_applied_us` | Version and content hash of the effective calendar, and when that version took effect |
| `years[].state` | `applied` (an applied version exists), `waiting_szse` (the SSE notice is parsed; SZSE has not published its calendar yet and the schedule retries by itself), `pending_admin` (a version waits for an administrator), `missing` (no SSE notice yet; `provisional` lists the provisional closures); a state the reader does not know reads as unknown. An applied year with a waiting version stays `applied`, the version is listed in `pending` |
| `years[].source`, `decided_by`, `applied_us`, `holiday_count`, `cross_check`, `notice_title`, `notice_date`, `replaced_source` | The applied version (omitted when absent); `source` `sse`, `file`, or `import`; `cross_check` `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable`, `skipped` |
| `pending[]` | `year`, `revision`, `created_us`, `reason`, `cross_check`, the dates `added` and `removed` compared with the applied version, `source_url`, `notice_title` |
| `last_run`, `next_run_us`, `retry` | The latest crawl (`trigger`, start and end, `outcome`, `requests`, `detail`), the next scheduled one, and `{attempt, next_us}` while backing off; `null` when absent |
| `alerts[]` | `{event, level, since_us, detail}` with the calendar alert events and `level` `info`, `warn`, or `error` |
| `overrides[]`, `upcoming_holidays` | Emergency changes in force; the next weekday closures from today on |

A `fetch_status` query's `fetch` is the `FetchStatus` of the A-share market, the same JSON as quote's
`GET /admin/fetch` ([configuration §14.14](../configuration.md)): how the bars are fetched, built from the service's
memory (it starts over when the service restarts).

```json
{ "market": "cna", "as_of_us": 1793586300000000, "trading_day": 20261102, "state": "open",
  "settings": { "cycle_s": 300, "bar_period_s": 300, "settle_s": 30, "min_interval_ms": 1000, "jitter_pct": 20,
                "reserve_pct": 10, "overflow": "stretch", "max_symbols": 0, "request_timeout_ms": 5000, "history_bars": 1536 },
  "capacity": { "budget_ms": 270000, "symbols": 270, "active": 123, "effective_cycle_s": 300, "first_queue": 0, "history_pending": 2 },
  "round": { "kind": "regular", "at": "10:05:30", "started_us": 1793585130000000, "done": 40, "total": 123,
             "spacing_ms": 2195, "effective_cycle_s": 300, "need_ms": 41200, "late_ms": 0 },
  "next_round": { "kind": "regular", "at": "10:10:30", "at_us": 1793585430000000 },
  "rounds": [ { "trading_day": 20261102, "kind": "regular", "at": "10:00:30", "started_us": 1793584830000000,
                "ended_us": 1793585096000000, "symbols": 123, "spacing_ms": 2195, "effective_cycle_s": 300,
                "need_ms": 140500, "max_late_ms": 800, "ok": 122, "unknown": 0, "empty": 0, "anomaly": 1,
                "skipped": 0, "fallback": 1, "first": 0, "overrun_skipped": 0, "end": "done" } ],
  "today": { "since_us": 1793577600000000, "requests": 4321, "overruns": 0, "stretched_s": 0, "max_active": 125,
             "capacity_high_us": null, "fallback": { "primary_failed": 10, "primary_paused": 0 } },
  "sources": [ { "name": "eastmoney", "role": "primary", "rank": 0, "serving": true,
                 "breaker": { "state": "closed", "until_us": null, "consecutive": 0, "backoff_s": 30, "trips": 0, "last_reason": null },
                 "clock_skew_ms": 812,
                 "today": { "ok": 4300, "unknown": 0, "empty": 3, "anomaly": 10, "blocked": 0, "trips": 0,
                            "latency_ms": { "p50": 200, "p95": 1000, "max": 5012,
                                            "buckets": [[100, 900], [200, 2800], [500, 400], [1000, 150], [2000, 40], [5000, 20], [10000, 3], [null, 0]] } } } ],
  "symbols": [ { "symbol": "600519", "exchange": "sse", "active": true, "tier": 1, "subscribers": ["gateway", "order-cna"],
                 "watchlist": false, "lingering_until_us": null, "unknown": false, "empty_streak": 0, "history": "done",
                 "last_fetch_us": 1793585130000000, "last_success_us": 1793585130190000, "last_outcome": "ok", "last_source": "eastmoney",
                 "next_fetch_us": 1793585430000000, "next_fetch_estimated": true,
                 "newest_bar_us": 1793585400000000, "fresh_until_us": 1793585760000000,
                 "today": { "fetches": 25, "ok": 25, "failed": 0, "avg_ms": 210, "max_ms": 900 },
                 "recent": [ { "t_us": 1793585130000000, "job": "round", "source": "eastmoney", "outcome": "ok",
                               "ms": 190, "late_ms": 0, "bar_lag_s": 30 } ] } ],
  "revise": { "enabled": true, "source": "sse", "at": "15:20", "day": 20261030, "state": "idle",
              "symbols": 120, "served": 64, "changed": 410, "relabeled": 2662, "inserted": 0, "failed": 0,
              "attempts": 1, "finished_us": 1793344892000000 } }
```

| `FetchStatus` field | Meaning |
|---|---|
| `trading_day`, `state` | Local date (`YYYYMMDD`) and market state (`open`, `break`, `closed`, `non_trading`, `unknown`) |
| `settings` | `[markets.cna.schedule]` and the request timeout: `cycle_s` (`C`), `min_interval_ms` (`m`), `reserve_pct` (`r`), `overflow` (`stretch`, `reject`), `history_bars` (0 without history fetches) |
| `capacity` | `budget_ms` = `C × (1 − r)`, a round's time for regular fetches; `symbols` = `budget_ms / m`; `active`, `effective_cycle_s`, `first_queue` (waiting for their first fetch), `history_pending` |
| `round` | The running round (`kind` `regular`, `break_sweep`, `close_sweep`; local `at`; `done` of `total` slots; `need_ms` so far; `late_ms`, the largest slot delay so far); `null` between rounds |
| `next_round` | The round after the running one (today's next, else the next trading day's first); `null` when none is known |
| `rounds[]` | Finished rounds of the current and the previous trading day, oldest first, at most 128: `need_ms` (each request counts `max(m, duration)`; `need_ms / budget_ms` is the round's time use), `max_late_ms`, answers by outcome, `fallback`, `first`, `overrun_skipped`, `end` (`done`, `deadline`, `sweep_due`, `holiday`, `calendar`, `day_end`) |
| `today` | Since `since_us` (the later of the local day's start and the service's start): `requests`, `overruns`, `stretched_s`, `max_active`, `capacity_high_us` (when `fetch.capacity_high` was logged), `fallback{primary_failed, primary_paused}` |
| `sources[]` | The chain in rank order, the primary, then the fallbacks (at most 4): `role` (`primary`, `fallback`), `rank` (0 the primary, then 1, 2, …; read as 0 when absent), `serving` (the first source whose breaker lets a request), `breaker{state, until_us, consecutive, backoff_s, trips, last_reason}`, `clock_skew_ms`, `today` by outcome with `trips` and `latency_ms{p50, p95, max, buckets}` (`buckets`: at most 8 `[upper bound ms, requests]`, the last bound `null`; the percentiles are bucket bounds) |
| `symbols[]` | Every symbol active since the service started, by symbol (at most 4,096: beyond that the active ones first, then the most recently fetched): `tier` in the round order (1 first; `null` while inactive), `subscribers`, `watchlist`, `lingering_until_us`, `unknown`, `empty_streak`, `history` (`off`, `unchecked`, `due`, `running`, `done`), `last_fetch_us`, `last_success_us`, `last_outcome`, `last_source` (`-` before the first fetch), `next_fetch_us` with `next_fetch_estimated` (a projection beyond the running round; `null` while inactive), `newest_bar_us`, `fresh_until_us`, `today{fetches, ok, failed, avg_ms, max_ms}`, `recent[]` (the newest ten requests, oldest first: `t_us`, `job` `first`, `round`, `sweep`, `history`, `source`, `outcome`, `ms`, `late_ms`, `bar_lag_s`) |
| `revise` | The after-close revision of the day's Shanghai bars by the exchange (`FetchRevise`, quote's `[markets.cna.revise]`): `enabled`, `source` (`sse`), `at` (local `HH:MM`), `day` (`YYYYMMDD` of the counts; `null` before the first run), `state` (`off`; `idle` until today's run starts, the counts then being of `day`; `running`; `waiting` for the next attempt; `done`; `failed`, given up; `done` and `failed` are today's), `symbols` (with bars of the day), `served` (the Shanghai-listed ones), `changed`, `relabeled`, `inserted` (bars), `failed` (symbols whose last request failed), `attempts`, `finished_us`. `null`, or absent, from a kunlun-quote without it |

Times are UTC microseconds, `at` is local `HH:MM:SS`; absent values are `null`, never left out. Literals other than
`CalendarStatus.years[].state` are text, so a newer kunlun-quote can add values without breaking an older reader;
unknown fields are ignored on both sides, and a missing `FetchStatus` field reads as its default. An answer beyond a
limit breaks the message rules. A kunlun-quote without admin queries answers `0x1A` with `STATUS_ERR`, as any unknown
payload kind. Counted in `kunlun_quote_admin_queries_total{outcome}`.

---

## 13. K14: reply → position (Report Copies)

reply copies every Ver=11 report it forwards to dispatch to kunlun-position, which books positions and PnL from them. The copy never holds up reply: it is sent after the K6b send, bounded in time, behind a circuit breaker, and it is not part of the K6a commit condition. Copies that are skipped or lost are recovered by position from reply's FIX log (§13.4). The channel is a `RedundantChannel<TcpTransport>` labelled `reply_position` to reply's `[position_link] addr` (default `127.0.0.1:9120`, position's `[intake] bind`), client role `reply   `, server role `position`, cumulative acknowledgments, one slot.

### 13.1 Payload

```text
envelope payload = [0x06 PayloadKind::Ver11Reply][Ver=11 frame]
```

The bytes are exactly those of the K6b payload (§6.3, §6.4): the same `reply_seq`, account header, and FIX message.

### 13.2 Sender Behavior (reply, `[position_link] enabled = true`)

| Step | Behavior |
|---|---|
| When | After the report was handed to dispatch (K6b `send_until_ok`), the same frame is offered to position |
| How | `send_bounded_with_ack`, the whole offer limited to `send_deadline_ms` (default 5 ms); the acknowledgment ticket is watched in the background and only counted |
| Breaker | `breaker_failures` consecutive failed or timed-out offers (default 3) open the breaker: copies are skipped without touching the channel. After `breaker_cooldown_ms` (default 1,000 ms) the next copy is a probe; success closes the breaker, failure opens it again. Log lines are written on transitions only |
| Commit | reply's K6a commit waits only for dispatch's acknowledgment; K14 never enters it, so a stopped or slow position costs reply at most one deadline per report until the breaker opens |
| Outbox | `[redundant_channel.overrides.reply_position]`: one slot, 256 MiB outbox, `seq_rebase_resend_sent_frames = true`; copies accepted by the channel while position restarts are delivered after it reconnects |

With `[position_link] enabled = false` (the code default) reply opens no connection and behaves exactly as without position. The copies are counted in reply's periodic `reply.metrics:` log line (`pos.sent`, `pos.fail`, `pos.tmo`, `pos.skip`, `pos.brk.open`, `pos.brk.close`, `pos.acked`, `pos.dropped`; enabled only).

### 13.3 Server Behavior (kunlun-position)

- One intake worker handles payloads in arrival order: source check (`[intake] allowed_peers`), first byte `0x06` (other kinds are dead-lettered `unsupported_payload_kind`), Ver=11 decoding, then booking by the engine. Queries and target changes on the same listener, `0x12` and `0x19` from dispatch (K15, §14) and `0x17` from kunlun-system (K27, §19), are handed to tasks of their own before these steps.
- Booking: a report whose `(49, 56, 34)` key of its trading day was already booked is a duplicate (a `43=Y` resend keeps tag 34). `150=F` fills move positions (tags 31/32; tag 14 only detects missed copies); `150=0/4/5/8/C` update order status; `35=9` changes nothing. The fee and tax of each fill are computed at booking from `[charges]` and recorded with it.
- The worker commits the payload's sequence only after the engine applied the report and appended it to its WAL; a payload that cannot be booked is dead-lettered (reason codes in [error codes §8](../error-codes.md#8-kunlun-position-dead-letter-reason-codes)) and committed, so bad input never stalls the channel.
- Gaps: a `reply_seq` that skips numbers, or a fill whose tag 14 differs from the order's known cumulative quantity plus tag 32, shows that copies were missed; with `[reconcile] on_reply_seq_gap` / `on_cum_gap` the report waits (at most `gap_wait_ms`) while the FIX log is read back, so each track keeps ExecID order.
- position binds the K14/K15 listener only after recovering its state (snapshot, WAL, FIX-log read-back, catch-up rollovers); until then reply's copies wait in its outbox or are skipped behind the breaker.

### 13.4 Reading Back reply's FIX Log

| Item | Rule |
|---|---|
| Files | `{[reconcile] fix_log_dir}/{UTC YYYYMMDD}/reply-fix.log`, the log reply writes (`[fix_log]`, default under reply's `logs_dir`); position must run on reply's host, with `fix_log_dir` naming the same directory (the same working directory and `./logs`, or an absolute path) |
| Lines | `[{timestamp}] [INFO] FIX {message}` with SOH written as spaces; other lines are skipped. Only complete lines (ending in `\n`) are read; a partial last line waits for the next pass |
| SOH rebuild | A space followed by `<digits>=` becomes SOH, and trailing spaces become the final SOH; the rebuilt message must pass the FIX checksum (tag 10). A line that does not is dead-lettered `fixlog_unrecoverable` (Tag 58 text with such a space pattern is the only cause) |
| Booking | The account comes from tags 57 and 1; the message goes through the same dedup and booking as a K14 copy, so reports already booked are duplicates |
| Progress | Byte offsets per UTC date are kept in the WAL (record `0x08`) and the snapshot; dates older than `keep_fill_days + 1` are dropped. A first start in an empty data directory skips earlier dates |
| When | At startup (before the listener binds), every `interval_ms`, and whenever a K14 copy shows a gap |

---

## 14. K15: dispatch → position (Client Position Queries and Target Changes)

Client queries of kinds 5 (positions), 6 (account PnL), 7 (order PnL), 8 (targets), and 9 (cash) are answered by kunlun-position, and so are the clients' target changes (`TargetSet`, `0x14`, [client-v1 §4.10](client-v1.md#410-targetset-0x14)); dispatch forwards them over K15 and delivers the answer to the session. (The manager-app's fund PnL reaches position over K27 from kunlun-system, §19.) The channel is a `RedundantChannel<TcpTransport>` labelled `position_query` to dispatch's `[position_link] addr` (default `127.0.0.1:9120`, the K14 listener), client role `dispatch`, server role `position`, cumulative acknowledgments, one slot. Each query and each target change is a `send_request`; position answers with `commit_with_reply` (§2.6). Types and codec: `kunlun_common::position::wire`.

### 14.1 Payloads

```text
query   = envelope payload [0x12 PayloadKind::PositionQuery][u64 session_id][client Query payload]
reply   = ProcessReply payload, status 0x00: one or more complete client frames
          [u32 len][u8 0x92][QueryResponse payload], all with the query's request_id, the last with is_last = 1

target  = envelope payload [0x19 PayloadKind::PositionTarget][u64 session_id][client TargetSet payload]
reply   = ProcessReply payload, status 0x00: exactly one complete client frame
          [u32 len][u8 0x92][QueryResponse payload] with the TargetSet's request_id and is_last = 1
```

| Field | Type | Meaning |
|---|---|---|
| `session_id` | u64 | dispatch session that sent the query or the change (logged by position; recorded with an applied change) |
| client `Query` payload | `[11B full_account][u32 request_id][u8 kind][u64 arg]` | The client's payload byte for byte ([client-v1 §4.5](client-v1.md)) |
| client `TargetSet` payload | `[11B full_account][u32 request_id][u8 market][str8 symbol][u8 action][u8 side][u64 amount_minor][u32 base_rev][str8 note]` | The client's payload byte for byte ([client-v1 §4.10](client-v1.md#410-targetset-0x14)) |

The answer bodies (body kinds 3–7, 9, and 11–13, amounts as 128-bit integers with one amount-scale byte) are defined in [client-v1 §5.4](client-v1.md). Each frame fits the 64 KiB client frame limit; a long answer is split across several frames of the same reply. The answer to a target change is a single frame: body kind 6 with one row (the target after the change, or the current target with status `5013`), or an empty body with any other status.

### 14.2 Sender Behavior (dispatch)

| Step | Behavior |
|---|---|
| Checks | A query, as every query: its account must be the session's (`2206` Reject otherwise); no rate limit. A `TargetSet`: its account must be the session's (`Reject 2206`), then it takes a token of the account's order rate limit, the bucket of new orders, cancels, and replaces (`Reject 6001`); both `Reject`s carry `ref_msg_type = 0x14` and the `request_id` as `client_ref`. A `TargetSet` failing its field checks is a frame that cannot be parsed: `Reject 4005` with `client_ref = 0` |
| Routing | Kinds 5–9 and every `TargetSet` go to position, kinds 1–4 to account over K4; position queries and target changes do not depend on account's readiness, and account queries do not depend on position |
| Request | On its own task, `send_request` with `[position_link] request_timeout_ms` (default 6,000 ms); at most `max_in_flight` (default 256) queries and target changes wait at once |
| Answer | The parts must carry the request's `request_id`, the last one alone with `is_last`; the answer to a target change must be exactly one part whose body is target rows or empty. They are delivered to the session unchanged, whatever their status |
| No answer | One `QueryResponse` with the request's `request_id`, `is_last = 1`, empty body, and status `6003` (link down, timeout, refusal, invalid answer), `6001` (too many in flight), or `4004` (`[position_link] enabled = false`) |

dispatch's `/ready` shows `position_link_enabled` and `position_link_up` but does not depend on them; `/metrics` adds `position_queries_total`, `position_query_answered_total`, `position_query_failed_total`, `target_requests_total` (target changes past the account and rate checks), `target_answered_total` (answered by position, whatever the status), `target_failed_total` (answered by dispatch with `4004`, `6001`, `6003`, or `4005`), and the gauges `position_link_up`, `position_link_sent`, `position_queries_in_flight` (the last two count queries and target changes together). Debug logs: `dispatch.position: target.answered … status=…` and `dispatch.position: target.failed … err="…"`.

### 14.3 Server Behavior (kunlun-position)

- The intake worker routes by the first byte and hands a `0x12` payload to its own task at once (at most 64 run at the same time), so queries never delay reports; a `0x19` payload goes to a task of its own the same way (at most 64 target changes at once).
- The answer to a query is computed inside the engine task when the query arrives, from the same state, marks, and formulas as `/admin/positions`, `/admin/pnl`, `/admin/orders`, `/admin/targets`, and `/admin/funding`, for the query's account only. Nothing is cached: late fills, rebuilt days, re-marks, and quotes change the figures at any time.

| Query | Answer |
|---|---|
| `Positions` | One row per position track of the account (symbol × trade class), flat ones included |
| `PositionsIntraday` | The same rows, each with the day's fills of the track matched against each other (body kind 9) |
| `PositionsCosts` | The rows of `PositionsIntraday`, each with the round of the track and its liquidation cost (body kind 11; the same round as the symbol rows of K17 and K27) |
| `PositionsDrawdown` | The rows of `PositionsCosts`, each with the drawdown of the track (body kind 12): the window of its running round and the round that ended on its trading day, as the engine holds them, with the adverse point of today's range so far folded into `mdd` (the current quantity at today's low, or high for a short track) and without the point of the moment (`peak` up to the last close); K17 and K27 rows add the row's own point to the same state |
| `AccountPnl` | One row per (market, currency) the account has positions in |
| `AccountPnlDrawdown` | The rows of `AccountPnl`, each with the account's drawdown window in that market and currency (body kind 13): `peak` up to the last close, `mdd` with today's adverse point so far (the sum of its tracks' adverse values), without the point of the moment; `present` 0 before the account's first close there |
| `OrderPnls(0)` | Per track the carry row (`order_id` 0) and every order of the current trading day |
| `OrderPnls(id)` | That order's row; status `5006` when it is not an order of the account on a current trading day |
| `Targets` | One row per symbol the account has a position track in (any trade class, flat ones included) or an active target for, in market and symbol order, with the day's buy and sell totals of every trade class; status `4004` with `[targets] enabled = false` |
| `AccountCash` | One row per currency the account has cash, A-share fill flows, or FX positions in: the figures of K27's `cash` rows (§19); answered whatever `[targets] enabled` says |
| Kinds 1–4 | Status `4004`, empty body |
| Engine not answering within 5 s, or stopping | Status `6000`, empty body |
| Payload that is not a K15 request, source outside `[intake] allowed_peers` | `commit_with_reply(seq, STATUS_ERR, reason)`; dispatch answers the client with `6003` |

A target change is applied on the engine's control lane, in arrival order with every other control message. The
engine decides the change's target day ([client-v1 §7.9](client-v1.md#79-targets)), checks it against the key's
(account × market × symbol) version, writes a WAL record `0x0C` (`TargetRec`), syncs the WAL to disk, and only then
answers; the snapshot keeps every key ever changed, so versions survive restarts and replaying the WAL rebuilds the same
targets. The version rules, in order:

| # | Situation | Outcome |
|---|---|---|
| 1 | The key's last event has the current `rev` and the change's `base_rev`, action, side, amount, and note | Replay: nothing written, status `0` with the current row |
| 2 | An active target, `base_rev` = its `rev` | Applied, `rev + 1`, status `0` with the new row |
| 3 | No active target, `base_rev` 0 or the current `rev`, action set | Applied, `rev + 1`, status `0` with the new row |
| 4 | No active target, action clear | Nothing written, status `0` with the current row |
| 5 | Anything else | Status `5013` (`target_conflict`) with the current row |

| Other answers to a target change | Status |
|---|---|
| `[targets] enabled = false` | `4004`, empty body |
| A market other than A-shares, a symbol that is not an A-share code, an amount above `[targets] max_amount`, or a new active target beyond `[targets] max_per_account` of the account on the target day (replacing one does not add) | `5014` (`target_rejected`), empty body; the reason is only logged (`position.targets: rejected … rsn="market not supported"\|"amount too large"\|"too many targets"`) |
| The WAL record cannot be written (the change is not applied) or the WAL cannot be synced (the change stands; sent again it is a replay, answered once the WAL is on disk) | `6000`, empty body |
| Engine not answering within 5 s, or stopping | `6000`, empty body |
| Payload that is not a K15 target change, source outside `[intake] allowed_peers` | `commit_with_reply(seq, STATUS_ERR, reason)`; dispatch answers the client with `6003` |

A change resent after a reconnect (K15 acknowledges cumulatively, §2) meets rule 1 and is answered like the first time.
At a rollover every active target of an earlier day ends with an `expire` record carrying its day's buy and sell totals
(taken from the books before they roll; all 0 when the market was never on that day); a late fill that changes the
totals of an ended day writes a `revise` record with the new totals (same `rev`, next `revision`). Replaying the WAL
applies these records as they are; the `Rollover` record itself ends no target, and recovery writes an `expire` or
`revise` that a crash left out (`position.app: recovered … targets.restored=N`).

Counters: `kunlun_position_client_queries_total`, `kunlun_position_client_query_errors_total` (refused `0x12` and
`0x19` payloads), `kunlun_position_target_writes_total`, `kunlun_position_target_replays_total` (rules 1 and 4),
`kunlun_position_target_conflicts_total`, `kunlun_position_target_rejects_total`, `kunlun_position_target_expires_total`,
`kunlun_position_target_revisions_total`; gauges `kunlun_position_targets_active` and `kunlun_position_calendar_version`
(the version of kunlun-quote's calendar in use, 0 without one). Logs: `position.targets:
set|clear|rejected|conflict|replay|expire|expired|revised|wal.failed|sync.failed|apply.failed|calendar.exhausted`.

---

## 15. K16: system → position (Readiness Probe)

The launcher's TCP-connect probe of kunlun-position targets `127.0.0.1:9120` (§9). position binds that listener only after its recovery has finished, so the launcher starts account, dispatch, and reply only once position can take reports and queries.

---

## 16. K17: position → data (Positions and PnL)

kunlun-position sends every fill, FIFO match, PnL figure, history sample, mark, end-of-day lot, and change of a client's trading target to kunlun-data, which stores them in seven tables. The channel is a `RedundantChannel<TcpTransport>` labelled `position_data` to position's `[data_export] addr` (default `127.0.0.1:9110`, shared with K11), client role `position`, server role `data    `, cumulative acknowledgments (fixed), one slot. Types and validation: `kunlun_common::position::data`.

### 16.1 Payload

```text
envelope payload = [0x13 PayloadKind::PositionBatch][UTF-8 JSON of one PositionBatch]
```

```json
{ "boot_id": 4611686018427387904, "service": "position", "batch_seq": 42,
  "fills":   [ { "exec_id": "A20261030000000123", "trading_day": 20261030, "market": 2, "full_account": "A0010000001",
                 "fund": "A001", "symbol": "600519", "trade_class": 0, "order_id": 9002, "side": 1, "qty": 1000,
                 "px": "106", "amount": "106000", "fee": "106", "tax": "0", "ch_source": "config", "ccy": "CNY",
                 "transact_us": 1793334000000000, "applied_us": 1793334000001200, "source": "live" } ],
  "matches": [ { "close_exec_id": "…125", "open_exec_id": "…121", "rev": 0, "trading_day": 20261030, "market": 2,
                 "full_account": "A0010000001", "symbol": "600519", "trade_class": 0, "close_order_id": 9003,
                 "open_order_id": 9001, "open_day": 20261030, "qty": 1000, "open_px": "100", "close_px": "110",
                 "open_fee": "100", "open_tax": "0", "close_fee": "110", "close_tax": "0", "cost": "100100", "realized": "9790" } ],
  "pnl":     [ { "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 3, "node_key": "S|A0010000001|600519|0",
                 "fund": "A001", "full_account": "A0010000001", "symbol": "600519", "trade_class": 0,
                 "version": 1793334000500000, "is_final": false, "revision": 0, "fifo_rev": 1, "q_open": 0, "qty": 2000,
                 "cost": "206206", "avg_cost": "103.103", "avg_px": "103", "mark": "108", "mark_kind": "last_trade",
                 "mark_ts_us": 1793334000400000, "carry": "0", "trading": "20000", "day_pnl": "20000", "fee": "416",
                 "tax": "0", "day_net": "19584", "realized": "9790", "unrealized": "9794", "cum_realized": "9790",
                 "cum_fee": "416", "cum_tax": "0",
                 "intraday": { "round_qty": 1000, "round_buy_amt": "100000", "round_sell_amt": "110000",
                               "open_qty": 1000, "open_cost": "106000" },
                 "round": { "since_day": 20261030, "lc": "109.890000", "lc_qty": 1000, "lc_amt": "110000",
                            "lc_fee": "110", "lc_tax": "0", "ended_qty": 0 },
                 "drawdown": { "since_day": 20261030, "base": "0", "peak": "19584", "mdd": "0",
                               "capital": "10000000" } } ],
  "history": [ { "as_of_us": 1793334060000000, "…": "the fields of a pnl record" } ],
  "marks":   [ { "trading_day": 20261030, "market": 2, "symbol": "600519", "mark": "108", "kind": "last_trade",
                 "ts_us": 1793334000400000, "prev_close": "105" } ],
  "lots":    [ { "trading_day": 20261030, "market": 2, "full_account": "A0010000001", "symbol": "600519",
                 "trade_class": 0, "open_exec_id": "…121", "revision": 0, "open_day": 20261030, "open_order_id": 9001,
                 "qty": 1000, "open_px": "100", "open_fee": "100", "open_tax": "0", "close_mark": "108" } ],
  "target_events": [ { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                 "rev": 4, "base_rev": 3, "trading_day": 20261106, "action": "set", "side": 1, "amount": "3000000",
                 "prev_side": 2, "prev_amount": "500000", "source": "client", "session_id": 7340032000001,
                 "request_id": 12, "note": "分三天建仓", "ts_us": 1793930112000000 },
               { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                 "rev": 5, "base_rev": 4, "trading_day": 20261106, "action": "expire", "prev_side": 1,
                 "prev_amount": "3000000", "source": "rollover", "ts_us": 1793980200000000, "day_buy_qty": 1800,
                 "day_buy_amt": "3072600", "day_sell_qty": 200, "day_sell_amt": "342400" },
               { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
                 "rev": 5, "revision": 1, "base_rev": 4, "trading_day": 20261106, "action": "revise", "prev_side": 1,
                 "prev_amount": "3000000", "source": "rollover", "ts_us": 1793981000000000, "day_buy_qty": 1900,
                 "day_buy_amt": "3243600", "day_sell_qty": 200, "day_sell_amt": "342400" } ] }
```

| List | Table | Natural key | Stored by |
|---|---|---|---|
| `fills` | `position_fill` | `exec_id` | insert-ignore |
| `matches` | `position_fifo_match` | `(close_exec_id, open_exec_id, rev)` | insert-ignore |
| `pnl` | `position_pnl` | `(trading_day, market, level, node_key, ccy)` | upsert that replaces a row only with a greater `version` |
| `history` | `position_pnl_history` | the `pnl` key and `as_of_us` | insert-ignore |
| `marks` | `position_mark` | `(trading_day, market, symbol)` | upsert that replaces a row only with a greater `ts_us` |
| `lots` | `position_lot_eod` | `(trading_day, market, full_account, symbol, trade_class, open_exec_id, revision)` | insert-ignore |
| `target_events` | `position_target_event` | `(full_account, market, symbol, rev, revision)` | insert-ignore |

- Every list may be omitted when empty; optional fields are omitted when unset; unknown fields are ignored. Amounts and prices are decimal strings with at most ten decimal places (`DECIMAL(38,10)`); codes are integers (`market` 1 FX, 2 A-shares; `level` 0 total … 4 order; `trade_class` 0 cash, 1 margin buy, 2 short sell; `side` 1 buy, 2 sell); mark kinds are names (`none`, `last_trade`, `manual`, `prev_close`, `close`, `quote`, `seed`).
- `node_key`: `T`, `F|{fund}`, `A|{account}`, `S|{account}|{symbol}|{class}`, `O|{order_id}`, or `C|{account}|{symbol}|{class}` (carry row). `version` is position's engine-wide increasing figure version (`max(previous + 1, now_us)`, kept in its snapshot).
- `realized` and `unrealized` already include fee and tax; `fee` and `tax` are the day's totals; `day_net = day_pnl − fee − tax`.
- `fifo_rev` (symbol rows only, omitted when 0): the FIFO revision of the track's day those figures belong to. A rebuild of a track's day in ExecID order (a fill out of order, or a late fill of a kept day) sends the day's complete match set again with the next `rev`, and may leave a day with no match at all; the current matches of a track and day are the ones whose `rev` equals the `fifo_rev` of its symbol row of that `trading_day` (live and final).
- A recall of shares at a cost basis (K26, §18.1) closes lots without a fill: one `matches` row per lot taken, with `close_exec_id` `RECALL-{txn_uid}`, `close_order_id` 0, `close_px` the cost basis, `close_fee` and `close_tax` 0, `trading_day` the market's trading day when the recall was applied, and `realized` = `close_px × qty − cost`; the opening side is the lot's (`XFER-{txn_uid}-{n}` and `open_order_id` 0 for transferred lots). The rows carry the track's `fifo_rev` of that day and are sent again, ahead of the fills' matches, with every rebuild of the day. Their `realized` is part of the symbol row's `cum_realized` (the realized PnL of earlier days) and not of its `realized`; their closes enter the round's `lc_qty` and `lc_amt` like a sale. Example: `{"close_exec_id":"RECALL-01JD…","open_exec_id":"XFER-01JC…-1","rev":0,"trading_day":20261104,"close_order_id":0,"open_order_id":0,"open_day":20261102,"qty":500,"open_px":"12","close_px":"14","open_fee":"0","open_tax":"0","close_fee":"0","close_tax":"0","cost":"6000","realized":"1000",…}`.
- Symbol rows (level 3) carry `intraday`, the day's fills of the track matched against each other (the figures of [client-v1](client-v1.md) body kind 9, stored in the `intraday_*` columns), and `round`, the round of the track: the position since it last left zero. In `round`, `since_day` is the trading day the running round started (`0` for a position held before tracking started, and while the track is flat); `lc_qty`, `lc_amt` (Σ price × quantity, without charges), `lc_fee`, and `lc_tax` are the closes of the running round, and `lc` their liquidation cost, `(lc_amt − lc_fee − lc_tax) ÷ lc_qty` for a long round and `(lc_amt + lc_fee + lc_tax) ÷ lc_qty` for a short one, truncated to the symbol's price scale + 4 places like `avg_cost`; `ended_lc` and `ended_qty` describe the last round that ended on the row's trading day (cleared by the rollover). `lc` and `ended_lc` are decimal strings, omitted when absent (no closes yet; no round ended that day); quantities are integers, `lc_amt`, `lc_fee`, `lc_tax` amounts. The established cost of the round is `avg_cost`. A round runs exactly while `qty ≠ 0`, so `since_day = 0` with `qty = 0` is a flat track that only carries a round ended that day. `round` is omitted when the track has neither, and on every other level. It comes with the live records, the history samples, and the final records; kunlun-data stores it in the columns `round_since_day`, `lc`, `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`, `ended_lc`, `ended_qty` of `position_pnl` and `position_pnl_history` (NULL without it; `lc` and `ended_lc` cut toward zero beyond ten decimal places). A sender that does not write `round` leaves the columns NULL; a kunlun-data that does not know it ignores it.
- Rules of a `round` (a record that breaks one is dead-lettered alone): only on symbol rows; `since_day` 0 or a date; `lc_qty` and `ended_qty` not negative; `lc_amt`, `lc_fee`, `lc_tax` within `DECIMAL(38,10)`. `lc` and `ended_lc` have no rule: a long round closed below its charges has a negative one, and a symbol with seven or more price decimals has more than ten.
- Rows of the total, a fund, an account, or a symbol (levels 0 to 3) carry `drawdown`, the drawdown of the node's P&L to date `S = cum_realized + unrealized` (`kunlun_common::position::drawdown`; [client-v1](client-v1.md) body kinds 12 and 13): `since_day`, the trading day the window started; `base`, `S` then; `peak`, the highest `S` of the window; `mdd`, the largest fall from it (never negative), which also takes each day's adverse point before its close (a symbol row: `S` with the quantity at the close valued at the day's low when long, at its high when short; the total, a fund, or an account: the sum of its tracks' adverse values; a window that starts at a close takes none that day) and leaves `peak` as it is. `peak` and `mdd` include the row's own point: the close on `is_final` rows (with the day's adverse point from the ranges frozen at the rollover), the row's mark on live records and history samples (with the adverse point of today's range so far). `capital` is the denominator of the max drawdown percentage `mdd ÷ capital`: the account's net cash allocations (`transfers`) in the row's currency (a symbol row takes its account's), their sum over the accounts of a fund or of the whole book for the total; it is omitted without a cash record. Symbol rows also carry `ended_mdd` and `ended_pnl`, the max drawdown and the P&L (`S` at the end minus `S` at the start) of the round that ended on the row's trading day (the last one; cleared by the rollover). A symbol row's window is the running round of its track: it starts when the position leaves zero, at `S` before the opening part, and ends when the position is back at zero; a held track without one starts it at its next close. The window of an account, a fund, or the total starts at its first close, takes the closes and the adverse points, and never resets. The window fields are omitted while a node has none, and `drawdown` as a whole when a node has neither a window nor a round that ended (then without `capital` too); order rows never carry it. It comes with the live records, the history samples, and the final records; a final record carries the window as the rollover leaves it (the day's adverse point and close taken), and the corrections of §16.1's `is_final` bullet send it again with the drawdown recomputed from the changed day on. kunlun-data stores it in the columns `dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`, `ended_mdd`, `ended_round_pnl` of `position_pnl` and `position_pnl_history` (NULL without it). A sender that does not write `drawdown` leaves the columns NULL; a kunlun-data that does not know it ignores it.
- Rules of a `drawdown` (a record that breaks one is dead-lettered alone): not on order rows; `since_day`, `base`, `peak`, and `mdd` all set or all omitted, `since_day` a date; `ended_mdd` and `ended_pnl` both set or both omitted, only on symbol rows; `mdd` and `ended_mdd` not negative; every amount within `DECIMAL(38,10)`.
- Every row carries `market_value`, the signed value of its position at the row's mark (the close on `is_final` rows), the `market_value` figure of K27 (§19). Rows of the total, a fund, or an account (levels 0 to 2) carry the summary of their day, over the accounts of the node:
  - `cash`: `transfers` (cash allocated minus cash recalled), `flows` (the cash the A-share fills moved: sells minus buys, minus fee and tax), and `cash` (`transfers + flows` plus the FX PnL realized since first booked), each the sum over the node's accounts in the row's currency, as K27's `cash` rows of those accounts add up; omitted when none of them has a cash record or an FX position in that currency. A final record of a revision (the `is_final` bullet below) carries the flows as they stood at the end of its day (the fills of the later days taken out) and the transfers as they are when the revision is written.
  - `intraday_sum`: the `intraday` figures of the node's tracks of the row's market and currency added up: `realized`, `Σ round_sell_amt − round_buy_amt` (the round trips), and `unrealized`, `Σ open_qty × mark − open_cost` (the unmatched rest at each track's mark, the close on `is_final` rows), both gross of fee and tax; `partial` is `true` when a track that traded that day no longer keeps every fill of it, whose share is then left out of both sums.
  - `session`: whether the row's trading day is a trading day of its market by position's trading calendar (a trading weekday of the market that the calendar of `[calendar]`, §13.17 of [configuration](../configuration.md), does not list as a holiday).

  ```json
  { "trading_day": 20261126, "market": 2, "ccy": "CNY", "level": 1, "node_key": "F|A001", "fund": "A001", "version": 1795622700000000,
    "is_final": true, "revision": 0, "mark_kind": "none", "carry": "24000", "trading": "5900", "day_pnl": "29900", "fee": "0",
    "tax": "0", "day_net": "29900", "realized": "19500", "unrealized": "123000", "cum_realized": "19500", "cum_fee": "0",
    "cum_tax": "0", "market_value": "5978000", "accounts": 2,
    "cash": { "transfers": "7900000", "flows": "-5835500", "cash": "2064500" },
    "intraday_sum": { "realized": "1400", "unrealized": "4500", "partial": false },
    "session": true }
  ```

  They come with the live records, the history samples, and the final records. kunlun-data stores them in the columns `market_value`, `cash_transfers`, `cash_flows`, `cash`, `intraday_realized`, `intraday_unrealized`, `intraday_partial` (1 or 0), and `session_open` (1 or 0) of `position_pnl` and `position_pnl_history` (migration 7, `position day summary`; NULL without them, so symbol and order rows have `market_value` only). A sender that does not write them leaves the columns NULL; a kunlun-data that does not know them ignores them.
- Rules of the day summary (a record that breaks one is dead-lettered alone): `cash`, `intraday_sum`, and `session` only on levels 0 to 2; `market_value` and every amount of `cash` and `intraday_sum` within `DECIMAL(38,10)`.
- `is_final` rows are the end-of-day figures; a correction after the end of the day (late fill, corrected close) sends them again with a greater `version` and `revision` N, and its lots with `revision` N, for the changed day and every kept day after it.
- `target_events`: one row per change of a client's trading target, kept for good. `action` is `set` or `clear` (a client's change, `source` `client`), `expire` (the rollover ended the target, `source` `rollover`), or `revise` (a late fill changed the day totals of an expired target, `source` `rollover`); `manager` is a reserved `source`. `rev` rises by one with every `set`, `clear`, and `expire` of the (account, market, symbol) and is never reused; a `revise` keeps the `rev` of its `expire` and numbers itself with `revision` 1, 2, … (omitted, meaning 0, on every other action), so the final totals of an expired target are those of the row with the highest `revision` of its `rev`. `trading_day` is the target day; `side` and `amount` are the target after a `set` (omitted otherwise), `prev_side` and `prev_amount` the target it replaced or ended; `expire` and `revise` carry the target day's buy and sell totals of every trade class (`day_buy_qty`, `day_buy_amt`, `day_sell_qty`, `day_sell_amt`; notional without charges), all 0 when the market was never on that day. `session_id`, `request_id`, and `note` come with a client's changes only (omitted when 0 or empty).
- Rules of a target event (a record that breaks one is dead-lettered alone): an 11-character account and its fund as `fund`; `market` 1 or 2; `symbol` 1–16 characters; `ccy` three uppercase letters; `rev` at least 1 and `base_rev` below it; `trading_day` a date; a known `action` and `source`; `revision` at least 1 on a `revise` and 0 otherwise; `side` and `prev_side` 1 or 2 when present; amounts below `10^28`; `session_id` within a signed 64-bit integer; `note` at most 64 bytes.
- Batch rules are those of K11 (`boot_id` range, `service`); a record that breaks its own rules is dead-lettered alone (`invalid_position_row`), a payload that does not decode as a whole (`bad_json`, `invalid_batch`). `boot_id` and `batch_seq` only identify a payload in logs and dead letters: idempotency comes from the natural keys.

### 16.2 Sender Behavior (kunlun-position, `[data_export] enabled = true`)

| Records | Source | When | Never lost because |
|---|---|---|---|
| fills, matches | WAL fill and recalculation records, and the transfer records (`0x0B`) of recalls at a cost basis | as soon as they are written, at most `max_batch_rows` per payload | an export cursor (WAL day and offset, record `0x0A`) moves only over acknowledged payloads; WAL directories are kept until the cursor has passed them |
| target events | WAL target records (`0x0C`): a client's set or clear, an expiry at the rollover, a revision | as soon as they are written, in WAL order with the fills | the same cursor as the fills; a payload of target events alone moves it too |
| pnl | nodes changed by fills (each `pnl_flush_ms`) or by marks (each `mark_refresh_ms` of their level) | merged per node, newest figures only | after every connect the current days are sent in full |
| history | every node of `history_levels` | each `history_interval_ms` | not guaranteed (best effort): beyond `history_buffer_max` waiting samples the oldest are dropped and counted |
| marks | symbols whose mark changed | with the pnl flushes; stamped later than the last mark sent for the symbol, so a fallback to an older source still replaces the row | as for pnl |
| end of day | end-of-day files (`{day}.jsonl`, `{day}.r{N}.jsonl`) | after each rollover or revision | a per-market cursor of acknowledged (day, revision) |

Payloads are at most `max_send_bytes`; at most 64 wait for acknowledgment. A payload the channel does not take is offered again first. The engine never waits for the exporter: while kunlun-data is down, changes accumulate per node.

### 16.3 Server Behavior (kunlun-data)

Same as K11 (§10.4): the intake routes by the first byte (`0x10` logs and audits, `0x13` position records, `0x11` data queries to §11 and §21, `0x18` system-store requests to §20); the writer stores each table in its own transaction; the payload is committed only once every row is in the database or the spool; bad input is dead-lettered and committed. `[retention] position_history_days` (default 90) purges `position_pnl_history` by `as_of_us`; the other position tables, `position_target_event` included, are kept. `/ready` and `/metrics` count position payloads, rows, duplicates, and dead letters per table (`position_table_inserted_total{table="position_target_event"}` and so on); a rejected target event is dead-lettered with kind `position_target_event`. Spool files are written in format 3, the first that can hold `position_target_event` rows; files of formats 1 and 2 are still replayed.

---

## 17. K24: gateway → system Manager Relay

The manager-app connects to the gateway like a trading client (K1, TLS on `8888`); the type of the first frame decides
where the connection goes: `0x01 Login` to dispatch (K2, §3), `0x02 ManagerLogin` to kunlun-system's manager listener
(`[manager] system_addr` of the gateway, system's `[manager] bind`, default `0.0.0.0:7778`). Frame formats, the login,
the JSON operations, the events, and the error answers: [client-v1](client-v1.md). Implementation:
`kunlun_common::wire::manager` (frames), `kunlun_common::wire::relay` (the header shared with K2).

| Step | Behavior |
|---|---|
| Admission | The gateway applies to a manager connection everything it applies to a trading connection: TLS, the blocklist, the global and per-IP connection limits, and the handshake deadline |
| First frame | Read whole and checked for length (`1..=max_frame_bytes`); `0x02` selects the manager relay. With `[manager] enabled = false` the client gets `0x82 ManagerLoginResponse` with status `6003` (`reason` `not_served`) and is closed |
| Connect | TCP to `[manager] system_addr` within `connect_timeout_ms`; then the 32-byte RelayHeader (§3.1, the client's address and the accept time) and the login frame are written in one operation. An unreachable kunlun-system answers `0x82` status `6003` (`reason` `system_unavailable`, retriable) and closes; neither refusal counts as a failure of the client's address |
| Relay | Client → system: frames are split and length-checked like the trading relay, and a second `0x02` ends the connection as a protocol violation. System → client: bytes are copied unchanged. Completion in either direction closes both ends |
| system side | Accepts a connection that starts with `KLRH` only from `[manager] allowed_peers` and takes the client address from the header; a connection without the header only from a loopback address (direct tools on the Middle Office host). The first frame must be `0x02` within `handshake_timeout_ms`, else `0x82` status `2205` |

The gateway counts `manager_relays_total`, `manager_refused`, and `system_unavailable` in its periodic statistics line;
manager relays count in `relays_active`, so a gateway shutdown waits for them. Logs:
`gateway.conn: manager.not_served|system.unavailable|manager.relay.start|manager.relay.end|manager.relay.violation`.

---

## 18. K25, K26, and K7: Directory Subscriptions

kunlun-system publishes a daily directory of accounts and pending transfers in three views: `auth` for dispatch
(K25), `trading` for account (K7, on account's existing system connection), and `funding` for position (K26). dispatch
and position open a `SystemClient` of their own to `[directory] system_addr` (default `127.0.0.1:7777`), label
`system`, one slot. The full JSON (subscription, push, acknowledgment, publication rules) is in
[`../../services/system/PROTOCOL.md` §6](../../services/system/PROTOCOL.md#6-daily-directory-k7-k25-k26); the
following is a summary.

| Message | Direction | Payload |
|---|---|---|
| Subscription | consumer → system | `[0x03]{"action":"subscribe_directory","service","views":[…],"applied":[{"view","generation","digest"}]}`; answer `{"ok":true,"generation":n}` or `{"ok":false,"error":"…"}` |
| Push | system → consumer | `[0x06]{"manifest":{schema, generation, published_us, reason, base_generation?, ledger_hwm, effective_days, view, count, digest},"data":{"<view>":[…]}}` |
| Acknowledgment | consumer → system | `[0x07]{"generation","view","consumer","status":"applied"\|"rejected"\|"stale","digest","detail"?,"txn_results"?:[…]}` |

- The consumer subscribes after every connection, naming what it last applied; system pushes the current publication
  of every view that is behind and repeats it every `resend_unacked_ms` until acknowledged.
- `digest` = `sha256:` + lowercase hex SHA-256 of the view's entries as a canonical JSON array (key order, no
  whitespace, object keys in ascending byte order, absent optional fields left out).
- A consumer applies only a newer generation, keeps the applied push as its last-applied file (temporary file, sync,
  rename), and acknowledges every push. Generations only grow; a publication is stored through kunlun-data (K28) before
  it is pushed, except an emergency publication, which is pushed once system's emergency journal holds it and reaches
  only `auth` and `trading`.
- `reason` is `scheduled`, `catch_up`, `manual`, `security`, `emergency`, `risk` (§18.2), or `task` (§18.3). A
  consumer built before a reason existed cannot decode such a push: it acknowledges it `rejected` and keeps the view it
  applied (an account service without the risk control does so with every `risk` publication, one without tasks with
  every `task` publication).
- A consumer checks the digest over the entries as it decoded them. An account service built before an entry field
  existed drops the field, computes another digest, and refuses the whole view (`rejected`, the previous view stays in
  use). An optional field is left out when empty, so a view that does not use it keeps the digest earlier releases
  compute: a `trading` view without any `tasks` is accepted by every account service, and every account service must
  run a release that knows `tasks` before kunlun-system's `[tasks] enabled = true` publishes the first one.
  Likewise a `funding` entry's `cost_basis` (§18.1): a position service built before it refuses every `funding` push
  that holds a transfer of shares with a cost basis, so position must run a release that knows it before
  kunlun-system publishes one.

### 18.1 K26 at kunlun-position

A `FundingTransfer` of shares carries `cost_basis`: the price per share, without fee or tax, at which the shares move
(a decimal string above 0 with at most four decimal places, from the `cost_basis` of the manager's `transfer.allocate`
or `transfer.recall`, stored as `ledger_txn.basis_px`; [client-v1 §11.5](client-v1.md#115-operations)). It is left out
of the entry, and so of the digest, when absent: a transfer of cash never has one, and a transfer of shares stored
without one (requested before transfers carried one) moves at the original cost. position refuses a view with a
`cost_basis` on cash or one that breaks the format.

```json
{"txn_uid":"01JD…","txn_seq":5,"kind":"allocate","full_account":"B0010000001","asset_kind":"stock","market":"cna",
 "symbol":"600519","qty":1000,"partial_policy":"deny","lots":[{"batch_id":"B-3","n":1,"qty":1000,"px":"9","fee":"0",
 "tax":"0","origin_day":20261102}],"cost_basis":"12","requested_us":1762268400000000,"first_generation":12}
```

position applies a `funding` push through its engine before it acknowledges it:

| Step | Behavior |
|---|---|
| Decide | Each transfer is decided once, by `txn_uid`, in `txn_seq` order: an allocation adds cash, or opens one lot `XFER-{txn_uid}-{n}` per bank batch, at the cost basis with fee and tax 0 (without a `cost_basis`: at the batch's price, fee, and tax); a recall takes back cash (at most what is recallable: cash − open A-share buys − max(0, −FX unrealized), floored to minor units) or shares (FIFO from the cash-class track, at most long − open sells, refused with `trading_day_started` while the track has fills on its current day). A recall of shares with a `cost_basis` closes the lots taken at the basis: their realized PnL goes to the track's `cum_realized` and the matches `RECALL-{txn_uid}` are exported over K17 (§16.1); without one the lots leave at their own cost, with no realized PnL and no match. The answer's `lots` list the lots taken at their own cost either way, and the cash is unchanged by a transfer of shares |
| Partial | Less than requested: `applied_partial` with the cut when `partial_policy = allow`, `apply_rejected` when `deny` or when nothing can be taken; reasons `insufficient_recallable_cash`, `insufficient_sellable_qty`, `open_orders`; a zeroing recall takes everything recallable. An allocation is applied in full or refused (`transfer_refused`) |
| Persist | WAL record `0x0B` (`TransferRec`: the published transfer, the answer, the trading day, the opening day of lots transferred in; for a recall of shares at a cost basis also the track's `fifo_rev` and the recall's matches, which a replay recomputes and compares), fsync before the acknowledgment leaves; the snapshot keeps the funding book (field `funding`: cash per account and currency from transfers and A-share fill flows, answered transfers) |
| Answer | `txn_results` with the outcome of every transfer of the push, repeats answered again from the stored decision |

`GET /admin/funding[?account=<full_account>]` on position's administration interface (`127.0.0.1:9121`) shows, per
account and currency, the cash from transfers and fill flows, what open orders and FX margin hold, what a recall can
take, and how many transfers were answered.

### 18.2 Risk Settings in the `trading` View

A `trading` entry is `{full_account, status, markets, name?, risk?}`. `risk` carries the account's risk settings as
they stand on the publication's risk day when they differ from the defaults, and is absent otherwise (also after every
setting was reset). Settings written on an earlier day are carried into every later one: kunlun-system publishes their
limits and levels stamped with the new day at the same version, without the funding adjustments of their day. Type:
`kunlun_common::risk::RiskSettings`.

```json
{ "version": 7, "day": "2026-11-10",
  "limits": [ { "ccy": "CNY", "mode": "pct", "pct_bp": 5000, "set_us": 1762740000000000 },
              { "ccy": "USD", "mode": "amount", "amount": "50000" } ],
  "funding_adj": [ { "ccy": "CNY", "amount": "-200000", "generation": 12 } ],
  "levels": {
    "cna": [ { "symbol": "000001", "lower": { "pct_bp": -2000 }, "upper": { "pct_bp": 1000 }, "set_us": 1762740000000000 },
             { "symbol": "000002", "lower": { "qty": 0 }, "upper": { "qty": 5000 } } ],
    "fx":  [ { "symbol": "GBPUSD", "lower": { "qty": -50000 }, "upper": { "qty": 0 } } ] } }
```

| Field | Meaning |
|---|---|
| `version` | The account's settings version, raised by one by every write (a reset and a funding adjustment included); account applies only a version above the one it applied |
| `day` | The risk day the settings belong to; account applies them on that day only (a later day is kept until it starts, an earlier one is ignored) |
| `limits` | Per currency: `mode` `pct` with `pct_bp` (0–10000 basis points of the effective baseline cash) or `amount` (a decimal string, 0 up to the effective baseline cash); `set_us` when the manager set it. A currency without an entry has 100 % |
| `funding_adj` | Per currency: the net cash allocated (positive) or recalled (negative) since the day's baseline up to the publication `generation`; the effective baseline cash is `max(0, cash − margin + funding_adj)` |
| `levels` | Per market (`cna`, `fx`), per symbol: `lower` and `upper`, each `{"pct_bp": n}` (signed basis points of the absolute baseline position, added to it) or `{"qty": n}` (a signed quantity: shares, or units of the base currency); 0 in either form sets no level on that side; a side left out keeps its default (−50 %, +50 %; `[0, 0]` for a symbol not held at the baseline) |

- The entry is part of the view's digest: amounts are in their shortest decimal form (`"50000"`, not `"50000.00"`)
  and absent optional fields are left out.
- account checks each account's settings on its own (`RiskSettings::validate` and the market rules); settings it
  cannot apply are skipped (`account.risk: settings.invalid`) and never refuse the view.

**`risk` publications.** A `risk.*` write or an intraday funding adjustment is followed, after at most `[risk]
publish_merge_ms` (1,000; changes within it go together), by a publication with `reason` `risk`: the newest
publication's `trading` view with only the `risk` of the changed accounts replaced, under the next generation. Only
the `trading` view is pushed (to account); the `auth` and `funding` views keep their content and reach only a
consumer that does not hold them yet, so dispatch's and position's acknowledged generation stays at the publication
before. A `risk` publication neither covers a publish time nor starts a risk day, and no transfer is published with it.
`directory.status` shows it with reason `risk`.

### 18.3 Tasks in the `trading` View

With kunlun-system's `[tasks] enabled = true`, a `trading` entry is `{full_account, status, markets, name?, risk?,
tasks?}`: `tasks` lists the account's assignments of the funds' tasks (the `task.*` operations of the manager
protocol, [client-v1 §11.5](client-v1.md#115-operations)). Type: `kunlun_common::task::TaskEntry`, one per task.

```json
{ "task_id": 12, "rev": 3, "rev_us": 1762913100000000, "changed": ["goals", "deadline"], "substantive": true,
  "market": "cna", "symbol": "600519", "symbol_name": "贵州茅台", "ccy": "CNY",
  "goals": { "qty": { "cmp": "gte", "value": 20000 }, "avg_cost": { "cmp": "lte", "value": "1650.00" } },
  "prev": { "rev": 2, "goals": { "qty": { "cmp": "gte", "value": 15000 } }, "deadline": "2026-11-13" },
  "deadline": "2026-11-15", "last_trading_day": "2026-11-13", "note": "分三天建仓，避开午盘",
  "status": "in_progress", "status_rev": 3, "judged_from": "2026-11-12",
  "assigned_us": 1762826520000000, "created_by": "mgr_a001",
  "last_eval": { "day": "2026-11-12", "rev": 2, "at_us": 1762905604000000, "basis": "day_open",
                 "status": "in_progress", "late": false, "cost_exact": true,
                 "qty": 12000, "value": "20400000", "avg_cost": "1630.407500",
                 "mark": "1700.00", "mark_kind": "close", "mark_ts_us": 1762844400000000,
                 "goals": { "qty": { "diff": 8000, "met": false }, "avg_cost": { "diff": "19.592500", "met": true } } } }
```

| Field | Meaning |
|---|---|
| `task_id`, `rev`, `rev_us` | The task, its current revision (raised by every write that changes it), and the revision's time |
| `changed`, `substantive` | Fields the current revision changed (`market`, `symbol`, `symbol_name`, `goals`, `deadline`, `note`, `accounts`; left out for revision 1) and whether it is substantive (market, symbol, goals, or deadline) |
| `market`, `symbol`, `symbol_name?`, `ccy` | What the task is about; `ccy` is the currency of the market values |
| `goals` | One to three goals, each `{cmp, value}` with `cmp` `gte` or `lte`: `qty` (an integer quantity; A-shares whole lots of 100), `value` (market value, a decimal string), `avg_cost` (average cost, a decimal string that keeps its scale) |
| `prev` | The goals and deadline of the revision before, present only when the current revision is substantive |
| `deadline`, `last_trading_day?` | The deadline (inclusive) and, for A-shares, the last weekday on or before it that is not a holiday kunlun-system knows of |
| `status`, `status_rev`, `judged_from` | The account's assignment: `in_progress`, `achieved`, or `missed`; the revision the status belongs to; judgements start with the close of this day |
| `assigned_us`, `ended_us?` | When the account was assigned; when the assignment became final |
| `created_by` | Username of the task's creator |
| `last_eval?` | The newest daily judgement: the evaluation `day`, the revision judged, the figures at the close of the day before (`qty`, `value?`, `avg_cost?`, `mark?` the previous close, `mark_kind`, `mark_ts_us`), `cost_exact` (`false` when lots of the opening were sold before a late evaluation), `late`, the status after it, and per goal `diff` (goal − figure) and `met` |

- An entry carries every assignment of the account that is on a task not removed, is not itself removed, and is
  `in_progress`, plus the final ones (`achieved`, `missed`) whose `ended_us` lies within `[tasks] show_closed_days`
  (7). They are sorted `in_progress` first, then by deadline and task, and cut to `[tasks] max_per_account_view` (50;
  `system.tasks: view.truncated` when cut).
- `tasks` is left out when empty (as are absent optional fields), so a view without tasks has the digest it had
  before tasks existed. Malformed `tasks` fail the decode of the whole push, which is then refused like any malformed
  view.
- With `[tasks] enabled = false` no publication carries `tasks`, whatever the store holds.

**`task` publications.** A `task.*` write, a daily evaluation that wrote judgements, or the assignments removed with
a closed account or fund are followed, after at most `[tasks] publish_merge_ms` (1,000; changes within it go
together), by a publication with `reason` `task`. It is built like a `risk` publication (§18.2): the newest
publication's `trading` view with the `risk` and `tasks` of the changed accounts replaced, pushed to account alone,
under the next generation; it neither covers a publish time nor starts a risk day. Every full publication
(`scheduled`, `catch_up`, `manual`) and every `risk` publication carries the current `tasks` as well.

account keeps the `tasks` of the view it applied (`TaskBook`, restored from its last-applied file at start), answers
query kind 11 from them, and sends Notification kind 7 to the sessions of an account whose tasks changed by task,
revision, status, or day of the newest judgement ([client-v1 §7.11](client-v1.md#711-tasks)).

### 18.4 System Announcements on K25

With dispatch's `[announcements] enabled` (and `[directory] enabled`: they share its connection) dispatch subscribes to
kunlun-system's system announcements and sends them to every client session as `Notification` kind 8
([client-v1 §7.13](client-v1.md#713-system-announcements)). The JSON is in
[`../../services/system/PROTOCOL.md` §16.5](../../services/system/PROTOCOL.md#165-k25-kunlun-system--kunlun-dispatch).

| Message | Direction | Payload |
|---|---|---|
| Subscription | dispatch → system | `[0x03]{"action":"subscribe_announcements","service":"kunlun-dispatch"}`; answer `{"ok":true,"boot":"…","set_rev":n}` (the whole set follows), or `{"ok":false,"error":"…"}` |
| Set | system → dispatch | `[0x08]{"type":"set","boot","set_rev","now_ms","items":[…]}`: every lasting announcement in its window and every tombstone (`state: "ended"`) before its original end, by start |
| Instant | system → dispatch | `[0x08]{"type":"flash","boot","flash_seq","now_ms","item":{…}}` |
| Acknowledgment | dispatch → system | `[0x09]{"type":"set","boot","set_rev","service","sessions","new_items","ended_items"}` or `{"type":"flash","boot","flash_seq","service","sessions"}` |

| Step at dispatch | Rule |
|---|---|
| Subscribe | After every connection; refused (announcements off, or a kunlun-system without them): again after `[announcements] resubscribe_refused_ms` (300,000) or at the next reconnect; no answer: again with a wait doubling from `[directory] retry_interval_ms` up to 30 s |
| Set | Taken when its `boot` is new, or within one `boot` when its `set_rev` is higher; an older one changes nothing and is acknowledged with zeros. Items are keyed by `(id, occ)`: an `active` item that is new or has a higher `rev` goes to every session; an `ended` item whose key is held `active` goes to every session (the end); an `ended` item not held is only kept; an item that left the set sends nothing. The set replaces what is held (in memory only) |
| Instant | Goes to every session, is not kept; a repeated `flash_seq` of the same `boot` is not sent again |
| Acknowledge | Every push: `sessions` the push's frames were queued for, `new_items` and `ended_items` sent |
| Login | Right after the login response and before the first upstream message: every item held whose `end_ms` is ahead (active ones and tombstones), by start |
| Frame | The item's JSON as kunlun-system sent it (members dispatch does not know included), at most 4096 bytes, never cut; `market = 0`, `ts_ms` = `start_ms` |

kunlun-system pushes a changed set at once and the current one after every subscription; a set without an
acknowledgment within its `ack_wait_ms` is pushed again, at most three more times. A dispatch without this release
never subscribes, so `kunlun-system announce send` exits 3 (created, not acknowledged); a kunlun-system without it
refuses the subscription. Metrics at dispatch: `kunlun_dispatch_announce_frames_total{kind="set"|"ended"|"flash"|"replay"}`,
gauges `kunlun_dispatch_announce_subscribed`, `kunlun_dispatch_announce_held`; `/ready` shows `announcements`
(`subscribed`, `boot`, `set_rev`, `held`).

---

## 19. K27: system → position (PnL, Lots, Cash)

kunlun-system asks kunlun-position for the manager-app's PnL pages, for the holdings check of `account.close`, for the
cash and positions of each risk baseline (§7.5), for the fills and working orders behind the manager-app's
estimated use of a trading limit (`risk.*`), and for the positions the tasks are measured against (§18.3). The
channel is a `RedundantChannel<TcpTransport>` labelled `position_admin` to system's `[position_query] addr` (default
`127.0.0.1:9120`, position's K14 listener), client role `system  `, server role `position`, cumulative
acknowledgments, one slot. Each query is a `send_request`; position answers with `commit_with_reply`. Types:
`kunlun_common::position::admin`.

```text
request = envelope payload [0x17 PayloadKind::PositionAdminQuery][UTF-8 JSON of one PositionAdminQuery]
reply   = ProcessReply payload, status 0x00: UTF-8 JSON of one PositionAdminAnswer
```

| `kind` | Fields | Answer rows |
|---|---|---|
| `pnl` | `request_id` (u64), `level` (`total`, `fund`, `account`, `symbol`, `order`), `funds`, filters `account`, `symbol`, `market`, `ccy`, and `active_only` (boolean, default `false`) | `rows`: the level's rows, one per node and (market, currency), with the PnL figures (`carry`, `trading`, `day_pnl`, `fee`, `tax`, `day_net`, `realized`, `unrealized`, `market_value`, `cum_realized`, `cum_fee`, `cum_tax`) and the level's own fields; with `active_only` the symbol level answers the active tracks only |
| `lots` | `request_id`, `funds`, the same filters | `lots`: FIFO lots, oldest first per track (`market`, `fund`, `full_account`, `symbol`, `trade_class`, `ccy`, `open_exec_id`, `open_order_id`, `open_day`, `qty`, `open_px`, `open_fee`, `open_tax`, `cost`, `mark`, `mark_ts_us`) |
| `cash` | `request_id`, `funds`, `account`, `ccy` | `cash`: per (account, currency) with transfers, A-share fill flows, or FX positions: `transfers`, `flows`, `cash`, `orders`, `margin`, `recallable` |

A `targets` kind (the clients' trading targets for the manager-app) is reserved and not implemented.

```json
{"kind":"pnl","request_id":3,"level":"fund","funds":{"only":["B001"]},"market":"cna","ccy":"CNY"}
{"request_id":3,"result":"ok","as_of_us":1762318800000000,"trading_days":{"cna":20261105,"fx":null},"rows":[…]}
{"kind":"pnl","request_id":7,"level":"symbol","funds":{"only":["A001"]},"market":"cna","ccy":"CNY","active_only":true}
```

- `funds` is `"all"` or `{"only":[…]}` (an empty list sees nothing). position computes no row outside it; a `total`
  row of a limited scope adds up the funds inside it; an `account` filter outside the scope is answered `invalid`.
  kunlun-system checks the rows against the scope and the account again and drops anything outside.
- Amounts are decimal strings; rows never mix currencies. `as_of_us` is the engine time of the read; `trading_days`
  gives each market's trading day.
- `reply_seq_hwm` (`pnl`, `lots`, `cash`): an object `{"<full_account>": <u64>}` with, for each account of the rows,
  the highest `reply_seq` of an FX fill the position service applied (A-share fills and order-status reports do not
  count; kept in the WAL and the snapshot). The risk baseline (§7.5) uses it to tell FX fills already in `qty` from
  fills still on their way; it compares sequences of the same report line only. Absent when empty; an earlier
  position service leaves it out, and kunlun-system drops the entries outside the scope with the rows.
- `pnl` rows of level `symbol` (also `/admin/positions` and the symbol lines of the end-of-day files) carry the round
  of the track next to its established cost `avg_cost`: `lc` (decimal string, `null` without closes), `lc_qty`
  (integer, 0 without closes), `lc_amt`, `lc_fee`, `lc_tax` (decimal strings, `"0"` without closes),
  `round_since_day` (the start day of the running round, `0` for a position held before tracking started, `null`
  while the track is flat), `ended_lc` (`null` when no round ended on the row's trading day), and `ended_qty` (0
  then); the meanings are those of K17's `round` (§16.1). kunlun-system reads `lc`, `lc_qty`, `round_since_day`,
  `ended_lc`, and `ended_qty` into its typed rows and passes `lc_amt`, `lc_fee`, `lc_tax` through with the other
  fields of the row; in its answers to the manager-app a field without a value is omitted. Rows from a position
  service without rounds have none of them.
- `pnl` rows of levels `total`, `fund`, `account`, and `symbol` (also `/admin/positions`, `/admin/pnl`, and the PnL
  lines of the end-of-day files) carry the drawdown of the node: `dd_since_day` (integer), `dd_base`, `dd_peak`,
  `mdd`, `mdd_capital`, and on symbol rows `ended_mdd` and `ended_round_pnl` (decimal strings), each `null` when
  absent; they are K17's `drawdown` fields `since_day`, `base`, `peak`, `mdd`, `capital`, `ended_mdd`, `ended_pnl`
  (§16.1), with `dd_peak` and `mdd` including the row's own point at the mark of the read and `mdd` also the
  adverse point of today's range so far (an end-of-day line: the close and the day's adverse point, the window as
  the rollover leaves it). A `total` row of a limited `funds` scope has none (the total's window measures the whole
  book), and neither do order rows. kunlun-system reads them into its typed rows and passes them
  on unchanged; in its answers to the manager-app a field without a value is omitted. Rows from a position service
  without drawdowns have none of them.
- `pnl` rows of levels `total`, `fund`, and `account` (also `/admin/pnl` and the total, fund, and account lines of the
  end-of-day files) carry the summary of their day, K17's fields of the same names (§16.1): `cash` (an object
  `{"transfers","flows","cash"}` of decimal strings: the sums of the `cash` rows of the node's accounts in the row's
  currency; `null` when none of them has one), `intraday_sum` (an object `{"realized","unrealized","partial"}`: the
  day's fills of the node's tracks matched against each other and added up, the unmatched rest at each track's mark;
  `partial` a boolean), and `session` (a boolean: whether the row's trading day is a trading day of its market by
  position's calendar). A `total` row of a limited `funds` scope adds up the accounts of the funds inside it. On a
  live row `session` is that of the current trading day. kunlun-system reads them into its typed rows (`cash`,
  `intraday_sum`, `session`) and passes them on unchanged; in its answers to the manager-app a field without a value
  is omitted. Rows from a position service without them have none of them.
- `active_only` (`pnl` of level `symbol`): only the active tracks, those that hold a quantity (`qty ≠ 0`), booked a
  fill, a fee, or a tax on their trading day, or ended a round on it (the trading App's positions tab lists the same
  rows); the other levels, and the fund, account, and total rows' figures, are not affected. Omitted (`false`), every
  track the position ledger keeps, flat ones included. A position service that does not know the field ignores it and
  answers every track.
- **Tasks.** kunlun-system reads the positions of a task's accounts with one `pnl` query of level `symbol` per (fund,
  market, symbol): `funds` `{"only":[<fund>]}`, filters `market` and `symbol`. It keeps the cash-class rows
  (`trade_class` 0); an account without a row is flat. The daily evaluation takes the day-open figures of each row
  (`q_open`, `prev_close`, `carry_qty`, `carry_cost`): quantity `q_open`, market value `q_open × prev_close`, average
  cost `carry_cost ÷ carry_qty` (truncated), exact when `carry_qty = q_open`. An assignment's `baseline` (when the
  account is assigned) and `task.get` with `live` take the row's current `qty`, `avg_cost`, and `mark`. The evaluation
  sends at most 16 such queries at once, each within `[position_query] timeout_ms` + 1 s; a group without an answer
  fails alone and is tried again ([kunlun-system protocol §15](../../services/system/PROTOCOL.md#15-tasks)).

| Situation (position) | Reply |
|---|---|
| Rows found (possibly none) | `result: ok` |
| The query decodes but breaks a rule (a fund code, an account outside the scope) | `result: invalid` with `detail` |
| The engine does not answer within 5 s, or is stopping | `result: unavailable` |
| A payload that is not a K27 query; a source outside `[intake] allowed_peers` | `commit_with_reply(seq, STATUS_ERR, reason)` |

position's intake worker hands every `0x17` payload to a task of its own (at most 16 at once), so queries never delay
report copies; counters `kunlun_position_system_queries_total`, `kunlun_position_system_query_errors_total`. On the
system side, no connection, no answer within `[position_query] timeout_ms`, a refused or unreadable answer, and
`unavailable` become E6102 (`not_connected`, `no_answer`, `bad_answer`, `unavailable`, retriable, with `retry_after_ms`);
`invalid` becomes E4005 `position_query`.

---

## 20. K28: system → data (System Store)

kunlun-system holds no database account: it writes its domain (users, funds, accounts, banks and ledger,
directory publications, audit) through kunlun-data's system store and reads it back with K12 (§21). The channel is a
`RedundantChannel<TcpTransport>` labelled `system_store` to system's `[store] data_addr` (default `127.0.0.1:9110`,
data's `[ingest] bind`, shared with K11), client role `system  `, server role `data    `, cumulative acknowledgments,
one slot. Each request is a `send_request`; kunlun-data answers with `commit_with_reply` only after the transaction
committed. Types: `kunlun_common::system_store`; table catalog and write-set rules: `kunlun-system-schema`.

```text
request = envelope payload [0x18 PayloadKind::SystemStore][UTF-8 JSON of one StoreRequest]
reply   = ProcessReply payload, status 0x00: UTF-8 JSON of OpenReply | WriteReply | StatusReply
```

| `op` | Request | Reply |
|---|---|---|
| `open` | `{"op":"open","boot_id","schema_version":4}` | `{"status":"ok","epoch","head_seq","last_write_set_uid"?,"publication_head","mode","nas","schema_version"}`; `{"status":"not_ready","detail"}` while the store's databases are being opened or checked; `{"status":"rejected","code":9203,"reason"}` for another `schema_version` |
| `write` | `{"op":"write","epoch","write_set_uid","prev_seq","seq_from","seq_to","inserts"?,"upserts"?,"deletes"?}` (rows by table name, each row a JSON object of columns) | `{"status":"committed","durable":"nas"\|"buffer"\|"sqlite","head_seq"}`; `{"status":"duplicate",…}` (same shape); `{"status":"rejected","code":9201\|9202\|9203,"reason"}`; `{"status":"not_ready"}` |
| `status` | `{"op":"status"}` | `{"mode","nas","epoch","head_seq","buffer_rows","buffer_oldest_us","last_replay_us","replayed_to_seq","last_check":"ok"\|"mismatch"}` |

`mode` is `starting`, `direct` (remote MySQL primary), `buffered` (writing to the local SQLite buffer while the remote primary is down),
`replaying`, or `sqlite` (a local SQLite primary); `nas` is `up`, `down`, or `none`.

Write rules (checked by kunlun-data in this order):

| Step | Rule | Reply |
|---|---|---|
| 1 | A `write_set_uid` the store already holds (a cache of the newest 4,096, the database when `prev_seq` is not the head) | `duplicate` with its durability, whatever the epoch: a write resent after a timeout is never applied twice |
| 2 | `epoch` equals the writer epoch, which every `open` raises (fencing: a second kunlun-system that opened takes the writer role) | `rejected` 9201 |
| 3 | `prev_seq` equals the store's `head_seq`; `seq_from = prev_seq + 1`, `seq_to ≥ seq_from` | `rejected` 9202 |
| 4 | The table catalog: append-only tables only in `inserts`, upsert tables only in `upserts` with every NOT NULL column (whole rows), deletable tables only in `deletes` with exactly the key; known columns, types, lengths, formats, and values; ledger postings of one event and asset add up to 0, lot movements match their stock postings; `system_store_head`, `system_write_set` and the buffer tables never | `rejected` 9203 |
| 5 | One transaction: the rows, the `system_write_set` record, the new head; a permanent database error writes nothing | `committed` (head moves to `seq_to`); 9203 for a permanent error; `not_ready` when the buffer or local write keeps failing past `nas_write_timeout_ms` (nothing written) |

- A request that cannot be decoded, or larger than `[system_store] max_write_set_bytes` (default 4 MiB), is answered
  `rejected` 9203. A source outside `[system_store] allowed_peers` (default `127.0.0.1`, `::1`) gets
  `STATUS_ERR` "peer not allowed"; with `[system_store] enabled = false`, `STATUS_ERR`.
- `durable: "buffer"` means the rows are in the local buffer and will be replayed to the remote primary in sequence order;
  kunlun-system treats `buffer` and `sqlite` like `nas`. After the replay kunlun-data checks the remote primary (contiguous
  sequence, balanced postings, the remote primary's head = store head, not behind the watermark file); a failure is reported as
  `last_check: "mismatch"`, which blocks kunlun-system's store.
- kunlun-system keeps one write in flight and sends `open` after every connection; while no answer comes it resends the
  same write set (same `write_set_uid`, rows, `prev_seq`) with the current epoch. Its modes and manager answers are in
  [`../../services/system/PROTOCOL.md` §7](../../services/system/PROTOCOL.md#7-store-link-to-kunlun-data-k28-k12).
- kunlun-data's intake worker hands every `0x18` payload (and every `system_*` `0x11` query) to the system-store task,
  which handles them one at a time; they never pass through the log writer. A schema the service cannot use (failed
  migration, a database newer than the binary) stops kunlun-data with exit code 6; an unreachable remote primary never does.
- The tasks (schema version 3, migration `0003_task`) use four tables: `task` and `task_account` are upsert tables
  (kunlun-system always sends whole rows), `task_revision` (key `task_id`, `rev`) and `task_eval` (key `task_id`,
  `full_account`, `eval_day`) are append-only. A duplicate key of an append-only table fails the whole write set, so
  kunlun-system never sends one: it numbers revisions from its memory and judges an assignment once per day.
- The cost basis of transfers of shares (schema version 4, migration `0004_transfer_cost_basis`) adds three nullable
  columns, all decimals (MySQL `DECIMAL(38,10)`, SQLite exact decimal `TEXT`): `ledger_txn.basis_px` (the transfer's
  cost basis, not negative), `ledger_event.transfer_pnl` (the bank transfer PnL, signed: set on the `applied` event of
  an allocation of shares at a cost basis, `0` on the `applied` or `applied_partial` event of a recall at one, NULL on
  every other event), and `ledger_txn_state.transfer_pnl` (the transfer PnL of the event that applied the
  transaction, so the state holds it across a restart). kunlun-system always sends the columns, `null` when unset;
  rows written before version 4 read them as NULL. `system_ledger_events` and `system_ledger_txn` (§21) return them
  with the rest of the row; a transaction without a state row takes the newest event's non-null `transfer_pnl`.

---

## 21. K12: system → data (System Queries)

kunlun-system reads its domain with `0x11` data queries of the `system_*` kinds on the K28 channel (`system_store`).
kunlun-data's query service forwards them to the system-store task, which answers from the remote primary and lays rows that so
far exist only in its buffer over them (`pending_replay`). Types: `kunlun_common::data_query::system`.

| `kind` | Query | Answer |
|---|---|---|
| `system_state` | `{request_id, table, cursor?, limit (0 ⇒ 1,000, ≤ 5,000), as_of_seq?}` | `{request_id, result, table, rows, next_cursor?, has_more, complete, as_of_seq, detail?}`: rows ascending by primary key; `cursor` is the text form of the last key (a JSON array, exclusive); `complete = false` while the remote primary cannot be read (rows from the buffer only) |
| `system_ledger_events` | `{request_id, funds, account?, txn_kind?, state?, asset_kind?, ccy?, symbol?, from_us?, to_us?, actor?, generation?, cursor?, limit (0 ⇒ 50, ≤ 200)}` | `{rows, next_cursor?, has_more}`: ledger events with their transaction summary, newest first by `event_seq` |
| `system_ledger_txn` | `{request_id, txn_uid, funds}` | `{txn?}`: the transaction with its state, events, postings, and lot movements; `not_found` outside the scope |
| `system_audit` | `{request_id, funds, actor?, op?, from_us?, to_us?, cursor?, limit}` | Audit rows, newest first by `audit_seq`; `{"only":[…]}` matches `fund_code`, rows without a fund only with `"all"` |
| `system_publications` | `{request_id, cursor?, limit}` | Publications without payloads, newest first by `generation` |
| `system_publication` | `{request_id, generation, views}` | `{publication?, pushes, acks}`: the publication, its stored pushes of the views asked for, its acknowledgments |
| `system_digest` | `{request_id}` | `{max_seq, partial, balances, lots, txn_states}`: posting sums per holder, bucket, and asset; batch quantities; the last state of every transaction (`partial = true` while the remote primary cannot be read) |
| `system_task_revisions` | `{request_id, funds, task_id?, account?, from_us?, to_us?, cursor?, limit (0 ⇒ 50, ≤ 200)}` | `{request_id, result, rows, next_cursor?, has_more, detail?}`: `task_revision` rows (`TaskRevisionRow`) newest first by `(created_us, task_id, rev)`; `from_us` and `to_us` inclusive; `account` keeps the rows whose `content` lists the account in `accounts`, `added`, or `removed`; `actor_role` `system` reads as `null` and `actor_username` is left for kunlun-system to fill |
| `system_task_evals` | `{request_id, funds, task_id?, account?, day_from?, day_to?, cursor?, limit (0 ⇒ 50, ≤ 200)}` | The same shape with `task_eval` rows (`TaskEvalRow`), newest first by `(eval_day, task_id, full_account)`; days `"YYYY-MM-DD"`, inclusive |

- `result` is `ok`, `not_found`, `invalid` (unknown or internal table, bad cursor or filter), or `unavailable` (the store
  is starting, or the query took longer than `[system_store] query_timeout_ms`, default 4,000).
- `funds` is the session's scope (`"all"` or `{"only":[…]}`); kunlun-data never answers a row outside it.
- Paging is keyset paging driven by kunlun-system, as for bar pages: `limit + 1` rows are read and the extra one sets
  `has_more`. kunlun-system's load requires every `system_state` page to be `ok`, `complete`, and of the `as_of_seq` of
  its `open`; otherwise it stays degraded and tries again.
- The task pages' cursors are the key of the last row of the page (exclusive) written as text:
  `"<created_us>.<task_id>.<rev>"` (`"1762826520000000.12.1"`) and `"<YYYYMMDD>.<task_id>.<full_account>"`
  (`"20261112.12.A0010000001"`); `next_cursor` is set whenever the page has rows. A filtered `account` outside `funds`,
  a reversed range, or a `limit` above 200 is `invalid`. Rows that exist only in the buffer are `pending_replay`.
- The load reads the tables `task` and `task_account` with `system_state` like the other master tables;
  `task_revision` and `task_eval` are read with the two kinds above (`task.history`; with `[tasks] enabled`, the load
  also pages through `system_task_revisions` for the newest revisions of the tasks).

On the same channel kunlun-system sends the instrument master kinds `cna_instrument_days` and `cna_instruments`
(§11.5) for its read operations `instrument.days` and `instrument.list` (any signed-in user). They are not system
queries: kunlun-data answers them from the quote database (`[instruments]`), not from the system store, so they work
whatever the store mode. kunlun-system sends `cna_instruments` with `max_bytes = 0`, caches nothing, and turns
`unavailable` into E4004 `not_available`, `invalid` into E4005, and a missing answer into E6100; `not_found` and
`changed` stay results of `instrument.list` ([`services/system/PROTOCOL.md`](../../services/system/PROTOCOL.md) §7.1).

For `pnl.fund_days` and `pnl.account_days` kunlun-system sends `position_fund_days` on the same channel. It is not a
system query either: kunlun-data's query service answers it from its own database (the `position_pnl` and
`position_fill` rows of kunlun-position, §16), like `cna_fills`, whatever the store mode. Types:
`kunlun_common::data_query::position`.

```json
{"kind":"position_fund_days","request_id":41,"fund":"A001","market":2,"ccy":"CNY","from_day":20261105,"to_day":20261124,"cursor_day":0,"limit":0}
{"request_id":41,"result":"ok","fund":"A001","market":2,"ccy":"CNY","next_cursor_day":20261124,"has_more":false,
 "days":[{"trading_day":20261124,"revision":0,"version":1795536300000000,"accounts":2,
          "figures":{"carry":"0","trading":"0","day_pnl":"0","fee":"0","tax":"0","day_net":"0","realized":"0","unrealized":"112600",
                     "market_value":"4782400","cum_realized":"0","cum_fee":"0","cum_tax":"0"},
          "intraday":{"realized":"0","unrealized":"0","partial":false},"cash":{"transfers":null,"flows":"-4700000","cash":null},
          "drawdown":null,"session":null,"derived":["market_value","intraday","flows"]}],
 "account_flows":[{"full_account":"A0010000001","flows":"-4700000"}]}
```

With the optional `full_account` (an account of `fund`) the query reads that account's days and the page echoes it:

```json
{"kind":"position_fund_days","request_id":42,"fund":"A001","full_account":"A0010000004","market":2,"ccy":"CNY","from_day":20261105,"to_day":20261124,"cursor_day":0,"limit":0}
{"request_id":42,"result":"ok","fund":"A001","full_account":"A0010000004","market":2,"ccy":"CNY","next_cursor_day":20261124,"has_more":false,
 "days":[{"trading_day":20261121,"revision":0,"version":3,"accounts":null,
          "figures":{"carry":"0","trading":"0","day_pnl":"0","fee":"0","tax":"0","day_net":"0","realized":"0","unrealized":"12600",
                     "market_value":"1195600","cum_realized":"0","cum_fee":"0","cum_tax":"0"},
          "intraday":{"realized":"0","unrealized":"2100","partial":true},"cash":{"transfers":null,"flows":"514500","cash":null},
          "drawdown":null,"session":null,"derived":["market_value","intraday","flows"]}],
 "account_flows":[{"full_account":"A0010000004","flows":"514500"}]}
```

| Rule | Meaning |
|---|---|
| Rows | The final rows (`is_final = 1`) of the fund's node (`level = 1`, `fund`) in `market` (1 FX, 2 A-shares) and `ccy` with `from_day <= trading_day <= to_day`, through `idx_pnl_fund_day`: one per calendar day the position service ended, weekends and holidays included |
| `full_account` | Optional, omitted when absent. Given, the rows are the account's node (`level = 2`, `full_account`, through `idx_pnl_account_day`; `accounts` is `null` there) and every part of a day without a day summary is worked out from the account's own symbol rows and fills only; the page carries `full_account`. A page without it is the fund's (a kunlun-data that does not know the field ignores it) |
| Paging | Keyset on `trading_day`: a page holds the days after `cursor_day` (0 for the first page), `next_cursor_day` is its last day; `limit` 0 ⇒ 400, at most 1,000; `limit + 1` rows are read and the extra one sets `has_more` |
| A day with its day summary | `figures` (with `market_value`), `intraday` (`intraday_realized`, `intraday_unrealized`, `intraday_partial`), `cash` (`cash_transfers`, `cash_flows`, `cash`; `null` without a cash record), `session` (`session_open`), and `drawdown` (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`; `null` when the row has none), as stored |
| A day without one (`session_open` NULL) | Completed and named in `derived`: `market_value` = Σ `qty × mark` of the fund's final symbol rows of the day (also for a day lacking only `market_value`); `intraday` the sums of their `intraday_*` columns (`unrealized` at each row's mark; `partial` when a track with a fill that day has none; `null` when no symbol row of the day has them); in the A-share market `cash.flows` = Σ over the fund's fills of the currency up to and including the day of (sell `+amount`, buy `−amount`) − fee − tax, the position service's cash of a cash-settled fill; `cash.transfers`, `cash.cash`, and `session` stay `null` |
| `account_flows` | Only on the last page of an A-share range with a day without a day summary: each account of the fund (the one account with `full_account`) with fills in the currency and the flows of all of them up to now (today's included) |
| Sums | Exact, in Rust (`Amount`): SQLite keeps amounts as text |

`result` is `ok`, `invalid` (a fund code that is not one, an account that is not one of the fund's, a market other
than 1 or 2, days that are not `YYYYMMDD` dates, `from_day > to_day`, a cursor outside the range), or `unavailable`
(database not connected, over `[query] timeout_ms`, too many queries waiting; `detail` says why); counter
`kunlun_data_query_total{kind="position_fund_days"}`. kunlun-system reads every page, drops a page of another fund,
account, market, or currency, completes the days without a day summary from its ledger (the cash transfers applied up
to each day, to the one account with `full_account`; `session` Monday to Friday), and compares each account's
`account_flows` and ledger transfers with position's `cash` rows of today (K27, §19; the account's row alone with
`full_account`) before it uses them; it turns `unavailable` into E4004 `not_available`, `invalid` into E4005, a page
without the asked `full_account` into E4004 `not_available`, and a missing answer into E6100
([client protocol §11.5](client-v1.md#115-operations) `pnl.fund_days`, `pnl.account_days`).

---

## 22. K30: account → quote (Trading Calendar)

kunlun-account's off-hours queue follows kunlun-quote's A-share trading calendar over K30 when `[calendar] source =
"quote"`, `[offhours_queue] enabled = true`, and `[offhours_queue.markets.cna]` is enabled. K30 is an ordinary
subscription of §12 (`kunlun_common::quote::client::SubscriptionClient`) that holds no symbol: the channel is a
`RedundantChannel<TcpTransport>` labelled `account_quote` to account's `[calendar] quote_addr` (kunlun-quote's
listener, `203.0.113.30:9130` from the Middle Office host), client role `account `, server role `quote   `, cumulative
acknowledgments, two slots. The subscriber name is `[calendar] subscriber` (`account`), which kunlun-quote's
`[registry.subscribers]` must list (`max_symbols = 1`; the default allowlist and the templates do).

```text
account --[0x15] {"op":"sync","items":[],"features":["calendar"]}--> kunlun-quote
kunlun-quote --answer with "calendar", then [0x16] calendar events on every change--> account
account: check the snapshot → OffHoursQueue::apply_calendar → {data_dir}/calendar/cna.json
```

```json
{ "request_id": 1, "subscriber": "account", "instance": 7712004, "op": "sync", "items": [], "features": ["calendar"] }
```

| Step | Behavior |
|---|---|
| Start | The queue opens with the cached calendar when one is valid (`account.calendar: loaded origin=cache`), else with the holiday file (`waiting`). The client declares the empty set at once, so its first request is a real `sync` of nothing |
| Answer | The answer carries the calendar (§12.2) unless kunlun-quote has none; the link counts as up from the first accepted answer |
| Calendar | Every calendar delivered (after an answer, or pushed on a change) is checked (§12.3) and applied to the queue whatever its version: a version below the one in use logs `account.calendar: version.regressed` and is applied, because kunlun-quote's calendar is authoritative once it answers. Queued orders whose day stopped being a trading day move to the next direct interval with `OrderStatus 'A'` ([client-v1](client-v1.md)); the snapshot is then cached |
| Repair | Gaps, a new `server_epoch`, and every `resync_ms` (60,000 ms) lead to a `sync` (§12.6); its answer carries the calendar again, which the client delivers only when its `sha256` differs from the last one |
| Refusal | An answer with `error` (2207 when `account` is not on the allowlist) logs `account.calendar: request.refused … code=…` once per code, counts as link down, and keeps the calendar in use |
| Link down | A failed or timed-out request (`request_timeout_ms`, 3,000 ms) counts as link down (`account.calendar: link.down`); the calendar in use stays until kunlun-quote answers again |

The queue's view is in account's summary (`offhours_queue.markets.cna.holidays.calendar`: `version`, `sha256`,
`years`, `origin`, `link_up`, `as_of_us`) and its counters `calendar_version` and `calendar_link_up`
([configuration §4.15](../configuration.md)). kunlun-quote shows the subscriber under `/admin/subscriptions` with
`features: ["calendar"]` and an empty set. K30 needs no firewall rule of its own: it uses the Trading Platform host's port 9130 from the Middle Office host, as K18.

---

## 23. K31: system → quote (Trading Calendar and Fetch Status)

kunlun-system answers the manager operations `calendar.status` (any user) and `quote.fetch_status` (admins only,
[client-v1 §11.5](client-v1.md)) with the status of kunlun-quote's A-share trading calendar and of its bar fetching,
read over K31 when `[quote_admin] enabled = true`. The channel is a `RedundantChannel<TcpTransport>` labelled
`quote_admin` to system's `[quote_admin] addr` (kunlun-quote's listener, `203.0.113.30:9130` from the Middle Office host), client role
`system  `, server role `quote   `, cumulative acknowledgments (forced), two slots unless configured. Each query is a
`send_request` of `[0x1A][QuoteAdminQuery JSON]`; kunlun-quote answers with `commit_with_reply` and the
`QuoteAdminAnswer` JSON. The query, the answer, the `CalendarStatus` and the `FetchStatus` are defined in §12.12;
kunlun-system always sends `client` `system`, `market` `cna`, `kind` `calendar_status` or `fetch_status`, and a
`request_id` counting up from 1 per process.

```text
manager-app --calendar.status (K24)--> kunlun-system --[0x1A] {"request_id":41,"client":"system","kind":"calendar_status","market":"cna"}--> kunlun-quote
kunlun-quote --{"request_id":41,"result":{…CalendarStatus…}}--> kunlun-system --result as it came--> manager-app
manager-app --quote.fetch_status (K24)--> kunlun-system --[0x1A] {"request_id":42,"client":"system","kind":"fetch_status","market":"cna"}--> kunlun-quote
kunlun-quote --{"request_id":42,"fetch":{…FetchStatus…}}--> kunlun-system --fetch as it came, as the result--> manager-app
```

| Situation (system side) | Manager answer |
|---|---|
| `[quote_admin] enabled = false` | E4004 `not_available` |
| `quote.fetch_status` from a manager | E2300, before kunlun-quote is asked |
| `result` (`calendar_status`) or `fetch` (`fetch_status`) with the query's `request_id`, within the limits of §12.12 | the `CalendarStatus` or the `FetchStatus` as the operation's `result` |
| No connection (kunlun-quote stopped, or not reachable yet) | E6103 `not_connected` |
| No answer within `[quote_admin] timeout_ms` (3,000 ms), or the connection dropped while waiting | E6103 `no_answer` |
| Envelope status `STATUS_ERR`: a kunlun-quote that does not know `0x1A`, or a source outside its `[listener] allowed_peers` | E6103 `unsupported` |
| An answer with the error `unknown_kind`: a kunlun-quote that does not know the query's kind | E4004 `not_available` (not retriable; the code is named in `message`) |
| An answer that cannot be read or breaks a limit, the answer of another request, an answer without the field of its kind, or an answer with another `error` (`invalid`, `disabled`, `not_allowed`; the code is named in `message`) | E6103 `bad_answer` |

E6103 (`quote_unavailable`) is retriable and carries `retry_after_ms` (`[quote_admin] retry_after_ms`, 2,000 ms). Nothing
is cached: every call asks kunlun-quote, and kunlun-quote answers from memory without starting a crawl or a fetch and
without waiting on its store (its listener has one worker for every payload, so an answer never holds up the
subscribers' control requests for long). The calendar, the fetching and every trading decision are unaffected when K31
is down. kunlun-system shows the link in `/ready`
(`quote_admin`: `enabled`, `addr`, `connected`; it does not affect readiness) and counts the queries in
`system_quote_admin_queries_total{result}` ([`services/system/PROTOCOL.md`](../../services/system/PROTOCOL.md) §13).
kunlun-quote must list `system` in `[admin_query] clients` and the Middle Office host in `[listener] allowed_peers`; K31 needs no
firewall rule of its own: it uses the Trading Platform host's port 9130 from the Middle Office host, as K18 and K30.
