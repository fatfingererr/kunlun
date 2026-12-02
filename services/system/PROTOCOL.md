# kunlun-system Protocol

This document defines the protocol groups exposed or used by system:

- **K7/K10**: range allocation and control channel from account and reply to system (`127.0.0.1:7777`).
- **K7/K25/K26**: the daily directory on the same listener: account (`trading`), dispatch (`auth`) and position
  (`funding`) subscribe, system pushes publications (`0x06`), the consumers acknowledge them (`0x07`) (§6).
- **K8**: system → order heartbeat.
- Child-service launcher readiness probes (K9 for account, dispatch, and reply; K13 for data; K16 for position) and the
  automatic restart of kunlun-data (§5).
- **K24**: the manager listener (`[manager] bind`, default `0.0.0.0:7778`) that the gateway relays manager-app
  connections to (§10); the frames and the JSON operations are defined in
  [`docs/protocols/client-v1.md`](../../docs/protocols/client-v1.md).
- **K29**: the client-update listener (`[client_update] bind`, default `0.0.0.0:7780`) that the gateway relays the
  trading App's update connections to (§12); the frames and the JSON are defined in
  [`docs/protocols/update-v1.md`](../../docs/protocols/update-v1.md).
- **K28/K12**: system → data, the write sets and `system_*` queries of system's store (`127.0.0.1:9110`) (§7), the
  reads of the daily A-share instrument master for `instrument.days` and `instrument.list` (§7.1), and the ended
  days of a fund or of one account for `pnl.fund_days` and `pnl.account_days` (§7.2).
- **K27**: system → position, PnL, lot and cash queries for the manager-app (`127.0.0.1:9120`) (§8).
- **K31**: system → quote, the read-only status of kunlun-quote's A-share trading calendar for `calendar.status`
  and its fetch status for `quote.fetch_status` (`[quote_admin] addr`, kunlun-quote's listener on the order host)
  (§13).
- The emergency suspension channel and its journal (§9), and the loopback administration interface
  (`[admin_http] bind`, default `127.0.0.1:7779`) (§11).
- **K7**: the risk baseline the account service asks for (`risk_baseline` on `0x01`), and the risk publications of the
  `trading` view (§14).
- The tasks of the funds: the `task.*` operations, the daily evaluation of the assignments over K27, the `task`
  publications of the `trading` view, and the loopback `/admin/tasks` (§15).
- **K25**: system announcements, created only on this host through the loopback `/admin/announcements*`
  (`kunlun-system announce`), kept in a local journal, pushed to dispatch on its directory connection (`0x08`,
  acknowledged with `0x09`) and to the manager-app sessions (`announcement` events, `announcement.list`) (§16).

## 1. Transport (K7/K10/K25/K26)

| Item | Value |
|---|---|
| Address | `[system] bind`, default `127.0.0.1:7777` (loopback only) |
| Transport | `RedundantChannel<TcpTransport>` envelope (magic `0xC4`), cumulative ack |
| Server role | `"system  "` (eight characters) |
| Client role | account: `"account "`; reply: `"reply   "`; dispatch's directory client: `"dispatch"`; position's directory client: `"position"` (eight characters) |
| Client | `kunlun_common::system_client_singleton::init(addr, role)` or `SystemClient::spawn(addr, role, resolved)`, channel label `system`. account subscribes to the directory on its existing connection (K7); dispatch (K25) and position (K26) open their own connection to `[directory] system_addr` |
| slot_count | 1 (same host) |
| Ack semantics | HandshakeAck `server_last_acked` and CumulativeAck always identify the greatest contiguous committed sequence. The position is scoped by client channel ID and shared across connections. After reconnecting, the client retransmits unacknowledged messages and the server sequencer deduplicates repeats |

Byte 0 of the envelope payload is the kind, followed by UTF-8 JSON:

| First byte | Constant | Direction | Client API | system behavior |
|---|---|---|---|---|
| `0x01` | `KIND_PREFIX_QUERY` | client → system | `query_with_reply` | Process and return JSON through ProcessReply |
| `0x02` | `KIND_PREFIX_HEARTBEAT` | client → system | `send_heartbeat` | Ack only; do not parse content |
| `0x03` | `KIND_PREFIX_SUBSCRIBE` | client → system | `subscribe` (control), `subscribe_directory` (directory), `subscribe_announcements` (announcements) | Register push target and return JSON through ProcessReply; `subscribe_control` (§3), `subscribe_directory` (§6) or `subscribe_announcements` (§16.5) by `action` |
| `0x04` | `KIND_PREFIX_STOP_SENDING` | system → client | `ServerPushHandler::handle` | Control push; both stop and resume use this kind |
| `0x05` | `KIND_PREFIX_READY` | client → system | `send_ready` | Record readiness and ack only |
| `0x06` | `KIND_PREFIX_DIRECTORY_PUSH` | system → client | directory push handler | One view of a directory publication (§6.2) |
| `0x07` | `KIND_PREFIX_DIRECTORY_ACK` | client → system | `send_directory_ack` | Record the consumer's outcome of a push and ack only (§6.3) |
| `0x08` | `KIND_PREFIX_ANNOUNCE_PUSH` | system → client | announcement push handler | The set of announcements, or one instant announcement (§16.5) |
| `0x09` | `KIND_PREFIX_ANNOUNCE_ACK` | client → system | `send_announce_ack` | Record the sessions a push was queued for and ack only (§16.5) |

For any other first byte, system logs a warning and acknowledges without replying. `SystemClient` installs one push
router per channel: pushes starting with `0x06` go to the directory handler, `0x08` to the announcement handler, every
other push to the control handler, so account keeps both subscriptions on one connection and dispatch its directory
and announcement subscriptions. Every inbound message of a client also moves that client's push targets (control,
directory and announcements) to the connection it arrived on.

Every response includes an `ok` field. Failure always has this form:

```json
{"ok":false,"error":"<reason>"}
```

## 2. Range Allocation (`0x01`, `query_with_reply`)

### 2.1 Request

```json
{"action":"allocate_range","kind":"order_id","service":"kunlun-account"}
{"action":"allocate_range","kind":"reply_seq","service":"kunlun-reply"}
```

| Field | Value |
|---|---|
| `action` | Always `allocate_range` |
| `kind` | `order_id` or `reply_seq` (report sequence) |
| `service` | Requester name written to the distribution log; commas and control characters are replaced with `_` |

### 2.2 Successful Response

```json
{"ok":true,"kind":"reply_seq","start":1,"end":1000000}
```

- **Both range endpoints are inclusive**: usable values are `start, start+1, …, end`, totaling `end - start + 1` values.
- Each allocation contains `[ranges.<kind>] block_size` values (default 1,000,000). The final block may be shorter when fewer values remain in the global range.
- Global ranges:
  - `order_id`: default `1 ..= 9223372036854775807`; 0 is never allocated.
  - `reply_seq`: default `1 ..= 281474976710655`, the u48 maximum matching the Ver=11 header; configuration must not exceed u48.
- A client may request multiple times and receives a new, nonoverlapping range each time. Requesters should prefetch the next range before consuming a configured proportion of the current one.

### 2.3 Failure Response

| Condition | Example `error` |
|---|---|
| JSON cannot be parsed or `kind` is unknown | `failed to parse request: …` |
| `action` does not belong on the query channel | `query channel does not support action: …` |
| Global range exhausted | `reply_seq range exhausted (next=…, end=…)` |
| Distribution-log write failure | `distribution log I/O failed path=…: …` |

### 2.4 Uniqueness Guarantee

- Each range type has one append-only file: `{data_dir}/ranges/order_id-distribution.log` and `{data_dir}/ranges/reply_seq-distribution.log`.
- Each line is `<UTC time>,<start>,<end>,<service>`.
- **Write and fsync before replying**: every returned range is durable on disk.
- At startup, read the entire file, find the greatest `end`, and start the next range at `end + 1`. Files do not roll by date, preventing duplicates across dates and restarts.
- Ignore a final line left incomplete by a crash; that range was never returned to a requester.
- Requesters do not need to persist allocation progress. After restarting, they obtain a new range; values may skip but never repeat.

## 3. Control Channel (Per-Market Order Halts)

### 3.1 Subscription (`0x03`, `subscribe`)

Request:

```json
{"action":"subscribe_control","service":"kunlun-account"}
```

Successful response:

```json
{"ok":true}
```

- Subscriptions are keyed by client channel ID. A repeated subscription from the same client overwrites the previous one and does not duplicate pushes.
- Pushes target the connection on which that client most recently sent an inbound message of any kind. If that connection closes, delivery switches to the client's newest live connection.
- The **client must send `subscribe_control` again after every connection is established**. `SystemClient::subscribe_reconnects()` notifies it after each connection completes its handshake. This restores order-halt state to the client after a system restart.
- A subscriber whose push fails is removed and must resubscribe.
- After a successful subscription, system immediately pushes the **complete state** through the same ordered queue as later state changes:
  - Halted markets receive `stop_sending` with `reason` set to `state_sync`.
  - Other markets receive `resume_sending`.
  - The client aligns its local flags with system state. If a flag does not change, no duplicate downstream notification is required.

### 3.2 Push (`0x04`, system → client)

Payload is `[0x04][JSON]`, with JSON distinguished by `action`:

```json
{"action":"stop_sending","market":"fx","reason":"schedule"}
{"action":"stop_sending","market":"all","reason":"order_stop"}
{"action":"resume_sending","market":"cna"}
```

