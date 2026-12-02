# kunlun-manager-client

Rust SDK of the Kunlun manager protocol: what Kunlun Manager (`kunlun-manager-app`) and
`kunlun-cli manager` use to talk to kunlun-system.

```text
manager-app --TLS :8888 (or a backup port), first frame 0x02--> kunlun-gateway --relay header + bytes--> kunlun-system K24 :7778
tools on the proxy host ----------------------- plain TCP (loopback only) ------------------------> kunlun-system K24 :7778
```

## Disclaimer

Kunlun is a simulated trading system for learning, research and simulation: funds, fund banks,
transfers and trades exist only inside it, and it connects to no real broker or exchange. Nothing it
returns is investment advice, and the figures may be delayed, wrong or incomplete. The SDK is
provided "as is" under the MIT License; it must not be used to manage other people's money or to run
a regulated business. Kunlun is not affiliated with any exchange, data provider or financial
institution. The full text is in [DISCLAIMER.md](../../../DISCLAIMER.md).

## Install

The SDK is not published on crates.io. Use it as a git dependency on a release tag of this repository
(`v0.1.0` is the first; pick the newest from the repository's releases):

```toml
[dependencies]
kunlun-manager-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0" }
tokio = { version = "1", features = ["macros", "rt-multi-thread"] }
```

- Minimum supported Rust version: **1.94**.
- Cargo finds the crate inside the repository by its name and resolves its dependencies (the trading SDK
  `kunlun-client` and `kunlun-common`) from the kunlun workspace; nothing else needs to be installed.

## Connecting

```rust
use kunlun_manager_client::{ Endpoint, ManagerClient, TrustAnchor };

let endpoint = Endpoint::Gateway {
    addr: "gw.example.com:8888".into(),
    trust: TrustAnchor::CaPemFile("ca.pem".into()),
    backup_ports: vec![8889, 8890],
};
let (client, mut events) = ManagerClient::builder(endpoint, "mgr01", password).connect().await?;
```

- The gateway certificate is verified exactly as the trading SDK does (`TrustAnchor`: a CA file,
  CA bytes, or `InsecureDev` for local development); the host of the address is the TLS name.
- `backup_ports` names the gateway's backup ports on the host of the address (an empty list for
  none; at most 4, none of them 0). They are reached exactly as the trading SDK reaches them (see
  "Backup ports" in `sdk/client/rust/README.md`): every dial, the first login's included, tries the
  address and then each backup port while they cannot be connected to (refused, unreachable, timed
  out, closed during the TLS handshake); an unresolvable host or an unverifiable certificate ends
  the dial at once; a login that was answered or cut off never moves on to another port. One
  reconnect attempt covers every port, and the next one starts at the port of the last accepted
  login (resume token included). `Endpoint::addr()` stays the primary address whichever port a
  session is on, so it keeps naming the server (for example in the manager-app's retry queue key);
  the log line `manager.client: session.start` names the address of the session with `addr=`, and
  `ManagerClient::connected_addr()` returns it. Configuration layers read their setting with
  `parse_backup_ports` (re-exported from `kunlun_client`, as are `DEFAULT_BACKUP_PORTS` and
  `MAX_BACKUP_PORTS`).
- `Endpoint::Direct` connects to kunlun-system's manager listener over plain TCP; kunlun-system
  accepts it from a loopback address only.
- The password is used for the first login only. After a lost connection the client reconnects
  (0.5 s doubling to 30 s, ±20 %) and logs in with the session's resume token. When kunlun-system
  refuses the token (expired, revoked, restarted), `ManagerEvent::LoginRequired` asks for the
  password: call `client.relogin(username, password)`.
- Heartbeats go out every 15 s of silence; kunlun-system closes a connection idle for 60 s.

## Calls

- `client.request(call)` sends a `kunlun_common::manager::Call` and returns the `result` JSON;
  `client.call::<T>(op)` decodes it; typed helpers cover the common operations
  (`fund_create`, `account_list`, `audit_list`, `store_status`, `risk_get`, `risk_set_limit`,
  `calendar_status`, `task_list`, `task_get`, `task_create`, `task_update`, `task_remove`, …).
  `task_history` returns a `TaskHistoryPage` (revisions or daily judgements, as its `kind`
  asks); `task_revisions` and `task_evals` ask for one of them.
- `instrument_days` and `instrument_list` read the daily A-share instrument master (商品档)
  through kunlun-system and kunlun-data: the stored days with the newest day's state, and one
  page of a day's instruments (prices as decimal strings). Page on with `cursor` = `next_cursor`
  and `rev` = the first page's `rev`; a page answered `result: changed` means a new revision was
  published meanwhile, so start again from the first page. Without a readable master the calls
  fail with E4004 `not_available`.
- `quote_fetch_status` (admins only; `QuoteFetchParams::default()` is the A-share market) reads
  how kunlun-quote fetches the bars (行情订阅): the schedule settings, capacity and load, the
  running and the finished rounds, the day's counts, the sources, and every symbol with its tier
  and subscribers, as kunlun-quote answers it from memory over K31. A kunlun-system or
  kunlun-quote without the query answers E4004 `not_available`; E6103 while kunlun-quote does not
  answer.
- A read is sent once. A write gets a JSON `request_id` (the idempotency key) and goes through
  the retry queue.

## Retry queue

A write answered with a code the error catalog marks retriable (E6100 `store_unavailable` while
kunlun-data is down or starting, E6102, …), or whose answer was lost, is sent again with the same
`request_id` and parameters, on the current session only:

| | |
|---|---|
| Wait before retry n | `max(retry_after_ms, min(1 s × 2^(n−1), 15 s) × (1 ± 0.2))` |
| Time limit | 10 minutes from the first submission, then `timed_out` |
| Queue size | 20 writes waiting at once; a new write beyond that fails at once (`QueueFull`: system paused, try later) |
| Overrides | `KUNLUN_MANAGER_RETRY_MAX_MS`, `KUNLUN_MANAGER_RETRY_CAP_MS`, `KUNLUN_MANAGER_RETRY_QUEUE` |

Entry states: `retrying` (can be stopped), `in_doubt` (may be committed; cannot be stopped),
`done` and `failed` (leave the queue), `timed_out` (kept; resubmit with a new id or discard).

- `client.subscribe_queue()` / `client.queue_snapshot()`: the queue as `QueueSnapshot`;
  `ManagerEvent::Queue` announces every change (a `done` change carries the result).
- `client.stop_retry(id)`, `client.resubmit(id)`, `client.discard(id)`.
- `QueueSnapshot::to_json()` / `from_json()` and `client.restore_queue(&snapshot)`: the
  manager-app keeps the queue between runs; restored entries younger than the time limit resume,
  older ones are only shown. A call whose parameters hold a password is kept without them: it can
  be shown and discarded, not resent.

## Events

`ManagerEvent` (serializable, tagged by `kind`): `logged_in`, `disconnected`, `reconnecting`,
`login_required`, `closed`, `server` (kunlun-system's `store.mode`, `transfer.state`,
`session.revoked`, …), `queue`. A desktop shell can forward them to its window unchanged.

## Tests

`cargo test -p kunlun-manager-client` runs the queue state machine, the protocol against the
scripted listener of the `testkit` feature, and an integration test with kunlun-system and
kunlun-data in the test process, through an in-process gateway over TLS.