| Field | Value |
|---|---|
| `market` | `fx`, `cna`, or `all`; use `all` when one change covers every market |
| `reason` (stop only) | `schedule` (closed by session schedule), `order_stop` (order returned Stop), or `state_sync` (state synchronization at subscription) |
| `causes` (stop only) | Every cause holding the markets of the push, in the order `schedule`, `order_stop`; a halted market whose causes change gets another `stop_sending` ([internal protocols §7.3](../../docs/protocols/internal.md#73-control-channel)) |

Semantics:

- `stop_sending`: stop forwarding new orders for that market to order; return `ready` after in-flight orders finish and drain.
- `resume_sending`: resume order submission; no response is required.
- Apart from state synchronization at subscription, pushes occur only when effective market state changes. A client receives stop/resume messages in the same order as state changes and must apply them in arrival order.

### 3.3 ready (`0x05`, `send_ready`)

```json
{"action":"ready","market":"all"}
```

- `market` must match the received `stop_sending`.
- system collects ready messages for `[shutdown_grace] ready_timeout_ms` (default 5,000). A timeout only logs a warning listing nonresponders and does not change order-halt state.

### 3.4 Order-Halt Sources

The effective state for each market is halted whenever any source requires a halt:

| Source | Trigger | Release |
|---|---|---|
| Session schedule `[markets.<market>]` | Outside configured trading weekdays or sessions in that market's time zone | Reenter a trading session |
| order heartbeat (§4) | order returns `Stop`, affecting every market | order returns `Alive` or `Start` with default `resume_on_alive = true` |

The default schedule is open all day, every day, equivalent to a continuously open market and therefore never triggers a push.

## 4. order Heartbeat (K8, system → order)

| Item | Value |
|---|---|
| Address | `[order_heartbeat] addr`, default `127.0.0.1:9999` |
| Connection | Independent TCP connection initiated by system; does not affect the order channel |
| Packet | `kunlun_common::heartbeat_protocol`: fixed six bytes `[u32 BE len=2][ver=6][status]` |
| Send | Send `Start` (`0x01`) after connecting, then `Alive` (`0x00`) every `interval_ms` (default 25,000) |
| Reconnect | After failure or disconnection, reconnect at fixed `reconnect_backoff_ms` intervals (default 2,000); other system functions are unaffected |

For **every** `Start`/`Alive`, order replies in the same format with its **current status** when `[heartbeat] reply_alive = true`:

| order status | order response | system behavior |
|---|---|---|
| Halted: a market has reached its `[heartbeat.stop_times]` cutoff until that market's local date rolls | `Stop` (`0x02`) | Halt every market and push `{"action":"stop_sending","market":"all","reason":"order_stop"}`; repeated `Stop` responses do not generate more pushes |
| Normal | `Alive` (`0x00`) | If order previously caused the halt and `resume_on_alive = true`, release it and push `resume_sending`; the session schedule still controls effective state |

- At an order-halt cutoff, order also proactively broadcasts one `Stop` to every heartbeat connection without waiting for the next heartbeat.
- A heartbeat connection established during an order halt receives `Stop` in response to its first heartbeat.
- Because order always returns current state, `resume_on_alive = true` means to resume after the order halt ends at date rollover. With `false`, only a system restart can clear an order-induced halt.
- system only logs other statuses and pushes only when effective state changes.
- A heartbeat disconnection does not change order-halt state.
- system closes the connection without sending `Stop` when it exits.

## 5. Child-Service Launcher, Readiness Probes, and Restarts (K9, K13, K16)

When `[launcher] enabled = true`, system starts these services in order:

| Order | Binary | Arguments | Readiness probe (TCP connect) |
|---|---|---|---|
| 1 | `kunlun-data` | `--config <[launcher.data] config>` | `127.0.0.1:9110` (K13) |
| 2 | `kunlun-position` | `--config <[launcher.position] config>` | `127.0.0.1:9120` (K16) |
| 3 | `kunlun-account` | `--config <[launcher.account] config>` | `127.0.0.1:9101` |
| 4 | `kunlun-dispatch` | `--config <[launcher.dispatch] config>` | `127.0.0.1:9102` |
| 5 | `kunlun-reply` | `--config <[launcher.reply] config>` | `127.0.0.1:4880` |

- Binary search order: `bin/` → directory containing the system executable → `target/release` → `target/debug`; Windows automatically adds `.exe`. A configured value containing a path separator is used directly as a path.
- Child services must accept `--config <path>`. They inherit system's environment, standard output, and standard error; when system loaded a dotenv file and `KUNLUN_ENV_FILE` is unset, the child is pointed at the same file.
- A probe timeout (`probe_timeout_ms`) only logs a warning and proceeds to the next child. If a binary is not found, log an error and skip that child.
- kunlun-data binds its K11 listener before it connects to the database, so its probe succeeds while the database is still unreachable; it starts first and stops last so that account and dispatch can deliver their audit records. position binds 9120 only after recovering its state, so reply's report copies find it.
- system starts the launcher after its own listener, store, directory, manager listener, and administration interface; the store treats kunlun-data as unavailable until the launcher has started it and the K28 `open` succeeds.
- Child processes start with `kill_on_drop` and terminate with system. Normal shutdown runs in reverse order (reply → dispatch → account → position → data): on Unix send SIGTERM, wait `[shutdown_grace] children_ms`, then force termination; on Windows terminate immediately.

### 5.1 Exit Monitoring and Restarts

A monitor checks every child each `[launcher] monitor_interval_ms` (default 1,000) with `try_wait`, which also reaps an
exited child. A child with `restart = "never"` (the default; position, account, dispatch, and reply) is only logged
(`child.exited.unexpectedly`). A child with `restart = "on-failure"` (kunlun-data in the dev and Compose templates) is
started again with the same binary, `--config`, and environment:

| Exit | Decision |
|---|---|
| A code in `restart_prevent_exit` (default `[0, 2, 6]`: normal stop, configuration error, migration failed or schema mismatch) | No restart; error `child.restart.prevented`, state `exited`; an operator must act |
| Any other code (`3` file I/O, `4` listener, `5` runtime, `101` panic, …) or termination by a signal | Restart after `restart_initial_ms` (default 2,000), each further restart waiting twice as long up to `restart_max_ms` (default 60,000); error `child.restart name=data attempt=n status=… next_ms=…`, state `restarting` |
| An exit after `restart_burst` failures (default 5) inside `restart_window_ms` (default 600,000) | Give up: error `child.restart.gave_up`, state `gave_up`; the child stays down until an operator starts it or restarts system |

- A failure is a restarted exit, a respawn that could not start the process (counted with status `unknown`), or a
  readiness probe that timed out after a restart. After a respawn (`child.respawned`) the probe runs again in the
  background (`child.ready` or `child.probe.timeout`); a timed-out probe counts as a failure, but a process that still
  runs is not restarted for it. The probe timeout of the first start is not a failure.
- The probe only shows that the listener is bound. The store learns that kunlun-data's system store is ready from its
  own K28 `open` (`not_ready` while it opens and checks its databases: E6100 `data_starting`).
- Failures older than the window no longer count. A child that runs a whole window without a failure starts from zero
  again, with the first wait (`child.restart.reset`).
- With `[launcher] enabled = false`, `kunlun-data.service` applies the same rule with `Restart=on-failure`,
  `RestartPreventExitStatus=2 6`, and `RestartSec=2s`.

Exit status by platform:

| Platform | What the launcher sees |
|---|---|
| Unix | `code()` is the exit code (0–255) of a process that exited (a Rust panic in `main` exits with `101`); a process terminated by a signal has no code and its signal number is shown instead (`signal:9` for `SIGKILL` from the OOM killer or `kill -9`, `signal:11` for `SIGSEGV`; signal 6 is not exit code 6). A signal termination is always restarted |
| Windows | There are no signals: every exit has a code. `exit(n)` gives `n`, a panic `101`; a process killed with `TerminateProcess` (Task Manager, `taskkill /F`, the launcher's own kill) exits with `1`; an unhandled exception exits with its NTSTATUS, for example `-1073741819` (`0xC0000005`, access violation) or `-1073740791` (`0xC0000409`, fast fail or abort) |

None of the Windows-only codes is 0, 2, or 6, so a crashed or killed kunlun-data is restarted on both platforms.

What the launcher reports:

- `GET /admin/launcher` (§11) and `store.status` list every child: `name`, `state` (`starting`, `running`, `exited`,
  `restarting`, `gave_up`, `stopped`, `disabled`), `pid`, `restarts` (failures in the current window),
  `restart_burst` (0 for a child that is never restarted), `last_exit_code` (`null` after a signal), `last_exit_us`,
  `next_restart_us`.
- `/metrics`: counter `system_launcher_restarts_total{child}`, gauge `system_launcher_gave_up{child}` (0 or 1).
- When the launcher sees kunlun-data exit, the store treats kunlun-data as unavailable at once (E6100
  `data_unavailable`) instead of waiting for the K28 link to notice. This lasts until the launcher started kunlun-data
  again or a new K28 connection comes up (an operator may start it by hand after the launcher gave up). The manager
  event `store.mode` carries `data_restarts` (failures in the window) and `launcher_gave_up`, and is sent whenever
  either changes, even without a mode change.

## 6. Daily Directory (K7, K25, K26)

With `[directory] enabled = true` (needs `[store] enabled`), system publishes what three services need to know about
accounts and pending transfers. A publication is a full snapshot in three views; each consumer subscribes to its own.

| View | Consumer | Link | Entries (key order) |
|---|---|---|---|
| `auth` | kunlun-dispatch | K25 | `{full_account, status, password_hash?, dma?}` by `full_account`: login data |
| `trading` | kunlun-account | K7 | `{full_account, status, markets, name?, risk?, tasks?}` by `full_account`: order-gate data, risk settings, tasks |
| `funding` | kunlun-position | K26 | `FundingTransfer` by `txn_seq`: every published allocation and recall position has not answered yet (cumulative) |

Every account is published, closed ones included (dispatch refuses their logins as disabled). `risk` is the account's
risk settings of the publication's risk day when they differ from the defaults, absent otherwise (§14). `tasks` is the
account's assignments of the funds' tasks while `[tasks] enabled`, absent when it has none or tasks are off (§15).

### 6.1 Subscription (`0x03`, `subscribe_directory`)

```json
{"action":"subscribe_directory","service":"kunlun-dispatch","views":["auth"],
 "applied":[{"view":"auth","generation":9,"digest":"sha256:…"}]}
```

| Field | Value |
|---|---|
| `service` | Subscribing service (at most 32 characters) |
| `views` | Views wanted; distinct, at least one |
| `applied` | What the service last applied (from its last-applied files); may be empty |

Answer (ProcessReply): `{"ok":true,"generation":12}` (`generation` absent before the first publication), or
`{"ok":false,"error":"…"}` for an invalid subscription or when `[directory]` is off ("the directory is not served by
this kunlun-system ([directory] enabled = false)").

- A subscriber is keyed by its channel ID; a subscription (again after every reconnect) replaces the push target and
  names what was last applied.
- A view is **behind** when neither the subscription's `applied` (a newer generation, or the same generation and
  digest) nor an acknowledgment of the current generation or a newer one covers it. A view that is behind gets the
  current publication at once after the subscription answer, and again every `[directory] resend_unacked_ms`
  (default 30,000) until an acknowledgment (`applied`, `stale`, or `rejected`) of that generation arrives.
- A failed push removes the subscriber; it subscribes again after reconnecting.

### 6.2 Push (`0x06`, system → client)

```json
{"manifest":{"schema":1,"generation":12,"published_us":1762300800000000,"reason":"scheduled","ledger_hwm":231,
             "effective_days":{"cna":20261105,"fx":20261105},"view":"funding","count":1,"digest":"sha256:…"},
 "data":{"funding":[{"txn_uid":"01JD…","txn_seq":4,"kind":"allocate","full_account":"B0010000001",
                     "asset_kind":"cash","ccy":"CNY","amount_minor":200000000,"partial_policy":"allow",
                     "requested_us":1762268400000000,"first_generation":12}]}}
```

| Manifest field | Meaning |
|---|---|
| `schema` | Entry schema (`1`); a consumer rejects one it does not know |
| `generation` | Shared by the three views of one publication; generations only grow, also across emergency publications and restarts |
| `published_us` | Publication time |
| `reason` | `scheduled` (a publish time), `catch_up` (a publish time passed without a publication: at start, or once kunlun-data is back), `manual` (an admin's `directory.publish`), `security` (a change that takes effect at once), `emergency` (§9), `risk` (risk settings changed, §14), `task` (tasks changed, §15) |
| `base_generation` | Only for `emergency`: the publication it was built on |
| `ledger_hwm` | Newest ledger event included |
| `effective_days` | Per market (`fx`, `cna`): the trading day the publication takes effect |
| `view`, `count`, `digest` | The view, its number of entries, and `sha256:` followed by the lowercase hex SHA-256 of the entries as a canonical JSON array (key order; no whitespace; object keys in ascending byte order; absent optional fields left out) |

`FundingTransfer`: `txn_uid` (ULID; position applies each one once), `txn_seq`, `kind` (`allocate`, `recall`),
`full_account`, the asset flattened (`asset_kind` `cash` with `ccy`, or `stock` with `market` and `symbol`),
`amount_minor` (cash, minor units) or `qty` (shares), `zeroing` (a recall of everything recallable),
`partial_policy` (`allow`, `deny`), `lots` (an allocation of shares: `{batch_id, n, qty, px, fee, tax, origin_day}`
adding up to `qty`; position opens each as `XFER-{txn_uid}-{n}`), `cost_basis` (shares: the price per share without
fee or tax at which they move, the transaction's `basis_px`; left out for cash and for a transfer of shares stored
without one, which moves at the original cost), `requested_us`, `first_generation`.

Publication rules:

| Rule | Detail |
|---|---|
| Persisted before pushed | Every publication is one write set through kunlun-data (`directory_publication` with the three pushes as JSON, plus an audit row `directory.publish` for a full publication) and is pushed only once it is committed. Nothing is published while the store cannot write; the consumers keep their last-applied publication |
| Generation | One more than the highest known: kunlun-data's `publication_head` (reported by every `open`) and every publication confirmed since |
| Full publication | `scheduled`, `catch_up`, `manual`: every account as it is, and every pending allocation and recall (share transfers only before `[directory] stock_transfer_cutoff` local time), each with a `published` ledger event |
| Shrink guard | A full publication with more than `shrink_guard_pct` fewer accounts than the newest one, or with none, needs an admin's `confirm_shrink` (E4104); a scheduled one is retried every minute |
| Security publication | Made about 200 ms after an account was suspended or closed, got a new password, or lost markets: the newest publication plus only those changes. It carries the newest publication's transfers still pending and nothing new; `base_generation` is absent; it is skipped when nothing differs |
| Emergency publication | §9: the newest pushed publication plus one suspension, pushed to `auth` and `trading` only |
| Risk publication | §14: the newest publication with only the `risk` of changed accounts replaced, pushed to `trading` only |
| Task publication | §15: as a risk publication, with the `risk` and `tasks` of the changed accounts replaced |
| Tasks in every publication | With `[tasks] enabled`, every full, risk, and task publication carries each account's current `tasks` (a security or emergency publication keeps those of the publication it is built on); without it none does |

### 6.3 Acknowledgment (`0x07`, client → system)

```json
{"generation":12,"view":"funding","consumer":"kunlun-position","status":"applied","digest":"sha256:…",
 "txn_results":[{"txn_uid":"01JD…","outcome":"applied","applied_amount_minor":200000000}]}
```

| Field | Meaning |
|---|---|
| `status` | `applied` (also for a repeated push of the applied generation), `rejected` (unknown schema, wrong count or digest, invalid entries, refused by the service; `detail` says why), `stale` (the consumer applied a newer generation) |
| `digest` | The digest the consumer computed from the entries it received |
| `txn_results` | Only in an `applied` `funding` acknowledgment: position's outcome of every transfer of the push |

`TxnResult`: `txn_uid`; `outcome` `applied` (in full), `applied_partial` (a recall applied for less), or
`apply_rejected`; `applied_amount_minor` / `applied_qty`; `cut_amount_minor` / `cut_qty` (requested minus applied);
`reason_code` (`insufficient_recallable_cash`, `insufficient_sellable_qty`, `open_orders`, `trading_day_started`,
`transfer_refused`, …); `lots` (a recall of shares: `{open_exec_id, batch_id?, qty, px, fee, tax, open_day}` adding up
to `applied_qty`). position answers every transfer of a push, repeats included; system ignores results about a
transaction it already decided.

system keeps the newest acknowledgment of every (consumer, view) for `directory.status`. It writes `directory_ack` rows
in batches of at most 500 every second while the store can write (at most 10,000 wait in memory), and writes the
results of an acknowledgment with its row as one write set (ledger events, postings, lot movements, projections); a
`transfer.state` manager event follows for every changed transfer. For a transfer of shares at a cost basis the
`applied` (or `applied_partial`) event carries the bank transfer PnL (`transfer_pnl`), and a recall's shares return to
the bank as one batch `ACQ-{txn_seq}-1` at the basis, acquired on the A-share trading day of the write
([architecture §4.10](../../docs/architecture.md#410-manager-functions-kunlun-system)).

### 6.4 Consumers

| Rule | Detail |
|---|---|
| Order | Pushes are handled one at a time, in arrival order |
| Apply | A push of a newer generation replaces the whole view or is refused (the previous view stays in use); the same generation and digest is acknowledged `applied` again without a change; an older one `stale` |
| Last-applied file | The applied push as JSON, written to a temporary file, synced, then renamed: dispatch `[directory] last_applied` (default `./data/dispatch/directory-auth.json`), account `{data_dir}/directory-trading.json`, position `{data_dir}/directory-funding.json`. Read at start, so a restart without kunlun-system still has the newest publication |
| Resubscribe | After every new connection, with exponential retries up to 30 s, naming the generation and digest applied |
| dispatch | Swaps its login records at once; sessions of an account that is no longer active get a ForceLogout notice and are closed |
| account | Swaps the order gate's records; a new account is routed to a shard by hash; every risk shard gets the update; the `tasks` are kept for query kind 11, and the sessions of an account whose tasks changed get Notification kind 7 |
| position | Applies the transfers before it acknowledges ([internal protocols, K26](../../docs/protocols/internal.md#18-k25-k26-and-k7-directory-subscriptions)); an emergency publication never reaches it |

## 7. Store Link to kunlun-data (K28, K12)

With `[store] enabled = true`, system keeps users, funds, managers, accounts, the fund banks and their ledger,
the directory publications, and the tasks in memory and persists every change through kunlun-data; it holds no database account.

| Item | Value |
|---|---|
| Address | `[store] data_addr`, default `127.0.0.1:9110` (kunlun-data's listener, shared with K11, K17, and K23) |
| Channel | `RedundantChannel<TcpTransport>`, label `system_store`, cumulative, one slot (forced), client role `"system  "`; answers come with `commit_with_reply` |
| K28 | `[0x18][JSON StoreRequest]`: `{"op":"open","boot_id","schema_version"}`, `{"op":"write",…}`, `{"op":"status"}` |
| K12 | `[0x11][JSON DataQuery]` with the `system_*` kinds and the instrument master kinds (below) |
| In flight | One write set at a time; a slow answer delays the queued writes, never the reads served from memory |

Write path (one serial actor):

1. A repeated `(user, request_id)` within `[store] idempotency_window_ms` (default 15 minutes, restored from the audit
   trail after a restart) gets the original answer with `replayed: true`.
2. Mode check (below); then the operation prepares its changes against the state.
3. One write set: whole rows (`upserts`), append-only rows (`inserts`), keys (`deletes`), and one `audit_log` row;
   sequence numbers from `head + 1`, one per inserted row; checked against the table catalog of
   `kunlun-system-schema` and at most 4 MiB.
4. `committed` or `duplicate` → applied to memory → answered. `rejected` 9203 → not applied, answered E9203.
   `rejected` 9201 or 9202 → blocked. No answer within `request_timeout_ms` → in doubt: resent with the same
   `write_set_uid` and the current epoch every `in_doubt_retry_ms` until `committed` or `duplicate`.

`open` is sent after every (re)connection: the answer's `epoch` fences out any other writer, `head_seq` must equal the
state's head (or the write set in doubt is resolved first), and `publication_head` raises the directory's next
generation. `status` is polled every `status_poll_ms`; `last_check = mismatch` (kunlun-data's storage check) blocks.

| Mode | When | Writes | Logins |
|---|---|---|---|
| `degraded` | The complete state was never loaded (kunlun-data unreachable or starting, or `system_state` answered `complete = false`) | E6100 `degraded`, `retry_after_ms` = `load_retry_ms` | E6100 `degraded`, `retry_after_ms` 10,000 |
| `normal` | Loaded, opened, connected | Sent | Yes |
| `in_doubt` | A write set awaits confirmation | E6100 `in_doubt` (with `in_doubt: {txn_uid, write_set_uid}` only for the same `(user, request_id)`) | Yes |
| `data_unavailable` | K28 down, the `open` failed, or the launcher saw kunlun-data exit | E6100 `data_unavailable`, `retry_after_ms` = `[store] retry_after_ms` | Yes (from memory) |
| `data_starting` | kunlun-data answered `not_ready`, the state is being loaded again, or emergency suspensions are being written | E6100 `data_starting`, `retry_after_ms` = `retry_after_starting_ms` | Yes |
| `blocked` | 9201 or 9202, a refused `open`, a head that differs from kunlun-data's, a storage-check mismatch, a reconciliation difference, or a corrupt emergency journal | E9200 (E9204 for the journal) | Yes, read-only |

`store.unblock` (admin) clears a block with a full reload before writes resume. Range allocation, halt control, and
the launcher never depend on the store.

K12 kinds system sends:

| Kind | Used for |
|---|---|
| `system_state` | The load: every master table (`task` and `task_account` included) and the ledger projections page by page (`limit` = `load_page_rows`, `as_of_seq` = the `open`'s head; every page must be `complete` with the same `as_of_seq`) |
| `system_ledger_txn` | Pending transactions during the load; `ledger.get` |
| `system_ledger_events` | `ledger.list` |
| `system_audit` | `audit.list`; the idempotency answers restored at start |
| `system_publications`, `system_publication` | The newest publication and its pushes at start; `directory.history` |
| `system_digest` | The ledger reconciliation (`[store] reconcile_at`, and after kunlun-data finished replaying its buffer); a difference blocks, a `partial` answer is skipped |
| `system_task_revisions` | `task.history` (`kind` `revisions`); with `[tasks] enabled`, the load pages through it, newest first, until it has the newest revision of every task open or closed within `[tasks] keep_closed_days` (and the revision before it after a substantive change), or the rows are older than the oldest such task |
| `system_task_evals` | `task.history` (`kind` `evals`; `from_us` and `to_us` become evaluation days in `[directory] timezone`) |
| `cna_instrument_days` | `instrument.days` (§7.1); answered by kunlun-data's instrument store (`[instruments]`), not by the system store |
| `cna_instruments` | `instrument.list` (§7.1); likewise |
| `position_fund_days` | `pnl.fund_days` and, with `full_account`, `pnl.account_days` (§7.2); answered from kunlun-data's own position tables (`position_pnl`, `position_fill`), not by the system store |

Ledger and audit queries carry the fund scope of the session (`"all"` for an admin, `{"only": [...]}` for a
manager). The formats are in [internal protocols, K28 and K12](../../docs/protocols/internal.md#20-k28-system--data-system-store).

### 7.1 Instrument Master Reads (`instrument.days`, `instrument.list`)

The daily A-share instrument master (商品档) is built by kunlun-quote every trading day and read by kunlun-data from
kunlun-quote's database (`[instruments]` in `data.toml`). Both operations are read-only reference data for any user:
admins and managers read the same, nothing is cached, written or audited, and they depend on kunlun-data answering,
not on the store mode. No operation starts a fetch; kunlun-quote's administration interface does that.

| Operation | Parameters | K12 query | Result |
|---|---|---|---|
| `instrument.days` | `{ "market"?: "cna" }` | `{"kind":"cna_instrument_days","request_id":…}` | `{ "latest_day", "latest_status", "days": [ … ] }`: the stored days, newest first (at most 31); `latest_*` are those of the newest header, which kunlun-quote writes at the day start (`pending` or `non_trading`) |
| `instrument.list` | `{ "market"?: "cna", "trading_day"?: YYYYMMDD, "rev"?: n, "cursor"?: code, "limit"?: 1–2000 }` | `{"kind":"cna_instruments","request_id":…,"trading_day","rev","cursor","limit","max_bytes":0}` (absent fields 0 or empty) | One page of the day's rows in code order (`trading_day` absent: the newest ready day) |

```json
{"op":"instrument.days","params":{}}
{"latest_day":20261113,"latest_status":"pending",
 "days":[{"trading_day":20261113,"status":"pending","rev":0,"phase":null,"rows":0,"board_counts":{},…},
         {"trading_day":20261112,"status":"ready","rev":2,"phase":"confirmed","rows":5310,
          "board_counts":{"chinext":1390,"sse_main":1700,"star":590,"szse_main":1630},"digest":"sha256:…",
          "source":"eastmoney","limit_computed":0,"mismatch":3,"name_outside_gb2312":0,"attempts":2,"last_error":null,
          "started_us":1794445200000000,"published_us":1794446400000000,"updated_us":1794446400000000}]}

{"op":"instrument.list","params":{"limit":2000}}
{"result":"ok","trading_day":20261112,"rev":2,"phase":"confirmed","total":5310,"px_scale":2,
 "published_us":1794446400000000,"latest_day":20261113,"latest_status":"pending",
 "items":[{"symbol":"000001","exchange":2,"board":3,"name":"平安银行","status":1,"flags":0,
           "prev_close":"11.71","limit_up":"12.88","limit_down":"10.54","limit_source":2,"limit_pct":10,
           "min_qty":100,"qty_step":100,"list_date":19910403,"total_shares":19405918198,
           "float_shares":19405684991,"industry":"银行Ⅱ"}, …],
 "next_cursor":"002432","has_more":true}
```

- Prices are decimal strings of the page's `px_scale` (`prev_close`, `limit_up`, `limit_down`; absent limits mean no
  limit that day); codes (`exchange`, `board`, `status`, `limit_source`) and `flags` are the numbers of
  [`kunlun_common::instrument`](../../common/src/instrument/mod.rs).
- Paging: the next page passes `cursor` = `next_cursor` and `rev` = the first page's `rev` (and its `trading_day`).
  `next_cursor` is absent on the last page.
- `result` other than `ok` (no error): `not_found` (no ready day matches: the day is not stored or not ready, or none
  is ready yet; `latest_*` still say how the newest day stands) and `changed` (`rev` names a revision the day no longer
  has; `rev` carries the current one, start again from the first page). Both come without items.

| Failure | Error |
|---|---|
| A market other than `cna`, a `trading_day` that is not a date, a `cursor` that is not a symbol, `limit` outside 1–2000 | E4005 |
| kunlun-data has no readable instrument master (`[instruments] source = "none"`, quote database down, schema older than 4) | E4004 `not_available`, the message carries kunlun-data's reason |
| kunlun-data does not answer (link down, timeout, error reply, unreadable answer) | E6100 (retriable) |

### 7.2 Fund Days (`pnl.fund_days`, `pnl.account_days`)

`pnl.fund_days {fund, market, ccy?, from_day?, to_day?}` (any user, within the session's funds: E2300 otherwise) reads
the ended days of one fund in one market and currency: `ccy` defaults to `CNY` in `cna` and is required in `fx`;
`to_day` defaults to the calendar day before today's A-share trading day, `from_day` to `to_day` three years back, and a
longer range is E4005. system sends `position_fund_days` pages (`cursor_day` from the page before, `limit` 0, at most 16
pages) until `has_more` is false; a page of another fund, market, or currency is dropped, logged
(`system.manager: pnl.fund_days.dropped`), and ends the reading.

```json
{"kind":"position_fund_days","request_id":41,"fund":"A001","market":2,"ccy":"CNY","from_day":20231124,"to_day":20261124,"cursor_day":0,"limit":0}
```

A day kunlun-data returns without a day summary (`session` `null`) is completed here:

| Part | From |
|---|---|
| `session` | Monday to Friday (`session_source` `weekday`); a day with its summary keeps the position service's (`position`) |
| `cash.transfers` | The ledger: the cash allocations (positive) and recalls (negative) of the fund's accounts in the currency that took effect (`effective`, `partial`), each on the A-share trading day of the event that applied it, added up to the day |
| `cash.cash` | `transfers + flows` (kunlun-data's derived `flows`) |
| `transfer_pnl` | Every `cna` `CNY` day: the fund's bank transfer PnL applied on the day (`day`) and up to it (`cum`) |

Before the derived cash is used, system asks kunlun-position for the fund's `cash` rows in the currency (K27, §8) and
compares every account: kunlun-data's `account_flows` (the flows of all its fills) with the row's `flows`, the
ledger's transfers with the row's `transfers` (an account missing on one side counts as 0). The answer's `check` holds
the comparison; flows that differ leave `cash.flows` and `cash.cash` `null` (`derived` `cash_mismatch`), transfers that
differ `cash.transfers` and `cash.cash` (`transfers_mismatch`). Without `[position_query] enabled` or an answer from
kunlun-position both count as differing (the reason in `check.detail`). A comparison that matched is kept in memory
for the A-share trading day it was made on (by fund, market, and currency; a restart forgets it); one that did not is
made again on the next call (`system.manager: pnl.fund_days.cash_mismatch`).

| Failure | Error |
|---|---|
| A fund code that is not one, days that are not dates, `from_day > to_day`, more than three years, `fx` without `ccy` | E4005 |
| kunlun-data answered `unavailable` (database not connected, over its time limit) | E4004 `not_available`, the message carries kunlun-data's reason |
| kunlun-data answered `invalid` | E4005, `reason` `query` |
| kunlun-data does not answer (link down, timeout, error reply, unreadable answer) | E6100 (retriable) |

`pnl.account_days {full_account, market, ccy?, from_day?, to_day?}` (any user, within the account's fund: E2300
otherwise; an account without rows has no days) is the same reading of one account: the K12 pages carry
`full_account` and kunlun-data answers the account's rows (level 2), completed from its own symbol rows and fills, with
its own `account_flows`; the ledger's transfers are those to that account, the K27 `cash` query names the account
(`"account":"A0010000004"`), the check holds that account alone and is kept by fund, account, market, and currency
apart from the fund's; no day carries `transfer_pnl`. The answer is `pnl.fund_days`'s with `full_account`. A page
without the asked `full_account` (a kunlun-data that reads the fund's days only) is E4004 `not_available`
(`system.manager: pnl.account_days.not_served`); the logs of the reading are `pnl.account_days.*`.

```json
{"kind":"position_fund_days","request_id":42,"fund":"A001","full_account":"A0010000004","market":2,"ccy":"CNY","from_day":20231124,"to_day":20261124,"cursor_day":0,"limit":0}
```

## 8. PnL Link to kunlun-position (K27)

With `[position_query] enabled = true`, the `pnl.*` operations and the holdings check of `account.close` ask
kunlun-position, and so do the risk baseline (§14) and the tasks (§15): one `pnl` query of level `symbol` per (fund,
market, symbol) for the daily evaluation, for the `baseline` of an account assigned to a task, and for `task.get` with
`live`.

| Item | Value |
|---|---|
| Address | `[position_query] addr`, default `127.0.0.1:9120` (position's K14 listener) |
| Channel | `RedundantChannel<TcpTransport>`, label `position_admin`, cumulative, one slot (forced), client role `"system  "` |
| Request | `[0x17][JSON PositionAdminQuery]`; the answer is one `PositionAdminAnswer` JSON in the reply |

```json
{"kind":"pnl","request_id":3,"level":"fund","funds":{"only":["B001"]},"market":"cna","ccy":"CNY"}
{"kind":"lots","request_id":4,"funds":"all","account":"B0010000001"}
{"kind":"cash","request_id":5,"funds":{"only":["B001"]},"account":"B0010000001","ccy":"CNY"}
```

Answer: `{"request_id", "result": "ok"|"invalid"|"unavailable", "detail"?, "as_of_us", "trading_days": {"cna": 20261105,
"fx": null}, "rows"? | "lots"? | "cash"?}`.

- Every query carries the session's fund scope: `"all"` for an admin, `{"only": [assigned funds]}` for a manager
  (an empty list sees nothing). position never computes a row outside it; a `total` row of a limited scope adds up the
  funds inside it; an account filter outside the scope is `invalid`.
- system checks the answer against the same scope and the query's account again: rows of other funds or accounts
  are dropped, logged (`system.position: answer.outside_scope`), and counted (`outside_scope`).
- Rows are per (market, currency) and never summed across currencies; amounts are decimal strings.

| Failure | Manager answer |
|---|---|
| No connection (position stopped, recovering, or not listening yet) | E6102, `reason` `not_connected` |
| No answer within `[position_query] timeout_ms` (default 5,000) | E6102, `no_answer` |
| Refused payload, unreadable answer, or the answer of another request | E6102, `bad_answer` |
| position answered `unavailable` (engine busy or stopping) | E6102, `unavailable` |
| position answered `invalid` | E4005, `reason` `position_query` |

E6102 is retriable and carries `retry_after_ms` = `[position_query] retry_after_ms`. The K27 `pnl.*` operations never
touch the store, so they work while kunlun-data is down (`pnl.fund_days` and `pnl.account_days` read kunlun-data,
§7.2). Counter:
`system_position_queries_total{result}`.

`pnl.fund_board {fund, market, ccy?, all_symbols?}` sends three queries at once within `{"only": [fund]}`: `pnl` of
level `fund` (filters `market`, `ccy`), `pnl` of level `symbol` with `active_only` unless `all_symbols`, and `cash`
(filter `ccy`). Its `as_of_us` is the oldest of the three, `trading_days` their union; the A-share `CNY` fund row gets
`transfer_pnl` as in `pnl.fund`, the cash rows are added up per currency (`{ccy, accounts, transfers, flows, cash}`),
and `session` (`{"<market>": bool}`) is the fund row's `session`, else Monday to Friday without the A-share holidays
kunlun-quote named (known with `[tasks] enabled`, §15).

## 9. Emergency Suspension Channel

With `[store.emergency] enabled = true` (needs `[directory] enabled`), an admin can suspend an account while
kunlun-data is down or a write set is in doubt: from the manager-app (`account.emergency_suspend`) or on system's host
(`kunlun-system emergency suspend`, through the administration interface).

### 9.1 Operation

`account.emergency_suspend {"full_account", "reason"}` with the call's `request_id`:

| Situation | Answer |
|---|---|
| A manager | E2300 |
| `[store.emergency]` or `[directory]` off | E4004, `reason` `not_available` |
| Never loaded (degraded) | E6100 `degraded` (`kunlun-system emergency status` still works) |
| Blocked; journal corrupt or not writable | E9200; E9204 |
| Unknown account; not `active` in effect; no publication yet | E9002; E4005 `not_active`; E4005 `no_publication` |
| The store can write (`normal`) | One write set: the account suspended and a security publication; `{"generation": <security generation>, "record_uid": <audit_uid>, "pending_persist": false}` |
| `data_unavailable`, `data_starting`, or `in_doubt` (also while earlier emergency suspensions are being written) | The journal path below; `{"generation": <emergency generation>, "record_uid", "pending_persist": true}` |

A repeated `request_id` gets the original answer (`replayed`), also after a restart: from the journal before the
suspension is written, from the audit trail after. The account view shows `status: suspended` with
`pending_persist: true` until it is written.

### 9.2 Journal Path

1. The account exists and is active in effect; the state was loaded once.
2. Base: the newest publication pushed (it may itself be an emergency publication). The account is set to `suspended`
   in its `auth` and `trading` entries; nothing else changes (no change that is not in the database, no pending one).
   `funding` is the base's, unchanged.
3. `generation` = max(kunlun-data's publication head, the newest pushed, the journal's highest, a publication in
   doubt) + 1; `reason` = `emergency`; `base_generation` = the base's; `ledger_hwm` and `effective_days` are the
   base's.
4. The `suspend` line is written to the journal, then `sync_all`; for the first line of a file its directory is synced
   too. A write or sync that fails cuts the line back and answers E9204; nothing is pushed.
5. Only then: `0x06` to dispatch (`auth`) and account (`trading`), never to position; the answer; the manager event
   `account.emergency` with `state: pending` to every session. dispatch closes the account's sessions and refuses its
   logins; account's gate refuses its orders.
6. Acknowledgments of that generation are kept in memory for the write below.

### 9.3 Journal File

`[store.emergency] journal` (default `{[system] data_dir}/emergency.jsonl`; `./data/system/emergency.jsonl` in the
templates). On Unix it is created with mode `0600`. **Its `suspend` lines hold the complete `auth` view, password hashes
included**: keep the file and its archives as protected as `.env`.

```text
{"kind":"suspend","v":1,"seq":1,"record_uid":"01JE…","ts_us":…,"actor_user_id":1,"actor_username":"admin",
 "actor_role":"admin","peer_ip":"203.0.113.13","session_id":17,"request_id":"9a2e…","full_account":"B0010000002",
 "before":{"status":"active","version":7},"after":{"status":"suspended","version":8},"reason":"…",
 "generation":10,"base_generation":9,"published_us":…,"auth":{push},"trading":{push},"funding":{push},
 "digests":{"auth":"sha256:…","trading":"sha256:…","funding":"sha256:…"},"crc32":"5f1a09c2"}
{"kind":"persisted","v":1,"through_seq":1,"write_set_uid":"01JE…","crc32":"…"}
```

- One JSON object per line. `seq` numbers the suspensions of the file from 1; `record_uid` (ULID) is also the
  `audit_uid` of its audit row; `actor_user_id` and `session_id` are `null` for the host command line (username
  `host:<operator>`). `auth`, `trading`, and `funding` are the complete pushes (manifest and entries).
- `crc32` is eight lowercase hex digits of the CRC-32 of the line's JSON without the `crc32` member, which is always
  last: the line is that JSON with `,"crc32":"xxxxxxxx"` inserted before its closing brace.
- A `persisted` line says that every `suspend` line up to `through_seq` is in the database.
- The file is opened for writing and positioned at its end, not in append mode: on Windows `sync_all`
  (`FlushFileBuffers`) and cutting a line back need a handle with write access to the data.

Reading at start:

| Found | Outcome |
|---|---|
| The last line has no newline, a wrong CRC, or is not a record | A crash while it was written: it was never pushed nor answered, so it is dropped (the file is cut before it) with a warning |
| Any other line like that, a `suspend` whose `seq` does not follow, or a `persisted` line past the last `suspend` or behind an earlier one | Corrupt: the store is blocked (E9204; logins and reads still work) until an operator inspects and repairs it |
| Suspensions not persisted, kunlun-data down | Subscribers are answered with the newest emergency publication of the journal (also while degraded); generations never go back |
| Suspensions not persisted, kunlun-data up | The state is loaded, the suspensions are laid over it, then written as below |

### 9.4 Write After Recovery

Once kunlun-data is back: `open` → the write set in doubt resolved → the **first** write set W-e holds every
suspension not yet persisted, in `seq` order:

- a `sys_account` upsert (status `suspended`, `version` = max(`after.version`, database version + 1)), skipped when
  the database account is no longer active;
- one `directory_publication` row per suspension (generation, reason `emergency`, base, the stored pushes);
- one `audit_log` row per suspension (`audit_uid` = `record_uid`, `op` = `account.emergency_suspend`, the actor fields
  of the line, `detail.emergency = true` with the reason, generation, and answer);
- the kept `directory_ack` rows of those generations.

Its `write_set_uid` is derived from the first and last `record_uid`, so a resend after a timeout is answered
`duplicate`. Suspensions whose generation kunlun-data already holds (committed before a restart) get a `persisted` line
without a write. `committed` or `duplicate` → `persisted` line → `sync_all` → the file is renamed
`emergency-<UTC>.persisted.jsonl` (for example `emergency-20261105T020005Z.persisted.jsonl`) in the same directory, and
archives older than `archive_keep_days` (default 30) are removed → `account.emergency` with `state: persisted`, with no
second push. Until then other writes get E6100 `data_starting`; normal writes, the manager-app's retries, and a missed
publication follow afterwards. A refused W-e blocks the store.

### 9.5 Command Line

On system's host (the administration interface binds a loopback address):

```text
kunlun-system emergency suspend <full_account> --reason <text> [--operator <name>] [--request-id <id>] [--admin <addr>]
kunlun-system emergency status  [--admin <addr>]
kunlun-system emergency inspect [--admin <addr>]
kunlun-system emergency repair --drop <seq> [--admin <addr>]
```

- `--admin` defaults to `127.0.0.1:7779`; `--operator` defaults to the `USER` or `USERNAME` variable and names the
  person in the audit trail; without `--request-id` system generates one.
- `status` lists the pending suspensions; `inspect` checks every journal line (`verdict`: `ok`, `last_line_damaged`,
  `corrupt`) and lists the archives; `repair --drop <n>` drops the damaged line whose readable `seq` (or
  `through_seq`) is `n`, otherwise the damaged line number `n`, never a valid line, then lifts the journal block and
  reloads.
- The command prints the JSON answer. Exit codes: 0 success (HTTP 200), 1 refused (the answer says why), 2 usage or
  connection error.

## 10. Manager Listener (K24)

With `[manager] enabled = true` (needs `[store] enabled`), system listens on `[manager] bind` (default `0.0.0.0:7778`)
for manager-app connections; the frames (`0x02`, `0x30`, `0x82`, `0xB0`, `0xB1`, `0x7F`), the JSON operations, the
events, and the error answers are defined in [client-v1](../../docs/protocols/client-v1.md).

- A connection from an address in `[manager] allowed_peers` (the gateway) starts with the gateway's 32-byte RelayHeader
  (`KLRH`, [internal protocols §3.1](../../docs/protocols/internal.md#31-relayheader)); its client address is the one
  in the header. A connection from a loopback address without the header is a direct connection (`kunlun-cli manager
  --direct`, the manager-app's direct mode on this host). Any other source is closed; at most `max_connections` are
  served.
- The first frame must be `0x02 ManagerLogin` within `handshake_timeout_ms` (default 10,000); anything else is answered
  `0x82` with status 2205 and closed. A connection without any frame (heartbeats included) for `idle_timeout_ms`
  (default 60,000) is closed.
- Passwords are argon2id hashes checked in memory; `max_failed_logins` (5) failures lock the username for
  `lockout_ms` (15 minutes); a resume token stays valid `resume_token_ttl_ms` (5 minutes) after its connection closed.
  Failure counts, locks, and resume tokens live in memory only.
- After a login the first event is the current `store.mode`; up to `max_inflight_per_session` (16) requests of a
  session run at once.
- The first admin is created when the loaded state has none and `[bootstrap] admin_password_hash` is set (from
  `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH`); `[bootstrap] import_clients` imports a `clients.toml` once into a store
  without accounts.

## 11. Administration Interface

With `[admin_http] enabled = true`, system serves HTTP on `[admin_http] bind` (default `127.0.0.1:7779`, loopback
only).

| Method | Path | Answer |
|---|---|---|
| GET | `/health` | `ok`; 200 whenever the process runs |
| GET | `/ready` | 200 once system started (range allocation, halt control, and the launcher never depend on kunlun-data); the body reports the store, the manager listener, the K27 and K31 links, and the client-update listener, which do not affect readiness |
| GET | `/metrics` | Prometheus text (below) |
| GET | `/admin/store` | The store as `store.status` answers it: mode, since, reason, epoch, head, the write set in doubt, kunlun-data's last `status`, the launcher's children, the emergency journal (`pending_records`, `last_generation`, `oldest_pending_us`); 404 without `[store]` |
| GET | `/admin/directory` | The directory as `directory.status` answers it: newest publication, changes waiting, next publish time, consumers and their acknowledgments; 404 without `[directory]` |
| GET | `/admin/launcher` | `{"enabled": bool, "children": [{name, state, pid, restarts, restart_burst, last_exit_code, last_exit_us, next_restart_us}]}` |
| GET | `/admin/emergency/status` | `{"store": {mode, since_us, reason}, "emergency": {enabled, journal, corrupt, status, pending: [{seq, record_uid, full_account, generation, ts_us, actor_username, reason}]}}` |
| GET | `/admin/emergency/inspect` | `{journal, exists, lines: [{line, kind, seq, ok, complete, error, full_account, generation, ts_us, record_uid}], verdict, archives}`; 404 (E4004) without `[store.emergency]`, 500 (E9204) when the file cannot be read |
| POST | `/admin/emergency/suspend` | Body `{"full_account", "reason", "operator"?, "request_id"?}` → the manager reply JSON of `account.emergency_suspend`; audited with role `admin`, username `host:<operator>`, the caller's address, and no user id |
| POST | `/admin/emergency/repair` | Body `{"drop": n}` → `{"result": {dropped_line, corrupt, status}}` |
| GET | `/admin/client-update` | The release catalog (§12), scanned first when the last scan is older than `rescan_ms`: `{enabled, addr, root, root_state, scanned_at_ms, scan_ms, connections, active_downloads, platforms: [{platform, latest, versions: [{version, targets, published_at, commit, files, total_bytes, manifest_sha256, signed}], skipped: [{dir, reason}], ignored, error}], settings: {platforms, require_signature, max_connections, max_downloads, max_bytes_per_sec, rescan_ms, idle_timeout_ms, allowed_peers}}`; 404 without `[client_update]` |
| POST | `/admin/client-update/rescan` | Scans the release root at once; the body of `GET /admin/client-update` |
| GET | `/admin/tasks` | The tasks (§15): the schedule (`timezone`, `evaluate_at`, `catchup_on_start`, `retry_ms`, `markets`, `clock`, `now_us`, `today`, `next_run_us`), the day's groups waiting for a retry (`current`), the newest run (`last_run`), the last day given up (`gave_up`), when the holidays were last read (`calendar_as_of_us`), the number of assignments, and the open tasks (`open_tasks`, as `task.list` shows them); 404 without `[tasks] enabled` |
| POST | `/admin/tasks/evaluate` | Evaluates a day at once (`?day=YYYY-MM-DD`; today by the tasks' clock when absent; 400 for a day after today or a malformed one): only the assignments due on that day are judged, so a repeat writes nothing. Answers the run's report (as `last_run`); logged `system.admin: tasks.evaluate day=… peer="…"`; 404 without `[tasks] enabled` |
| POST | `/admin/announcements` | Creates a system announcement (§16.3); `kunlun-system announce send` |
| GET | `/admin/announcements[?all=1]` | `{"result": {"items": [AnnouncementView…]}}`: scheduled and active ones; with `all=1` also the ended and expired ones kept; `kunlun-system announce list` |
| GET | `/admin/announcements/{id}` | One announcement with its changes (`revisions`); `kunlun-system announce show` |
| POST | `/admin/announcements/{id}/end` | Ends an announcement early (§16.3); `kunlun-system announce end` |
| GET | `/admin/announcements/catalog` | The announcement codes (§16.2) and the time zone of the rules; `kunlun-system announce catalog` |

`/ready` body:

```json
{ "ready": true,
  "store": { "enabled": true, "mode": "normal", "since_us": 1762308000000000, "reason": null,
             "epoch": 44, "head_seq": 239, "in_doubt": null, "data_mode": "direct" },
  "manager": { "enabled": true, "addr": "0.0.0.0:7778", "sessions": 2 },
  "position_query": { "enabled": true, "addr": "127.0.0.1:9120", "up": true },
  "quote_admin": { "enabled": true, "addr": "203.0.113.30:9130", "connected": true },
  "client_update": { "enabled": true, "addr": "0.0.0.0:7780", "latest": { "windows": "0.0.2", "macos": null } },
  "announcements": { "enabled": true, "state": "ok", "reason": null, "journal": "./data/system/announcements.jsonl",
                     "boot": "9f2c1a7e5b3d4c11", "set_rev": 3, "flash_seq": 0, "set_items": 1, "active": 1, "scheduled": 0,
                     "subscribers": [ { "service": "kunlun-dispatch", "peer": "127.0.0.1:50122", "acked_set_rev": 3, "sessions": 37 } ] } }
```

`announcements.state` is `journal_corrupt` (with the reason) while the journal cannot be used (§16.6).

`/admin/tasks` body:

```json
{ "enabled": true, "timezone": "Asia/Shanghai", "evaluate_at": "08:00", "catchup_on_start": true, "retry_ms": 60000,
  "markets": ["cna"], "clock": "system", "now_us": 1762911000000000, "today": "2026-11-12",
  "next_run_us": 1762992000000000,
  "current": { "day": "2026-11-12", "failed_groups": ["B001/cna/600519"], "next_retry_us": 1762911060000000 },
  "last_run": { "day": "2026-11-12", "run_id": "2026-11-12#2", "manual": false, "retry": true,
                "started_us": 1762910940000000, "finished_us": 1762910941000000, "elapsed_ms": 812, "late": true,
                "groups": 1, "written": 0, "failed": { "B001/cna/600519": "no answer within 6000 ms" }, "funds": [] },
  "gave_up": null, "calendar_as_of_us": 1762909200000000, "assignments": 14, "open_tasks": [ … ] }
```

`clock` is `system`, or `file:<path>` when `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` names a file (§15). A group is
`<fund>/<market>/<symbol>`.

Disabled parts answer `{"enabled": false}`. The emergency endpoints answer HTTP 200 for success and map an error code
otherwise: 6xxx → 503, 9002 → 404, other 9xxx → 500, everything else (2xxx, 4xxx) → 409; a body that is not the
expected JSON (at most 64 KiB) → 400 with E4005; every `/admin/emergency/*` path answers 404 without `[store]`. The
announcement endpoints map the same way, except that a caller not on a loopback address gets 403 (E2300
`not_loopback`) and a kunlun-system without `[announcements] enabled` 404 (E4004 `not_available`) (§16.3).

Metrics:

| Name | Type | Labels or meaning |
|---|---|---|
| `system_store_writes_total` | Counter | `result`: `committed`, `duplicate`, `replayed`, `rejected`, `blocked`, `in_doubt`, `unavailable`, `refused`, `emergency` |
| `system_store_in_doubt_resolved_total` | Counter | `result`: `committed`, `duplicate`, `rejected` |
| `system_store_opens_total` | Counter | `result`: `ok`, `not_ready`, `rejected`, `failed` |
| `system_store_loads_total` | Counter | `result`: `ok`, `failed` |
| `system_store_mode{mode}`, `system_store_epoch`, `system_store_head_seq`, `system_store_in_doubt`, `system_store_mode_since_us`, `system_store_emergency_pending` | Gauge | The store's mode (1 for the current one), epoch, head, a write set in doubt, since when, journaled suspensions not yet written |
| `system_manager_logins_total` | Counter | `result`: `ok`, `resumed`, `failed`, `locked`, `disabled`, `degraded`, `invalid` |
| `system_manager_requests_total`, `system_manager_connections_total` | Counter | `result`: `ok` or `error`; `accepted` or `rejected` |
| `system_manager_sessions` | Gauge | Logged-in sessions |
| `system_directory_publications_total` | Counter | `result`: `scheduled`, `catch_up`, `manual`, `security`, `emergency`, `risk`, `task`, `refused`, `failed` |
| `system_directory_pushes_total`, `system_directory_acks_total` | Counter | `result`: `sent` or `failed`; `applied`, `rejected`, `stale`, or `invalid` |
| `system_directory_generation`, `system_directory_published_us`, `system_directory_accounts`, `system_directory_pending_changes`, `system_directory_waiting_for_data`, `system_directory_subscribers`, `system_directory_pending_acks`, `system_directory_consumers_behind` | Gauge | The newest publication and the consumers |
| `system_ledger_reconciliations_total` | Counter | `result`: `ok`, `mismatch`, `partial`, `failed` |
| `system_position_queries_total` | Counter | `result`: `ok`, `not_connected`, `no_answer`, `bad_answer`, `unavailable`, `invalid`, `outside_scope` |
| `system_quote_admin_queries_total` | Counter | `result`: `ok`, `not_connected`, `no_answer`, `unsupported`, `not_available` (kunlun-quote does not know the query's kind), `bad_answer` |
| `system_launcher_restarts_total{child}`, `system_launcher_gave_up{child}` | Counter, gauge | Restarts per child; 1 while the launcher gave up |
| `system_client_update_connections_total` | Counter | `result`: `accepted`, `rejected` (peer, relay header, limit) |
| `system_client_update_hellos_total` | Counter | `result`: `ok`, `invalid` (E4xxx), `unavailable` (E6000) |
| `system_client_update_downloads_total{platform,result}` | Counter | `file` requests per configured platform (`other` for the rest): `ok`, `aborted` (connection closed while streaming), `busy` (E6001), `invalid` (E4005), `error` (E9000) |
| `system_client_update_bytes_total` | Counter | File bytes queued for the clients |
| `system_client_update_active_downloads`, `system_client_update_connections` | Gauge | Files streaming now; open update connections |
| `system_task_eval_runs_total` | Counter | `result`: `ok`, `partial` (some groups failed), `failed` (every group failed), `abandoned` (a day ended with groups not done) |
| `system_task_eval_groups_total` | Counter | `result`: `ok`, `failed` (not read in time, or not written) |
| `system_task_revisions_total{op}` | Counter | Task revisions written: `create`, `update`, `remove`, `system` |
| `system_tasks_open`, `system_task_assignments{status}` | Gauge | With `[tasks] enabled` (as the next row): open tasks; assignments still on a task that is not removed, per `status` (`in_progress`, `achieved`, `missed`) |
| `system_task_eval_last_day`, `system_task_eval_last_ms`, `system_task_eval_failed_groups` | Gauge | Day of the newest run (`YYYYMMDD`, 0 before one), its wall time, the day's groups waiting for a retry |
| `system_announcements_total` | Counter | `result`: `created`, `ended`, `restart_ended`, `replayed` (a repeated `request_id`), `refused` (a request the rules refuse), `failed` (the journal could not be written) |
| `system_announcement_pushes_total{kind,result}` | Counter | `kind`: `set`, `flash`; `result`: `sent`, `failed`, `repushed` (sets only), `acked` |
| `system_announcements_active`, `system_announcement_subscribers`, `system_announcements_available` | Gauge | With `[announcements] enabled`: announcements in their window; subscribed dispatch connections; 0 while the journal cannot be used |

## 12. Client-Update Listener (K29)

With `[client_update] enabled = true` (independent of `[store]`), system listens on `[client_update] bind` (default
`0.0.0.0:7780`) for the trading App's update connections and serves the releases under `[client_update] root`
(`<root>/<platform>/<MAJOR.MINOR.PATCH>/`). The frames (`0x03`, `0x40`, `0x83`, `0xC0`, `0xC1`, `0x7F`), the JSON, the
status codes and the catalog rules are defined in [update-v1](../../docs/protocols/update-v1.md).

- Peers, the RelayHeader and direct loopback connections follow the manager listener's rules (§10) with
  `[client_update] allowed_peers` and `max_connections` (32).
- The first frame must be `0x03 UpdateHello` within `handshake_timeout_ms` (10,000); another frame is answered `0x83`
  with status 4004 and closed. A connection without a request or heartbeat for `idle_timeout_ms` (60,000) is closed
  unless a file is streaming to it.
- The catalog offers a version directory only when its manifest and every listed file check out (size and SHA-256),
  it holds no `YANKED` file and, with `require_signature` (the default), its signature file is present and names the
  release. A hello rescans when the last scan is older than `rescan_ms` (10,000; 0 = every hello); the check of an
  unchanged directory is reused (sizes and modification times of the manifest, signature and files). A missing root
  offers nothing; a root that cannot be read answers 6000.
- One `file` request at a time per connection (6001 `file_in_flight`), at most `max_downloads` (4) over all
  connections (6001 `downloads_busy`, `retry_after_ms` 5000), each connection paced to `max_bytes_per_sec`
  (4 MiB/s; 0 = unlimited). Only paths of the version's manifest are ever opened.
- Logs: `system.update: listen`, `hello`, `file.done` / `file.aborted` / `file.failed`, `catalog.skip`,
  `catalog.offered`, `catalog.root.missing`.

## 13. Quote Admin Link (K31)

With `[quote_admin] enabled = true`, the manager operation `calendar.status` asks kunlun-quote for the status of its
A-share trading calendar, and `quote.fetch_status` for how it fetches the A-share bars. The link opens with the
manager listener and connects in the background.

| Item | Value |
|---|---|
| Address | `[quote_admin] addr`, default `127.0.0.1:9130` (kunlun-quote's listener, shared with K18, K19, K22, and K30; the templates use `${KUNLUN_ORDER_HOST}:9130`, the order host) |
| Channel | `RedundantChannel<TcpTransport>`, label `quote_admin`, cumulative (forced), two slots unless configured, client role `"system  "`, server role `"quote   "` |
| Request | `[0x1A][JSON QuoteAdminQuery]` with `client` `system`, `kind` `calendar_status` or `fetch_status`, `market` `cna`; the answer is one `QuoteAdminAnswer` JSON in the reply ([internal protocols §12.12](../../docs/protocols/internal.md#1212-admin-query-0x1a)) |

```json
{"request_id":41,"client":"system","kind":"calendar_status","market":"cna"}
{"request_id":41,"result":{"market":"cna","as_of_us":1796311800000000,"enabled":true,"calendar_version":3,
 "sha256":"sha256:…","years":[…],"pending":[],"last_run":{…},"next_run_us":1796823000000000,"retry":null,
 "alerts":[],"overrides":[],"upcoming_holidays":["2027-01-01"]}}
{"request_id":42,"client":"system","kind":"fetch_status","market":"cna"}
{"request_id":42,"fetch":{"market":"cna","as_of_us":1793586300000000,"trading_day":20261102,"state":"open",
 "settings":{…},"capacity":{…},"round":null,"next_round":{…},"rounds":[…],"today":{…},"sources":[…],"symbols":[…]}}
```

- `calendar.status` (no parameters; any user, admins and managers alike) answers the `result` as kunlun-quote sent it,
  once its message rules, its limits, and its `request_id` check out. Nothing is cached, written, or audited; the
  calendar is changed only on kunlun-quote's own administration interface.
- `quote.fetch_status` (`{"market"?: "cna"}`; admins only, E2300 for a manager before kunlun-quote is asked: the
  symbols name the orders and positions of every fund) answers the `fetch` as kunlun-quote sent it, checked the same
  way. Nothing is cached, written, or audited; kunlun-quote builds it from memory and its numbers start over when it
  restarts.
- kunlun-quote's `[admin_query] clients` must list `system`, and its `[listener] allowed_peers` this host.

| Failure | Manager answer |
|---|---|
| `[quote_admin] enabled = false` | E4004, `reason` `not_available` |
| No connection (quote stopped, or not reachable yet) | E6103, `reason` `not_connected` |
| No answer within `[quote_admin] timeout_ms` (default 3,000), or the connection dropped while waiting | E6103, `no_answer` |
| Envelope status `STATUS_ERR`: a quote without admin queries, or this host outside its `[listener] allowed_peers` | E6103, `unsupported` |
| An answer with the error `unknown_kind`: a quote that does not know the query (for example `fetch_status`) | E4004, `not_available` (not retriable) |
| An unreadable answer, the answer of another request, an answer without the field of its kind (`result`, `fetch`), or an answer with another `error` (`invalid`, `disabled`, `not_allowed`, named in `message`) | E6103, `bad_answer` |

E6103 (`quote_unavailable`) is retriable and carries `retry_after_ms` = `[quote_admin] retry_after_ms` (default 2,000).
Neither operation touches the store, so both work while kunlun-data is down. `/ready` shows `quote_admin` with
`connected`; counter `system_quote_admin_queries_total{result}`. Logs: `system.quote: link.start addr=… slots=…
timeout.ms=…` at start, `system.quote: query.failed kind=calendar_status|fetch_status request_id=… reason=… err="…"`
per failure.

## 14. Risk Control (K7 `risk_baseline`, risk publications)

kunlun-system holds the managers' risk settings of every account (`risk.*` operations, [client protocol
§11.5](../../docs/protocols/client-v1.md)) and gives the account service two things over K7: the settings, in the `risk`
field of the `trading` view, and the cash and positions every risk day starts from (the baseline).

The **risk day** is the Asia/Shanghai date of the newest `scheduled` or `catch_up` publication. Such a publication
starts its day and carries no settings of an earlier day; settings are written for the current risk day, and every
risk day starts from the defaults.

### 14.1 Baseline request (`0x01`, `query_with_reply`)

```json
{"action":"risk_baseline","day":"2026-11-10","generation":41,"markets":["cna"],"modes":{"cna":"shadow"},
 "service":"kunlun-account"}
{"status":"ok","day":"2026-11-10","generation":41,"funding_generation":41,"synced_us":1762732803000000,
 "markets":["cna"],"accounts":[{"full_account":"B0010000001","fund_code":"B001",
   "cash":[{"ccy":"CNY","cash":"1200000","margin":"0"}],
   "positions":[{"market":"cna","symbol":"600519","qty":2100,"q_open":2000}],"reply_seq_hwm":30064771077}]}
{"status":"not_ready","retry_after_ms":5000}
{"status":"unavailable","retry_after_ms":5000}
```

| Step | Rule |
|---|---|
| Held day | The day kunlun-system holds covers the requested markets: the stored baseline, read nowhere |
| Wait | A new day waits until kunlun-position applied a `funding` view of generation ≥ `generation` (an `applied` or `stale` acknowledgment, or its subscription's `applied`), at most `[risk] baseline_ack_timeout_ms` (30,000); then `not_ready` |
| Read | K27 cash rows and `symbol` PnL rows of every fund, at once; positions of the cash class (`trade_class` 0) of the requested markets; `reply_seq_hwm` per account as kunlun-position answers it (the FX reply line's mark). No answer: `unavailable` |
| Store | `risk_baseline` rows (one per account; one write set up to `[risk] baseline_write_rows`, 1,000, accounts) and one `system.baseline` `risk_setting_event` row per account and currency, then the answer; the first baseline of a day stays (after a failed write set of a larger one, the next request reads again and stores the accounts still missing) |
| Added market | A request naming a market the held day lacks reads that market's positions now (each with its own `synced_us`) and adds them to the rows; the cash stays the morning's |
| Answer | Every account the position service books, with the positions of the requested markets only; `retry_after_ms` = `[risk] baseline_retry_after_ms` (5,000) |
| Refused (`{"ok":false,"error":…}`) | an invalid request, a day older than the one held, `[position_query]` or `[directory]` off |

The request is answered on a task of its own, so its wait never holds up range requests. One answer is one
ProcessReply (at most 64 MiB); 300 accounts with 10 positions each are about 150 KB.

### 14.2 Risk publications

A change of an account's settings (a `risk.*` write, or an intraday funding adjustment, §14.3) is followed, after at
most `[risk] publish_merge_ms` (1,000; changes within it go together), by a publication with `reason` `risk`: the
newest publication's `trading` view with only the `risk` of the changed accounts replaced. Only `trading` is pushed;
the `auth` and `funding` views are the newest publication's, under the new generation (the row's `base_generation`
names the publication they come from; the pushes carry none), and reach only a consumer that does not hold them yet.
No transfer gets a `published` ledger event. A risk publication is not a full one: it neither covers a publish time
nor starts a risk day.

### 14.3 Funding adjustments

After kunlun-position answered transfers of a publication made after the day's baseline (and every
`[risk] funding_check_ms`, 30,000), each account of the day gets in its settings' `funding_adj`, per currency, the
allocations applied after the baseline minus the recalls applied after it, minus the recalls published after it and
not answered yet (at once; a refused one is given back by the next check). A changed account gets a write of
kunlun-system itself (`system.funding_adj`: the next settings version, one `risk_setting_event` row per currency with
no actor and the role `system`) and a risk publication.

Counters: `system_risk_baselines_total{result}` (`stored`, `built`, `extended`, `not_ready`, `unavailable`,
`refused`), `system_risk_funding_adjustments_total{result}` (`written`, `failed`); publications with reason `risk` in
`system_directory_publications_total`. Logs: `system.risk: baseline.built|baseline.stored|baseline.extended|
baseline.not_ready|baseline.unavailable|baseline.refused …`, `system.risk: funding_adj.written|funding_adj.failed …`.

## 15. Tasks

A task asks accounts of one fund to reach, in one symbol and by a deadline, one to three goals: a quantity, a market
value, or an average cost (the manager operations `task.*`, [client protocol
§11.5](../../docs/protocols/client-v1.md#115-operations)). kunlun-system owns the tasks: it stores them through
kunlun-data, judges every assignment once a day from kunlun-position's figures, and publishes each account's tasks in
the `trading` view, from which the account service answers query kind 11 and sends Notification kind 7 ([internal
protocols §18.3](../../docs/protocols/internal.md#183-tasks-in-the-trading-view)).

Everything here needs `[tasks] enabled = true`, which needs `[store]`, `[directory]`, and `[position_query]` enabled
(a configuration error otherwise). Without it every `task.*` operation answers E4004 `not_available`, nothing is
evaluated, and no publication carries `tasks`. Keys: `evaluate_at`, `catchup_on_start`, `retry_ms`,
`publish_merge_ms`, `max_open_per_fund`, `max_accounts_per_task`, `max_per_account_view`, `show_closed_days`,
`keep_closed_days`, `markets` ([configuration §7.19](../../docs/configuration.md#719-tasks-tasks-of-the-funds)).

### 15.1 Writes

| Item | Rule |
|---|---|
| One write set | A `task.create`, `task.update`, or `task.remove` that changes something writes the whole `task` row, the whole `task_account` row of every assignment it changed, one `task_revision` row with the full content after it (`op` `create`, `update`, `remove`), and one `audit_log` row (`task.create`, `task.update`, `task.remove`, target `task:<id>`); a write that changes nothing writes nothing and keeps `rev` |
| Revision | `rev` counts from 1 and is raised by one by every revision; a write names the `rev` it is based on (E4103 otherwise). A change of the market, the symbol, the goals, or the deadline is substantive: every account still on the task starts again `in_progress` under the new revision, judged from today (the final ones are listed as `reopened`); a change of the name or the note keeps every status |
| Baseline | An account assigned (and every account when the market or the symbol changes) gets its position at that moment from kunlun-position (K27, §8) as its `baseline`; `null` when kunlun-position does not answer, which never refuses the write |
| Closed account or fund | `account.close` removes the account from every task it is on, and closing a fund removes every task of the fund, in the same write set as the close: one `task_revision` per task with `op` `system`, `reason` `account_closed` or `fund_closed`, `actor_role` `system`, no user and no `request_id`. This happens also while `[tasks] enabled = false`, so the rows stay consistent |
| Events | `task.changed` (`task_id`, `fund`, `rev`, `cause` `created`, `updated`, `removed`) to admins and the managers of the fund after every write; `cause` `evaluated` (`task_id` 0, `rev` 0, `eval_day`) once per fund after an evaluation that wrote rows |
| Publication | Every change above and every evaluation that wrote rows is followed, within `[tasks] publish_merge_ms` (1,000), by one `task` publication (§6) |

At start the load reads `task` and `task_account` (`system_state`), then pages through `system_task_revisions` for
the newest revision of every task open or closed within `keep_closed_days` (and the one before it after a substantive
change), so `changed`, `substantive`, and `prev` survive a restart; a task whose revision is not found keeps what its
`task` row tells. A closed or removed task whose `closed_us` is older than `keep_closed_days` is left out of
`task.list`.

### 15.2 The Tasks' Clock

The schedule, the evaluation day, and every "today" of the task operations (the deadline check, `judged_from`,
`days_left`, `late`) read the tasks' clock; the times the rows record (`created_us`, `at_us`, `ended_us`) are the
store's real time. With `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` naming a file, the clock reads an RFC 3339 instant
(`2026-11-12T08:00:01+08:00`) from it at every tick (200 ms); a missing or malformed file keeps the last reading, and
before the first good one the clock is the system clock. Unset, it is the system clock. `/admin/tasks` names the clock
in use (`system`, `file:<path>`). The file exists for end-to-end tests; production leaves the variable unset.

### 15.3 Daily Evaluation

| Step | Rule |
|---|---|
| Slot | Every day, weekends and holidays included, at `[tasks] evaluate_at` (`08:00`) in `[directory] timezone`; the evaluation day is the clock's date. Nothing runs while the store is not `normal` |
| Start | With `catchup_on_start` (default), a start after the day's slot evaluates the day at once (only what it has not judged); without it the day is skipped (`system.tasks: eval.skipped`). A day kunlun-system was down for is never judged afterwards: the day-open figures have moved on |
| Due | An assignment on a task that is not removed, not removed itself, `in_progress`, not judged on that day, and whose `judged_from` is before the day (the day of an assignment or of a substantive change is not judged) |
| Groups | The due assignments by (fund, market, symbol); one K27 `pnl` query of level `symbol` per group ([internal protocols §19](../../docs/protocols/internal.md#19-k27-system--position-pnl-lots-cash)), at most 16 at once, each within `[position_query] timeout_ms` + 1 s |
| Figures | The account's cash-class row at the open of the day (none: flat): quantity `q_open`, market value `q_open × prev_close`, average cost `carry_cost ÷ carry_qty` truncated, `cost_exact` when `carry_qty = q_open`; that is, the figures at the close of the day before |
| Verdict | With the goals and deadline of the assignment's status revision: every goal met → `achieved`; otherwise a day after the deadline → `missed`; otherwise `in_progress` with the judgement recorded. A final assignment is never judged again under that revision |
| Write | Per group, at most 200 assignments per write set: one `task_eval` row per assignment, its `task_account` row, the `task` row of a task whose assignments are now all final (state `closed`), and one `audit_log` row `task.evaluate` (target `task_eval:<day>`). A revision written between the read and the write makes that assignment skip the judgement; the next day judges it under the new revision |
| Run | `run_id` `<YYYY-MM-DD>#<n>` (`n` counts the runs of the day); a run that starts more than 60 s after the slot marks its rows `late` |
| Failures | A group without an answer in time, or whose write is refused, fails alone and is tried again every `retry_ms` (60,000) until it succeeds or the day ends; then it is given up (`system.tasks: eval.gave_up`, `system_task_eval_runs_total{result="abandoned"}`) |
| By hand | `POST /admin/tasks/evaluate[?day=YYYY-MM-DD]` (§11) runs the same evaluation at once for today or an earlier day, judging only what that day has not judged |

Every judgement is guarded by the store's state (`last_eval_day`), so a run repeated after a restart or by hand
writes nothing twice; `task_eval` is append-only and kunlun-system never sends a duplicate key.

`last_trading_day` (A-shares only): the deadline, or the last weekday before it that is not a holiday of kunlun-quote's
`calendar.status` (`upcoming_holidays`, read every hour over K31 with `[quote_admin] enabled`, §13); without that link
only weekends are skipped. FX tasks have none.

Logs: `system.tasks: start|eval.run|eval.group.failed|eval.gave_up|eval.skipped|calendar.read|calendar.failed|view.truncated|stop`
and `system.admin: tasks.evaluate`. Counters and gauges: `system_task_*`, `system_tasks_open` (§11), and publications
with reason `task` in `system_directory_publications_total`.

## 16. System Announcements

With `[announcements] enabled = true`, kunlun-system keeps system announcements: texts for every trading session
(through dispatch, `Notification` kind 8, [client protocol §7.13](../../docs/protocols/client-v1.md)) and every
manager-app session (`announcement` events). They are created and ended only on this host, through the loopback
administration interface (§11, `kunlun-system announce`); a caller that is not on a loopback address is refused.
`[announcements] enabled` needs `[admin_http]` enabled on a loopback `bind`, and the rules use `[directory] timezone`
(Asia/Shanghai) also while the directory is off. Neither the store nor kunlun-data is involved.

```text
shell on this host ── kunlun-system announce send … ──HTTP──► 127.0.0.1:7779 /admin/announcements
                                                                │
                                   kunlun-system: check → journal line (synced) → the set and instant pushes
                                                                │ K25 0x08 (set | flash), 0x09 acknowledgment
                                                                ▼
                                   kunlun-dispatch: holds the set; new items and ends to every session; the set again at every login
                                                                ▼
                                   gateway (unchanged) ──► clients: Notification kind 8 (JSON)
                                   kunlun-system ──0xB1──► manager-app: `announcement` events; `announcement.list`
```

### 16.1 Semantics

| Kind | Rule (`schedule`) | Window | Who gets it |
|---|---|---|---|
| Instant | `once` without `minutes` (or `minutes = 0`) and without `until_us` | none: sent once at `start` (now, or a later time) | The sessions online at that moment; never again |
| Lasting | `once` with `minutes` (at most 10,080, seven days) or `until_us` | `[start, end)` | The sessions online when it opens, and every session that logs in while it lasts |
| Daily | `daily` with `at` (`HH:MM`), `minutes` (at most 1,440; 0: an instant one every day), `from` (default today), `to` (default `from` + 365 days, at most 366 days after `from`), `days` (`all`, `weekdays`) | every date taken: `[date at, date at + minutes)`, named by `occ` = the date | As above, per date |

| State | Meaning |
|---|---|
| `scheduled` | Its start (or next date) is still ahead |
| `active` | In its window now |
| `ended` | Ended early by an operator (`end`) or by a start of kunlun-system (`until_restart`, reason `restart`) |
| `expired` | Its last window is over, or an instant one was sent |

- **Revisions.** An announcement has `rev` 1 at creation; an end raises it by one. Its content never changes.
- **Tombstones.** An announcement ended inside a window stays in the set with `state: "ended"` (one `rev` higher)
  until the original end of that window, so a client that missed the end (disconnected, or dispatch restarted) learns
  it at its next login. One ended before its window has none. A daily one ended stops every later date.
- **Restarts.** At start, every announcement with `until_restart` that is still scheduled or active is ended (one
  `restart_end` journal line), so a maintenance notice sent before a planned restart ends when kunlun-system is back.
  Instant announcements whose start passed while kunlun-system was down are not sent afterwards; lasting ones still
  in their window go out with the first set.
- **Clients** key what they hold by `(id, occ)`: the same `rev` again is a repeat, a higher one replaces it, an
  `ended` they do not hold is ignored.

### 16.2 Codes

A code is a `u16` whose thousands digit is its category, shown `A` and four digits (`kunlun_common::announce::catalog`,
`GET /admin/announcements/catalog`):

| Code | Slug | Category | Severity | Parameters | zh-CN | en |
|---|---|---|---|---|---|---|
| A1001 | `maintenance_upgrade` | maintenance | warning | `minutes` (int) | 系统维护升级中，预计 {minutes} 分钟后恢复。 | System maintenance and upgrade in progress; expected back in about {minutes} minutes. |
| A1002 | `maintenance_restart` | maintenance | warning | `at` (time), `minutes` (int) | 系统将于 {at} 重新启动，约 {minutes} 分钟内无法连接。 | The system will restart at {at} and be unavailable for about {minutes} minutes. |
| A1003 | `maintenance_scheduled` | maintenance | warning | `start` (time), `end` (time) | 系统将于 {start} 至 {end} 进行维护，期间无法交易。 | Scheduled maintenance from {start} to {end}; trading is unavailable during this time. |
| A1004 | `maintenance_done` | maintenance | info | — | 系统维护已完成，服务已恢复。 | Maintenance is complete; services are back. |
| A1005 | `maintenance_extended` | maintenance | warning | `until` (time) | 系统维护时间延长，预计 {until} 恢复。 | Maintenance is taking longer than planned; expected back at {until}. |
| A2001 | `service_degraded` | service | warning | `service` (service) | {service}暂时不稳定，正在处理。 | {service} is temporarily unstable; we are working on it. |
| A2002 | `service_recovered` | service | info | `service` (service) | {service}已恢复正常。 | {service} is back to normal. |
| A3001 | `market_data_delayed` | market | warning | `market` (market) | {market}行情数据延迟，价格可能不是最新。 | {market} market data is delayed; prices may not be current. |
| A3002 | `market_data_recovered` | market | info | `market` (market) | {market}行情数据已恢复。 | {market} market data has recovered. |
| A3003 | `market_holiday` | market | info | `market` (market), `date` (date) | {market}于 {date} 休市。 | {market} is closed on {date}. |
| A4001 | `risk_policy_changed` | trading | info | — | 风控规则已调整，请查看计划页。 | Risk rules have changed; see the Plan tab. |
| A5001 | `app_release_available` | release | info | `version` (version) | 交易程序新版本 {version} 已发布，下次启动时会提示更新。 | Trading App {version} is available; you will be offered the update at the next start. |
| A9000 | `custom` | general | info | — | (the operator's text) | (the operator's text) |

- Parameter values are strings of at most 64 characters: `int` digits; `time` a local `HH:MM` or an RFC 3339 instant
  (shown `16:00` on the announcement's start day, `11-19 16:00` on another day); `date` `YYYY-MM-DD` (shown `11月19日` /
  `Nov 19`); `version` `MAJOR.MINOR.PATCH`; `service` `quote`, `dispatch`, `account`, `position`, `system` (shown
  行情服务 / Market data service, 分发服务, 账户服务, 仓位服务, 系统服务); `market` `cna`, `fx` (A股 / China A-shares,
  外汇 / FX).
- The texts are rendered once, at creation; `--text-zh` / `--text-en` take the place of a language; `custom` needs at
  least one of them.
- Every text: at most `[announcements] max_text_chars` (300) characters and `max_text_lines` (3) lines, no control
  character but the line break; zh-CN only ASCII and GB2312 characters (the trading App's font; a refusal names up to
  ten characters outside it), en only printable ASCII.
- `announce end --category maintenance` ends A1001–A1005 that are active.

### 16.3 Administration Endpoints

`POST /admin/announcements`:

```json
{ "code": "maintenance_upgrade", "params": { "minutes": "5" }, "texts": { "zh-CN": null, "en": null },
  "severity": null, "audience": "all",
  "schedule": { "kind": "once", "start_us": null, "start_local": null, "minutes": 5, "until_us": null },
  "until_restart": true, "operator": "ops", "request_id": "maint-20261118T0800", "wait_ms": 3000 }
```

| Member | Rule |
|---|---|
| `code` | Slug, number (`1001`) or code text (`A1001`) of §16.2 |
| `params` | The code's parameters, every one, nothing else |
| `texts` | Texts in place of the code's (`zh-CN`, `en`); blank ones do not count |
| `severity` | `info`, `warning`, `critical`; absent for the code's |
| `audience` | `clients` (every trading session, DMA included), `managers`, `all`; absent for `[announcements] default_audience` (`all`) |
| `schedule` | `{"kind":"once","start_us"?,"start_local"?,"minutes"?,"until_us"?}` (`start_local` `HH:MM`: its next occurrence, today when still ahead, else tomorrow; a start more than a minute in the past is refused for an instant one) or `{"kind":"daily","at","minutes"?,"from"?,"to"?,"days"?}` (§16.1); `trading_days` is not supported |
| `until_restart` | End at the next start of kunlun-system |
| `operator` | Recorded as `host:<operator>` (at most 48 characters; `host:unknown` when blank) |
| `request_id` | 1–36 letters, digits, `-`, `_`; absent for a new ULID. Repeated within 15 minutes (also after a restart: the journal keeps the answer) it answers the original result with `"replayed": true` |
| `wait_ms` | Longest wait for dispatch's acknowledgment, at most `[announcements] ack_wait_ms` (3000); absent for that |

The answer (`{"result": …}`) is the announcement (`AnnouncementView`: `id`, `rev`, `state`, `flash`, `code`, `slug`,
`category`, `severity`, `audience`, `params`, `texts`, `schedule` as stored, `window` — the window now, else the next,
else the last, with `start_us`, `end_us`, `occ` — `until_restart`, `created_us`, `created_by`, `ended_us`,
`end_reason`, `ended_by`) and, once it was pushed, `delivered`:

```json
"delivered": { "boot": "9f2c1a7e5b3d4c11", "set_rev": 42,
               "dispatch": [ { "service": "kunlun-dispatch", "sessions": 37, "acked_ms": 4 } ],
               "managers": 2, "waited_ms": 4 }
```

`flash_seq` takes the place of `set_rev` for an instant one; `dispatch` is empty when no dispatch acknowledged within
the wait; a scheduled announcement has no `delivered`.

`POST /admin/announcements/{id}/end` takes `{"reason"?, "operator"?, "request_id"?, "wait_ms"?}` (an empty body is
fine) and answers the same way (`state: "ended"`, the tombstone's `delivered`).

| Case | Status, error |
|---|---|
| The caller is not on a loopback address | 403, E2300 `not_loopback` |
| `[announcements]` disabled | 404, E4004 `not_available` |
| A body that is not the expected JSON, or over 64 KiB | 400, E4005 |
| An unknown code; a parameter missing, unknown or malformed; a text missing, too long, with too many lines, with a control character, outside GB2312, not ASCII; a schedule the rules refuse; severity or audience unknown, `request_id` or operator malformed | 409, E4005 `unknown_code`, `missing_param`, `unknown_param`, `bad_param`, `text_missing`, `text_too_long`, `text_too_many_lines`, `text_control_char`, `text_outside_gb2312`, `text_not_ascii`, `bad_schedule`, `bad_field` |
| `max_active` (20) announcements scheduled or active | 409, E4005 `too_many_active` |
| `max_per_hour` (30) creations within the hour, or `max_flash_per_sec` (1) instant creations within the second | 503, E6001 `rate_limited` with `retry_after_ms` |
| Ending an announcement that ended or is over | 409, E4005 `already_ended` |
| No such announcement | 404, E9002 |
| The journal cannot be used or written | 500, E9204 `journal` |

These JSON forms only ever gain optional members, so a newer `kunlun-system announce` works against an older
kunlun-system that has the endpoints; one without them answers 404.

### 16.4 Journal

`[announcements] journal` (default `{[system] data_dir}/announcements.jsonl`, mode 0600 on Unix), one JSON line per
change with a CRC-32 like the emergency journal (§9.3):

```text
{"kind":"create","v":1,"id":17,"rev":1,"ts_us":…,"operator":"host:ops","peer_ip":"127.0.0.1","request_id":"…","spec":{"code":1001,"slug":"maintenance_upgrade","category":"maintenance","severity":"warning","audience":"all","params":{"minutes":"5"},"texts":{…},"schedule":{"kind":"once","start_us":…,"end_us":…},"until_restart":true},"reply":{…},"crc32":"5f1a09c2"}
{"kind":"end","v":1,"id":17,"rev":2,"ts_us":…,"operator":"host:ops","peer_ip":"127.0.0.1","request_id":"…","reason":"maintenance finished","reply":{…},"crc32":"…"}
{"kind":"restart_end","v":1,"ids":[18],"ts_us":…,"crc32":"…"}
```

- A line is synced before anything is pushed or answered; a write that fails leaves nothing and answers E9204.
- `id` is one above the highest in the journal.
- At start, announcements ended or over for more than `keep_days` (30) are left out (temporary file, sync, rename);
  the newest one always stays.

### 16.5 K25: kunlun-system ↔ kunlun-dispatch

Dispatch subscribes on its directory connection (`[directory] system_addr`) with `0x03`:

```json
{"action":"subscribe_announcements","service":"kunlun-dispatch"}
```

answered `{"ok":true,"boot":"9f2c1a7e5b3d4c11","set_rev":42}`, then the whole set is pushed at once. Without
`[announcements] enabled`, or while the journal cannot be used, the answer is `{"ok":false,"error":"…"}`; an older
kunlun-system answers `subscribe channel does not support action`; dispatch asks again after
`resubscribe_refused_ms` (300,000) or at its next reconnect.

Pushes (`0x08`, system → dispatch):

```json
{"type":"set","boot":"9f2c1a7e5b3d4c11","set_rev":42,"now_ms":1794990000123,"items":[ AnnouncementWire, … ]}
{"type":"flash","boot":"9f2c1a7e5b3d4c11","flash_seq":7,"now_ms":1794990000456,"item": AnnouncementWire }
```

- `items`: every lasting announcement in its window for clients (`audience` `clients` or `all`) and every tombstone
  before its end, by start; an item is the client wire JSON (`Notification` kind 8 text, client protocol §7.13).
- `boot` is drawn at every start (16 lowercase hex digits); `set_rev` and `flash_seq` count from 1 within it. A
  receiver takes a set of a new `boot`, and within one `boot` only a higher `set_rev`.
- The set is computed every 200 ms and right after a creation or an end; a change pushes it to every subscriber with
  the next `set_rev`. A subscriber that has not acknowledged the current set within `ack_wait_ms` gets it again, at
  most three more times. Instant pushes are not repeated.

Acknowledgments (`0x09`, dispatch → system; only that the push arrived):

```json
{"type":"set","boot":"9f2c1a7e5b3d4c11","set_rev":42,"service":"kunlun-dispatch","sessions":37,"new_items":1,"ended_items":0}
{"type":"flash","boot":"9f2c1a7e5b3d4c11","flash_seq":7,"service":"kunlun-dispatch","sessions":37}
```

`sessions` is the number of sessions the push's new items and ends were queued for; an outdated set is acknowledged
with zeros. Acknowledgments of another `boot` are ignored. What dispatch does with a set is in
[internal protocols §18.4](../../docs/protocols/internal.md).

Manager-app sessions get an `announcement` event (client protocol §11.6) when an announcement for managers
(`managers` or `all`) opens its window, is sent as an instant one, or ends early; `announcement.list` (any user, read
only) answers the announcements kept, newest first.

### 16.6 Command Line

```text
kunlun-system announce send   --code <slug|number> [--param k=v]... [--text-zh <text>] [--text-en <text>]
                              [--severity info|warning|critical] [--audience clients|managers|all]
                              [--minutes <n> | --until <RFC3339>] [--start <RFC3339|HH:MM>]
                              [--daily HH:MM [--from YYYY-MM-DD] [--to YYYY-MM-DD] [--days all|weekdays]]
                              [--until-restart] [--operator <name>] [--request-id <id>] [--wait <seconds>] [--admin <addr>]
kunlun-system announce list   [--all] [--admin <addr>]
kunlun-system announce show   <id> [--admin <addr>]
kunlun-system announce end    <id> | --code <slug> | --category <category> [--reason <text>] [--operator <name>] [--request-id <id>] [--admin <addr>]
kunlun-system announce catalog [--admin <addr>]
```

- `--admin` defaults to `127.0.0.1:7779`; `--operator` to the `USER` or `USERNAME` environment variable; `--wait` to
  3 seconds. Without `--minutes` and `--until`, `send` is instant.
- `end --code` and `end --category` list the active announcements and end each one that matches (a scheduled one is
  left alone); none matching is a success. With `--request-id`, each end gets `<id>-<number>`.
- Every command prints the JSON answer. Exit codes: 0 done (for `send`: acknowledged by a dispatch, or not for
  clients, or only scheduled, or the original answer of a repeated request); 1 refused (also a kunlun-system without
  the endpoints, which answers 404); 2 usage or connection error; 3 created, but no dispatch acknowledged it within
  `--wait`.

```bash
# Maintenance before a restart of kunlun-system (ends when it starts again)
target/release/kunlun-system announce send --code maintenance_upgrade --param minutes=5 --minutes 5 --until-restart
# After the restart
target/release/kunlun-system announce end --category maintenance
target/release/kunlun-system announce send --code maintenance_done --minutes 10 --audience all
# Free text in both languages for two hours, trading sessions only
target/release/kunlun-system announce send --code custom --severity warning --audience clients --minutes 120 \
    --text-zh "今日 14:00 起 A 股行情可能延迟，请以交易所为准。" --text-en "A-share prices may be delayed from 14:00 today."
# Every weekday at 14:50 for ten minutes
target/release/kunlun-system announce send --code custom --daily 14:50 --minutes 10 --days weekdays --text-zh "距收盘还有 10 分钟。"
```

A journal with a damaged line before its last one leaves announcements unavailable (E9204 `journal`, refused
subscriptions, `/ready` `announcements.state` `journal_corrupt`) until an operator moves the file away and restarts
kunlun-system; the rest of the service runs on.

Logs: `system.announce: open|created|ended|restart_end|refused|window.open|window.close|tombstone|tombstone.expired|flash|push.failed|repush|ack|subscribe|subscriber.removed|journal.*`
(creations and ends at `warn`). Counters and gauges: `system_announcement*` (§11).
