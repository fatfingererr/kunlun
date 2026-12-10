# Deployment

This document describes the kunlun deployment model and planning considerations. For step-by-step installation, systemd units, and checklists, see
[`deploy/README.md`](../deploy/README.md). For local development and three-host simulation, see [development.md](development.md) and
[`deploy/compose/README.md`](../deploy/compose/README.md).

## 1. Deployment Options

| Method | Use | Entry Point |
|---|---|---|
| Three hosts + systemd | Production | [`deploy/README.md`](../deploy/README.md), `deploy/systemd/*.service` |
| Docker Compose three-host simulation | Validate cross-host configuration and firewall isolation; kunlun-data and kunlun-quote use SQLite in volumes unless `KUNLUN_COMPOSE_DB_BACKEND=mysql` / `KUNLUN_COMPOSE_QUOTE_DB_BACKEND=mysql`; kunlun-quote reads recorded bars from files and keeps its trading calendar without crawling | `docker-compose.dev.yml`, `deploy/compose/` |
| Single host, all loopback | Development and testing | `scripts/dev/start-all.*`, `configs/dev/` |
| Manager-app on manager workstations | Windows installer or portable zip of the desktop manager App, connecting through the gateway | `scripts/dev/pack-manager.ps1` (§7.9) |

## 2. Host and Service Layout

| Host | Services | Example Address | Description |
|---|---|---|---|
| Gateway host | `kunlun-gateway` | `192.0.2.10` | Internet-facing TLS termination, connection protection, and forwarding; serves client market data (subscriptions held in memory per connection, nothing persisted; §2.6) |
| Middle Office host | `kunlun-system`, `kunlun-data`, `kunlun-position`, `kunlun-account`, `kunlun-dispatch`, `kunlun-reply` | `198.51.100.20` | Business core; same-host services communicate only over loopback. kunlun-data is the only service that connects to the shared `kunlun` database (§2.2) and answers the gateway's bar pages; kunlun-position reads reply's FIX log, so it runs with reply in the same working directory (§2.4). kunlun-system serves the manager-app (K24 on 7778, relayed by the gateway) and keeps its domain in `kunlun_system` through kunlun-data (§2.8), and serves the trading App's update releases (K29 on 7780, relayed by the gateway; §2.9) |
| Trading Platform host | `kunlun-quote`, `kunlun-order` | `203.0.113.30` | Market data (A-share 5-minute bars from the K-line sources, its own database `kunlun_quote`; §2.5); simulated matching on those bars and FIX execution-report generation |

- Target scale: up to 300 clients. dispatch, account, reply, data, and position are single instances. account shards by full_account
  (`[shards] count`), while dispatch report ingress partitions lanes by full_account (`[reply_ingress] lanes`).
- The Middle Office host is the report fan-out point. While dispatch is unavailable, neither clients nor account receive reports;
  buffering comes from reply's outbox (`outbox_high_water_bytes`) and order's journal.

### 2.1 Per-host `.env`

Peer addresses and client secrets are not part of the shipped configs. The configs reference them as
`${NAME}` / `${NAME:-127.0.0.1}`, and every host keeps its own values in `/opt/kunlun/.env` (the working
directory of the services; template `.env.example`, shipped in the release package). The systemd units load
the file with `EnvironmentFile=-/opt/kunlun/.env`; values set in the process environment take precedence.
Syntax, precedence and the full variable list: [configuration.md §1.8](configuration.md#18-environment-variables-and-env).

| Host | Variables | Purpose |
|---|---|---|
| Gateway host (gateway) | `KUNLUN_PROXY_HOST=<B>`; `KUNLUN_ORDER_HOST=<C>`; `KUNLUN_GATEWAY_HOST=<A>` | gateway `[dispatch] addr`, `[bars] data_addr` and `[manager] system_addr`; `[market] quote_addr`; extra SAN of the dev certificate (only used in development mode) |
| Gateway host | `KUNLUN_TLS_CERT`, `KUNLUN_TLS_KEY` | gateway `[tls] cert_path` / `key_path`: the fixed server certificate and key (§7) |
| Middle Office host (system, data, position, account, dispatch, reply) | `KUNLUN_GATEWAY_HOST=<A>`, `KUNLUN_ORDER_HOST=<C>` | dispatch `[relay] allowed_peers`, data `[ingest] allowed_peers`, system `[manager] allowed_peers`; account `routes.toml` endpoint and `[calendar] quote_addr`, system `[order_heartbeat] addr` and `[quote_admin] addr`, reply `[intake] allowed_peers`, position `[quote] addr` |
| Middle Office host | `KUNLUN_CLORDID_KEY` | account `[clordid] key`: master key of the server-assigned ClOrdIDs (required, no default; §2.3) |
| Middle Office host | `KUNLUN_DB_BACKEND`, `KUNLUN_DB_HOST`, `KUNLUN_DB_PORT`, `KUNLUN_DB_NAME`, `KUNLUN_DB_USER`, `KUNLUN_DB_PASSWORD`, `KUNLUN_DB_SSL_MODE`, `KUNLUN_DB_SQLITE_PATH` | data `[database]` (§2.2). `KUNLUN_DB_PASSWORD` is required, even for SQLite; generate it with `kunlun-secret db-password` |
| Middle Office host | `KUNLUN_SYSTEM_DB_BACKEND`, `KUNLUN_SYSTEM_DB_HOST`, `KUNLUN_SYSTEM_DB_PORT`, `KUNLUN_SYSTEM_DB_NAME`, `KUNLUN_SYSTEM_DB_USER`, `KUNLUN_SYSTEM_DB_PASSWORD`, `KUNLUN_SYSTEM_DB_SSL_MODE`, `KUNLUN_SYSTEM_DB_SQLITE_PATH`, `KUNLUN_SYSTEM_DB_BUFFER_PATH` | data `[system_store.database]` and `[system_store] buffer_path`: kunlun-system's database `kunlun_system` (§2.8). Read only by kunlun-data; the backend defaults to `sqlite`, and the password is needed only with `mysql` |
| Middle Office host | `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` | system `[bootstrap] admin_password_hash`: argon2id hash of the first manager-app admin (§2.8); empty creates none |
| Trading Platform host (quote, order) | `KUNLUN_PROXY_HOST=<B>`, `KUNLUN_GATEWAY_HOST=<A>` | order `[report] reply_addr` and `[order] allowed_peers` (account and kunlun-system on the Middle Office host), quote `[listener] allowed_peers` (position and account on the Middle Office host, the gateway on the Gateway host) |
| Trading Platform host | `KUNLUN_QUOTE_DB_BACKEND`, `KUNLUN_QUOTE_DB_HOST`, `KUNLUN_QUOTE_DB_PORT`, `KUNLUN_QUOTE_DB_NAME`, `KUNLUN_QUOTE_DB_USER`, `KUNLUN_QUOTE_DB_PASSWORD`, `KUNLUN_QUOTE_DB_SSL_MODE`, `KUNLUN_QUOTE_DB_SQLITE_PATH`, `KUNLUN_QUOTE_DB_BUFFER_PATH` | quote `[database]` and `[database.buffer]` (§2.5). The backend defaults to `sqlite`; `KUNLUN_QUOTE_DB_PASSWORD` is required only with `mysql` |

`<A>`, `<B>`, `<C>` are the addresses of the Gateway host, the Middle Office host and the Trading Platform host as seen from the host that sets the variable (for the example
in the table above: `192.0.2.10`, `198.51.100.20`, `203.0.113.30`); every host that uses a variable sets it. Generate the password hashes on a trusted machine with
`kunlun-secret hash-password`, and wrap them in single quotes. Keep `.env` at mode `0640`, owner
`root`, group `kunlun`; it never goes into version control or into a container image (`.gitignore` and
`.dockerignore` exclude it).

When a required variable is missing, account, dispatch, and data refuse to start and name every missing variable
together with the config file that references it; kunlun-quote refuses `backend = "mysql"` without
`KUNLUN_QUOTE_DB_PASSWORD` (exit code 2). account also refuses a `KUNLUN_CLORDID_KEY` that is not 64 hex
characters (exit code 2).

### 2.2 Database (kunlun-data)

kunlun-data runs on the Middle Office host, normally started by the system launcher before account. It is the only service with
credentials for the shared `kunlun` database; the other services send it log events and audit records over K11 and
never connect to it. kunlun-quote keeps its market data in a database of its own (§2.5). The backend is chosen at run
time with `KUNLUN_DB_BACKEND`:

| Backend | Use | Settings |
|---|---|---|
| `mysql` (default) | Shared or production database: MySQL 8.4 on another host | `KUNLUN_DB_HOST`, `KUNLUN_DB_PORT`, `KUNLUN_DB_NAME`, `KUNLUN_DB_USER`, `KUNLUN_DB_PASSWORD`; `KUNLUN_DB_SSL_MODE=required` (the server should set `require_secure_transport=ON`) |
| `sqlite` | Single host, development, the Compose simulation | `KUNLUN_DB_SQLITE_PATH` (default `./data/data/kunlun.sqlite3` under the working directory); created on first start |

- Check the connection before going live: `kunlun-data db-check --config /opt/kunlun/configs/data/data.toml` prints
  the server version, character set, time zone (`+00:00` expected), `require_secure_transport`, the TLS cipher, and the
  migration status, and exits with 0 when the service can run against the database.
- An unreachable database does not stop kunlun-data: `/ready` on `127.0.0.1:9111` answers 503 with the reason, the
  connection is retried, and batches go to the spool under `data/data/spool/` (capped by `[spool] max_bytes`, 1 GiB by
  default) until the database is back. Only migration problems stop it (exit code 6).
- Grant the service account DML and DDL rights on its database so that it applies migrations at startup; for an account
  without DDL rights, apply the migrations separately and set `[database] run_migrations = false`.
- A MySQL 8.4 test server (Docker Compose, TLS only, UTC, loopback bind) is described in
  [`deploy/mysql/README.md`](../deploy/mysql/README.md); it also creates kunlun-quote's database (§2.5).
- **Bar pages.** kunlun-data answers the gateway's bar pages (K23) from kunlun-quote's table
  `kunlun_quote.quote_cna_bar`, read-only through its own connection: `[bars] source = "mysql_cross_db"` needs both
  services on the same MySQL instance, kunlun-data on the `mysql` backend, and `GRANT SELECT ON kunlun_quote.* TO
  'kunlun'@'%'`. It checks kunlun-quote's schema version (`_quote_migrations`) before reading. Otherwise every page is
  answered `unavailable` and `/ready` shows the reason under `bars` (readiness itself is not affected); `sqlite_file`
  serves a single host where kunlun-data can open kunlun-quote's SQLite file, and `none` turns bar pages off.

#### Listener for other hosts

The templates bind K11 to `0.0.0.0:9110` with `allowed_peers = ["127.0.0.1", "<A>"]`: the Middle Office host's services send over
loopback and the gateway on the Gateway host asks for bar pages (K23). Open 9110 on the Middle Office host to the Gateway host only (§3). To accept log
senders on the Gateway host and the Trading Platform host as well, add `<C>` to `allowed_peers`, point each sender's `[data_log] addr` at `<B>:9110`
with `[redundant_channel.overrides.data_log] slot_count = 2`, and open 9110 to the Trading Platform host too. gateway and order do not run a
reporter, so this only prepares the listener
([configuration.md §8.2](configuration.md#82-three-host-deployment-example)).

### 2.3 ClOrdID master key

account assigns the ClOrdID (FIX Tag 11) of every new order, cancel, and replace; clients never choose one. The
token is a keyed format-preserving permutation of the order or request ID, salted with the trading day, so it is
unique within the trading day and can be neither predicted nor decoded without the key
([client-v1 §3.2](protocols/client-v1.md#32-server-assigned-clordid)). The key is `KUNLUN_CLORDID_KEY`, read by
account `[clordid] key` ([configuration.md §4.12](configuration.md#412-clordid-clordid-master-key)).

- **Generate** it on a trusted machine: `kunlun-secret clordid-key` prints 64 lowercase hex characters (32 bytes from
  the operating system's CSPRNG); `kunlun-secret env-example --fill` puts a fresh one into a generated `.env`.
- **Place** it only in `/opt/kunlun/.env` on the Middle Office host, where kunlun-system launches kunlun-account (or where the
  `kunlun-account` unit runs). The Gateway host and the Trading Platform host do not need it. It has no default and is never logged.
- **Same value** on every account instance that serves the same accounts: two keys produce two permutations whose
  outputs could collide.
- **Rotate only between trading days**: the key must not change within a trading day. Stop account before its
  service trading day (`[account] trading_day_market`) rolls over, set the new key, and start account after the
  rollover. ClOrdIDs already issued stay valid: account stores them in its WAL and never regenerates them.
- **Back it up** with the other secrets of the Middle Office host. A lost key can be replaced safely only from the next trading day.
- **Docker Compose**: `docker-compose.dev.yml` passes the repository `.env` to `kunlun-b` through `env_file`, so
  `KUNLUN_CLORDID_KEY` must be in that file; without it account exits at startup and orders are rejected with `6003`
  ([`deploy/compose/README.md`](../deploy/compose/README.md#start-and-stop)).

### 2.4 Positions and PnL (kunlun-position)

kunlun-position runs on the Middle Office host, started by the launcher after data and before account (`[launcher.position]`). It
needs no secrets and no `.env` variable: every link is loopback.

- **Same working directory as reply.** It reads reply's FIX log at `[reconcile] fix_log_dir` (`./logs`, reply's
  `logs_dir`) to recover reports whose copy it missed. Both the launcher and the systemd units use `/opt/kunlun`;
  if they ever differ, set an absolute `fix_log_dir`. Keep reply's `[fix_log]` enabled.
- **Never in the order path.** reply copies each report to it within `[position_link] send_deadline_ms` behind a
  circuit breaker; while position is stopped or slow, orders and reports flow as before, and position catches up
  from the FIX log at its next start or pass.
- **Recovery before readiness.** At startup it loads its snapshot, replays its WAL, rolls the markets whose day
  moved, and reads the FIX log; only then does it bind 9120 (the launcher's probe), so a long outage makes its start
  slower. A first start in an empty `data_dir` starts every account flat and reads only today's FIX log.
- **Database.** It sends positions and PnL to kunlun-data (`[data_export]`); while data is down it keeps computing,
  keeps its daily WAL directories until the fills and target changes are acknowledged, and catches up afterwards.
  The seven `position_*` tables and how to read them: [architecture §5.8](architecture.md#58-positions-and-pnl-kunlun-position).
- **Clients.** dispatch routes client position queries and target changes to it (`[position_link]` in
  `dispatch.toml`); while it is down they are answered with `6003` and nothing else changes.
- **Disk.** Each daily directory holds a WAL (initially `[position] wal_initial_mb`) and snapshots that include the
  fills of the kept days; plan on several hundred bytes per fill per kept day.
- **Marks.** It subscribes the symbols it marks at kunlun-quote on the Trading Platform host (K18, `[quote] addr =
  "${KUNLUN_ORDER_HOST}:9130"`, two connection slots) and marks with the pushed bars while they are fresh; while
  kunlun-quote is down it marks with last trades once the quotes' freshness deadlines pass. Set `KUNLUN_ORDER_HOST` in
  The Middle Office host's `.env`; position never depends on kunlun-quote for anything else but the trading calendar of its targets
  (below).

#### Trading targets

position keeps the clients' trading targets: one per account, A-share symbol, and target day, changed with
`TargetSet` and read with the targets query, every change exported to kunlun-data's `position_target_event`
([architecture §4.6](architecture.md#46-positions-and-pnl); [client-v1 §7.9](protocols/client-v1.md#79-targets)). The
templates turn them on: `[targets] enabled = true` with `holidays_file` naming quote's `cna_holidays.txt`, and
`[calendar] source = "quote"`, so the target day follows kunlun-quote's trading calendar over the existing K18
subscription (configuration §13.16, §13.17); nothing changes in quote's configuration. dispatch forwards target
changes over `[position_link]` (on in the template), and the gateway relays `0x14` like any order frame: the Gateway host and the Trading Platform host
need no restart.

**Deployment order.** kunlun-data goes before kunlun-position: data creates `position_target_event` with migration 3
(`position target`) at its start, and an older data would drop the target events it does not know while
acknowledging them. The launcher on the Middle Office host starts data → position → account → dispatch → reply, so restarting the
whole group (or the units in that order) is enough. Then release the trading App that shows the targets
([operations/release-trading-app.md](operations/release-trading-app.md)); earlier Apps never send `0x14` or the queries of kinds 8 and 9 and
keep working.

**Checking** (Middle Office host):

```bash
curl -s http://127.0.0.1:9111/ready | jq '.migration'                     # applied [1, 2, 3, 4, 5, 6, 7], pending []
curl -s http://127.0.0.1:9111/metrics | grep db_migration_version         # 7
curl -s http://127.0.0.1:9121/admin/targets | jq '{enabled, target_day, active, calendar: (.calendar | {source, origin, link, version, sha256, years})}'
ls /opt/kunlun/data/position/calendar/                                     # cna.json, cna_holidays.generated.txt
journalctl -u kunlun-position | grep 'position.calendar: applied' | tail -1
```

`/admin/targets` shows `enabled: true`, `target_day.cna` (the day a change would get now), and the calendar in use:
once kunlun-quote has answered, `origin` is `quote` with the same `version` and `sha256` as quote's
`/admin/calendar` (§2.10); before that `cache`, `file`, or `weekdays`. With the development scripts the log is
`logs/proxy.log` (the launcher group). position's metrics `kunlun_position_target_writes_total`,
`kunlun_position_targets_active`, and `kunlun_position_calendar_version` follow the same state.

**Rollback.**

- **Turn targets off, keep the binaries** (preferred): position `[targets] enabled = false`, then restart position.
  Target changes and the targets query are answered `4004`: the trading App's plan tab shows that the server
  provides no targets and its positions tab keeps working; the cash query is still answered. The target book stays in the WAL
  and the snapshot for a later return.
- **An older kunlun-data binary** refuses the database once migration 3 is applied (exit code 6): stop data, delete
  the row with `DELETE FROM _sqlx_migrations WHERE version = 3;` (the table `position_target_event` and its rows stay;
  every statement of migration 3 is `IF NOT EXISTS`, so deploying again reruns it), and make sure `{data_dir}/spool`
  is empty: an older binary does not read spool files of format 3 and moves them to the dead-letter directory.
- **An older kunlun-position binary** skips the WAL's target records (`0x0C`) and the snapshot's target book: targets
  are gone while it runs, positions and PnL are unaffected.

#### Established and liquidation cost

position follows each track in rounds (the position since it last left zero) and computes the round's liquidation
cost next to its established cost `avg_cost` ([architecture §4.6](architecture.md#46-positions-and-pnl)). It answers
them with query kind 5, argument 2 ([client-v1 §5.4](protocols/client-v1.md)), puts them on the symbol rows of K17
and K27, and kunlun-data stores them in the round columns of `position_pnl` and `position_pnl_history` (migration 5,
`position round`). The trading App shows them in the positions tab (`建仓成本`, `平仓成本`), the manager-app on its
PnL page. Nothing is configured.

**Deployment order: kunlun-data → kunlun-position → release the trading App and the manager-app.** With the cost
basis of transfers the full order is data → position → kunlun-system → the Apps (§2.8, "Cost basis of transfers of
shares").

1. kunlun-data applies migration 5 at its start. A kunlun-data that predates it ignores the `round` of the records,
   so a position deployed first loses the rounds of those rows in the database (live rows are sent again in full
   after every reconnect; final rows of ended days are not).
2. kunlun-position takes its snapshot and WAL as they are: a track restored from a snapshot without rounds starts
   with a round of start day 0 when it holds a position (its LC counts closes from then on) and none when it is flat.
   For the rounds alone kunlun-system needs no update: it passes the round fields of position's rows on to the
   manager-app.
3. The trading App asks query kind 5 with argument 2. A position service that predates it answers like argument 0,
   so a trading App talking to it loses the day's matched fills as well (`今日未实现` and `今日已实现` show as not
   known) besides the liquidation cost; release the App only after position is deployed. An App that predates it
   keeps asking argument 1 and keeps working. The manager-app shows `平仓成本` empty (`—`) for rows from a position
   service without rounds.

**Checking** (Middle Office host):

```bash
curl -s http://127.0.0.1:9111/ready | jq '.migration'                     # applied [1, 2, 3, 4, 5, 6, 7], pending []
curl -s http://127.0.0.1:9121/admin/positions | jq '.positions[] | {full_account, symbol, qty, avg_cost, lc, lc_qty, round_since_day, ended_lc, ended_qty}'
```

A running round has a `round_since_day` (`0` for a position held before tracking started), `lc` once it has closed
part of the position; a track brought back to zero that day shows `ended_lc` and `ended_qty` until the rollover. After
the next end of the day, the `is_final = 1` symbol rows of `position_pnl` carry the round columns. `kunlun-cli`'s
`positions` prints the same as `lc=`, `since=`, and `ended_lc=` ([development §6.2](development.md#62-commands)).

**Rollback.** An older kunlun-position reads the snapshot without the rounds and the clients see no liquidation cost.
**An older kunlun-data binary** refuses the database once migration 5 is applied (exit code 6): stop data and delete
the row with `DELETE FROM _sqlx_migrations WHERE version = 5;`. The columns and their values stay; to deploy again,
drop the eight columns of both tables first (`ALTER TABLE … DROP COLUMN`), since migration 5 adds them without
`IF NOT EXISTS`.

#### Max drawdown and recovery factor

position keeps a drawdown window of the P&L to date per position round, account, fund, and total, per market and
currency ([architecture §4.6](architecture.md#46-positions-and-pnl)), updated at every close and when a position
leaves zero or comes back to it. It answers them with query kind 5, argument 3 (body kind 12) and query kind 6,
argument 1 (body kind 13) ([client-v1 §5.4](protocols/client-v1.md)), puts them on every row of K17 and K27 but
the order rows (`/admin/positions`, `/admin/pnl`, and the end-of-day lines too), and kunlun-data stores them in the
drawdown columns of `position_pnl` and `position_pnl_history` (migration 6, `position drawdown`). Nothing is
configured: no setting, and the snapshot format version stays; the backfill at the first start (below) writes one WAL
record (`0x0D`) per market.

**Deployment order: kunlun-data → kunlun-position with dispatch, account, and kunlun-system of the same build → the
clients that ask for the drawdowns.**

1. kunlun-data applies migration 6 at its start. A kunlun-data that predates it ignores the `drawdown` of the
   records, so a position deployed first loses the drawdowns of those rows in the database (live rows are sent again
   in full after every reconnect; final rows of ended days are not). A new kunlun-data that starts while the older
   position still runs (the launcher restarting it from the new binary) stores NULL drawdown columns until position
   is replaced.
2. kunlun-position takes its snapshot and WAL as they are. A snapshot without drawdowns has its kept days (the last
   `keep_fill_days` calendar days) without closes; at startup, while one of them is still kept, position backfills
   the windows of that market once from its own end-of-day exports (`{data_dir}/eod/{market}/`, newest revision of
   every day before the oldest kept day, and the summaries of the kept days; [architecture §4.6](architecture.md#46-positions-and-pnl)),
   so held positions, accounts, funds, and the total show their drawdown since the first export at once. With
   `keep_fill_days = 2` that is a start within about two calendar days of the first start of a release with
   drawdowns: the last kept day of the older release leaves at the second rollover of its market after it. The
   tracks are measured at a daily granularity (a round that starts and ends within a day is not seen; a round
   started after a close on the same day starts at the realized P&L of the start of that day); the accounts, funds,
   and total exactly as the rollovers would have. Later starts find no such day and skip it. Without a kept day of
   the older release (a later first start), or with an export that cannot be read (a warning, never a failed start),
   every held position, account, fund, and the total of that market starts its window at the next close of its market
   (A-shares at the rollover after midnight, FX at 17:00 New York), and until then their drawdown fields are `null`; a
   position opened after the deployment has its window at once. dispatch passes the query argument on as it decodes it, so it must know
   argument 3 of kind 5 and argument 1 of kind 6 (an older one forwards them as argument 0); account answers them
   `4004` like every position query; kunlun-system passes the K27 fields on with the common crate of the same build.
   Building the Middle Office host's services together does all of this.
3. A client that asks query kind 5 with argument 3 or kind 6 with argument 1 of a position service or a dispatch that
   predates them gets the answers of argument 0 (body kinds 3 and 4): positions without their rounds and the day's
   matched fills besides the drawdowns, so release such clients only after the server is deployed. Clients that do
   not ask them keep working unchanged.

**Checking** (Middle Office host):

```bash
curl -s http://127.0.0.1:9111/ready | jq '.migration'                     # applied [1, 2, 3, 4, 5, 6, 7], pending []
curl -s http://127.0.0.1:9121/admin/positions | jq '.positions[] | {full_account, symbol, qty, dd_since_day, dd_base, dd_peak, mdd, mdd_capital, ended_mdd}'
curl -s 'http://127.0.0.1:9121/admin/pnl?level=account' | jq '.rows[] | {node_key, market, ccy, dd_since_day, dd_base, mdd, mdd_capital}'
```

The log of the start shows, per market, either the backfill or why there was none:

```text
position.drawdown: backfill market=cna from_day=20261123 eod_days=18 tracks=… nodes=… kept_days=2
position.drawdown: backfill.skipped market=fx rsn="no kept day without closes"
position.drawdown: backfill.failed market=cna kept_days=[…] err="…" hint="the drawdown of the market starts at its next close"
```

`from_day` is the oldest kept day, `eod_days` the exports read before it, `tracks` the positions that carry a
drawdown into it, `nodes` the account, fund, and total windows, `kept_days` the kept days that took their closes.
After a backfill, `/admin/positions` shows the held positions with the `dd_since_day` of the day their round started
(or of the first export they appear in held), and `/admin/pnl?level=account` the accounts with the day of their
first export. The final rows of the days before the deployment in `position_pnl` keep NULL drawdown columns (no
end-of-day revision is written); the live rows carry the drawdown from the first flush.

Without a backfill, before the first close after the deployment, held positions and every account show
`dd_since_day`, `dd_base`, `dd_peak`, and `mdd` as `null`; a position opened since has `dd_since_day` of the day. After the next rollover of
the market every held position and every account has a window (those that had none start at the day just closed,
`dd_base` = `dd_peak` = that close's P&L to date, `mdd` 0 until the price moves), and the `is_final = 1` rows of
`position_pnl` carry the drawdown columns. A flat position shows them `null`, with `ended_mdd` while a round of it
ended that day. The max drawdown percentage of an account's rounds day by day (MySQL, whose `ROUND` of a `DECIMAL`
rounds half away from zero; the account's own window and its recomputation from the closes are in the module
documentation of `services/data/src/store/position.rs`, section "Drawdown"):

```sql
SELECT trading_day, node_key, mdd, mdd_capital, ROUND(mdd * 100 / mdd_capital, 2) AS mdd_pct
FROM position_pnl
WHERE level = 3 AND is_final = 1 AND full_account = 'A0010000001' AND market = 2 AND ccy = 'CNY'
ORDER BY trading_day, node_key;
```

**Rollback.** An older kunlun-position reads the snapshot without the drawdowns (and skips the `0x0D` records of
its WAL as an unknown kind), and clients that ask for them get the answers of argument 0; deployed again, the
windows are backfilled again while a kept day written by the older release is still kept, otherwise every window
starts over at the next close. **An older kunlun-data
binary** refuses the database once migration 6 is applied (exit code 6): stop data and delete the row with
`DELETE FROM _sqlx_migrations WHERE version = 6;`. The columns and their values stay; to deploy again, drop the seven
columns of both tables first (`ALTER TABLE … DROP COLUMN`), since migration 6 adds them without `IF NOT EXISTS`.

#### Daily price ranges in the max drawdown

Every close of a drawdown window comes after the adverse point of its day: the P&L to date at the day's low (a long
position) or high (a short one) with the quantity of the close, the sum of its positions' for an account, a fund, and
the total ([architecture §4.6](architecture.md#46-positions-and-pnl)); every read also folds in today's low or high
so far. The ranges come from the 5-minute bars kunlun-quote pushes to position (K18) and from the bars kunlun-data
keeps (K23 `cna_bars`, position's `[bars]`, [configuration §13.18](configuration.md)): today's bars of the poll list
at startup and when a symbol joins it, and once, at the first start of this release, the bars of the whole end-of-day
history, with which the windows of the state are measured again (the rebase). No schema change and no setting: `[bars]`
defaults to the address of `[data_export]`.

**Before the start.** kunlun-data must answer bar queries on position's host: its `[bars] source` reads kunlun-quote's
`quote_cna_bar` (`mysql_cross_db` with the grant of §2.2), and `[ingest] allowed_peers` contains `127.0.0.1` (the
templates do). Under kunlun-system's launcher kunlun-data starts before position, so it is up when the rebase reads.
The rebase runs before `/ready` turns 200, one symbol after the other (two pages of bars for a symbol of a month of
history): with a slow database the start takes up to about a second per symbol longer, once.

The log of the first start (A-shares; FX has no bars and keeps its closes):

```text
position.bars: data.link addr="127.0.0.1:9110" slots=1 timeout.ms=5000
position.drawdown: backfill.skipped market=fx rsn="no kept day without closes"
position.drawdown: backfill.skipped market=cna rsn="no kept day without closes"
position.drawdown: rebase.skipped market=fx rsn="kunlun-data keeps no bars of the market"
position.drawdown: rebase market=cna days=20 symbols=… ranges=… tracks=… nodes=…
position.app: started … export=127.0.0.1:9110 bars=127.0.0.1:9110 …
position.bars: today day=20261125 symbols=… bars=…
```

`days` are the end-of-day exports read before the oldest kept day `K0` plus the kept days (on 11-25: 11-05..11-22 and
11-23, 11-24), `symbols` the symbols whose bars were read, `ranges` the (symbol, day) ranges found, `tracks` and
`nodes` the position drawdowns and the account, fund, and total windows carried into `K0`. The WAL gets one
`DrawdownRebase` record (`0x0E`) with the inputs and the basis, which a replay applies the same way; the live rows of
`position_pnl` carry the new windows from the first flush (no end-of-day revision is written). Every later start logs
`position.drawdown: rebase.skipped basis=1 rsn="the windows already take the daily ranges"`.

When the bars cannot be read the start goes on with the windows of the closes, and the next start tries again:

```text
position.drawdown: rebase.failed market=cna err="bars of 601899 20261105..20261124: no link to kunlun-data at 127.0.0.1:9110 within 5000 ms" hint="the windows keep the closes only; measured again at the next start"
position.bars: today.failed day=20261125 symbols=[…] err="…" hint="their ranges of the day hold the bars the subscription pushes from now on"
```

A page answered `unavailable` (kunlun-data's bar store down or not configured) fails the same way, with its detail in
`err`. With `[bars] enabled = false` the rebase logs `rebase.skipped market=cna basis=0 rsn="[bars] enabled = false"`.

**Checking** (Middle Office host):

```bash
curl -s http://127.0.0.1:9121/admin/positions | jq '{drawdown_basis}'                                  # 1
curl -s http://127.0.0.1:9121/admin/marks | jq '.marks[] | select(.symbol=="601899") | {mark, day_range}'   # low, high, bars of today so far
curl -s http://127.0.0.1:9121/admin/positions | jq '.positions[] | select(.full_account=="A0010000004") | {symbol, qty, dd_since_day, dd_base, dd_peak, mdd, mdd_capital}'
curl -s 'http://127.0.0.1:9121/admin/pnl?level=account' | jq '.rows[] | select(.node_key=="A|A0010000004") | {dd_since_day, dd_base, dd_peak, mdd, mdd_capital}'
```

`day_range.bars` grows by one every five minutes of the session (48 bars a full day). The windows after the rebase are
those of the closes and the daily ranges up to the last close; a row's `mdd` adds today's low or high so far and the
row's own point at the current mark, so it is at least the window's. The dev account A0010000004 as of the close of
11-24:

| Row | `dd_since_day` | `dd_base` | `dd_peak` | `mdd` (at least) | ÷ 50,000,000 |
|---|---|---|---|---|---|
| 601899 | 20261112 | `0` | `1566.58` | `427801.62` | 0.86% |
| 603993 | 20261112 | `0` | `0` | `322658.67` | 0.65% |
| 600111 | 20261112 | `0` | `0` | `133352.54` | 0.27% |
| account `A|A0010000004` | 20261105 | `595.86` | `1357.86` | `882589.15` | 1.77% |

**Rollback.** An older kunlun-position skips the `0x0E` record as an unknown kind and reads the snapshot without the
basis and the ranges; its windows continue from the measured ones with the closes only. Deployed again, a snapshot the
older release wrote reads as basis 0, and the windows are measured again from the end-of-day history and kunlun-data's
bars (the same result for the same history).

#### Day summary of the PnL nodes

Every PnL row of K17 carries its `market_value`, and the rows of the total, the funds, and the accounts the summary of
their day ([architecture §4.6](architecture.md#46-positions-and-pnl)): the cash of their accounts (`cash`: transfers,
fill flows, cash), the day's fills of their tracks matched and added up (`intraday_sum`), and whether the day is a
trading day of the market by position's trading calendar (`session`). K27 and `/admin/pnl` show the same on those rows,
the end-of-day files on their lines (and `session` in the summary), and kunlun-data stores them in the columns
`market_value`, `cash_transfers`, `cash_flows`, `cash`, `intraday_realized`, `intraday_unrealized`,
`intraday_partial`, and `session_open` of `position_pnl` and `position_pnl_history` (migration 7, `position day
summary`). K27 `pnl` queries of the symbol level may ask for the active tracks only (`active_only`). Nothing is
configured: no setting, no WAL record, and the snapshot format stays; the trading calendar is the one of the target
day (`[calendar]`, `[targets] holidays_file`; configuration §13.17).

**Deployment order: kunlun-data → kunlun-position.** Both on the Middle Office host; the launcher starts data first, so restarting
the group (or the units in that order) is enough. The Apps and kunlun-system need no change for it: they ignore the
new fields, and kunlun-system of an earlier build passes the K27 rows on with them in their other fields.

1. kunlun-data applies migration 7 at its start. A kunlun-data that predates it ignores the new fields of the
   records, so a position deployed first loses them in the database (live rows are sent again in full after every
   reconnect; final rows of ended days are not). A new kunlun-data that starts while the older position still runs
   stores NULL in the columns until position is replaced.
2. kunlun-position computes the fields when it reads: the live rows carry them from the first flush, and the first
   end-of-day lines and final rows with them are those of the first rollover after the start (A-shares at the rollover
   after midnight). The final rows of the days before keep NULL columns (no end-of-day revision is written). An
   end-of-day revision of a kept day carries the cash of the end of that day (the fills of the later days taken out
   of the flows) with the transfers as they are when it is written.

**Checking** (Middle Office host):

```bash
curl -s http://127.0.0.1:9111/ready | jq '.migration'                     # applied [1, 2, 3, 4, 5, 6, 7], pending []
curl -s 'http://127.0.0.1:9121/admin/pnl?level=fund' | jq '.rows[] | {node_key, market, ccy, trading_day, market_value, cash, intraday_sum, session}'
curl -s 'http://127.0.0.1:9121/admin/pnl?level=symbol&fund=A001&active_only=true' | jq '[.rows[] | {full_account, symbol, qty}]'
```

A fund row's `cash` equals the sum of its accounts' rows of `/admin/funding` in the row's currency (`transfers`,
`flows`, `cash`), and `intraday_sum` the sum of its symbol rows' `intraday` (`round_sell_amt − round_buy_amt`, and
`open_qty × mark − open_cost`). With `active_only=true` the symbol level leaves out the flat positions that traded
nothing that day. After the next rollover, the end-of-day file of the day just ended has `session` in its summary
and the day summary on its total, fund, and account lines, and the `is_final = 1` rows of `position_pnl` carry the
columns:

```sql
SELECT trading_day, session_open, CAST(market_value AS CHAR) AS market_value, CAST(cash AS CHAR) AS cash,
       CAST(cash_transfers AS CHAR) AS transfers, CAST(cash_flows AS CHAR) AS flows,
       CAST(intraday_realized AS CHAR) AS intraday_realized, CAST(intraday_unrealized AS CHAR) AS intraday_unrealized,
       intraday_partial
FROM position_pnl
WHERE level = 1 AND fund = 'A001' AND market = 2 AND ccy = 'CNY' AND is_final = 1
ORDER BY trading_day;
```

Weekends and holidays roll too: their final rows have `session_open = 0`.

**Rollback.** An older kunlun-position writes the rows without the fields (the columns of its rows stay NULL) and
ignores `active_only` (every symbol row is answered). **An older kunlun-data binary** refuses the database once
migration 7 is applied (exit code 6): stop data and delete the row with
`DELETE FROM _sqlx_migrations WHERE version = 7;`. The columns and their values stay; to deploy again, drop the eight
columns of both tables first (`ALTER TABLE … DROP COLUMN`), since migration 7 adds them without `IF NOT EXISTS`.

### 2.5 Market data (kunlun-quote)

kunlun-quote runs on the Trading Platform host next to kunlun-order, from its own unit (`kunlun-quote.service`; kunlun-system does not
launch it), and starts **before** order: order (K19, loopback), position (K18, from the Middle Office host), and the gateway (K22, from the Gateway host)
subscribe to it, and account (K30, from the Middle Office host) follows its A-share trading calendar (§2.10). It fetches A-share 5-minute
bars (K21) during the Shanghai trading sessions, one symbol per request, never more than one request per
`min_interval_ms`, from a ranked chain of sources. The shipped templates use the `file` source: recorded bars next
to the configuration, no network. For live bars you configure a chain of HTTP K-line endpoints yourself (no
endpoint has a default): kunlun-quote has adapters for **Tencent's**, **Eastmoney's**, and **Sina's** K-line
endpoints, compiled only with the cargo feature `cn-vendor-sources` (`cargo build --release -p kunlun-quote
--features cn-vendor-sources`; `configs/examples/quote-cn-vendors.toml` shows the settings with placeholders).
Tencent's and Eastmoney's bars match the exchange's; Sina builds its bars from periodic snapshots: their open, high,
and low include the price at each bar's start and the first bar after the midday break includes the 11:30 price, so
fills on Sina's high and low come out slightly too generous. A request goes to the first source whose breaker lets
it; a request a source fails goes on to the next in the same slot. Each source has its own breaker and pauses for a
backoff when it answers with a blocking status (`403`, `429`, `456`) or keeps failing; a paused source gets no
request until a request reaches it in chain order after its pause. A source that refuses often can have a shorter
timeout and longer pauses of its own ([configuration](configuration.md) §14.10, §14.11). Read
[Data sources](#data-sources) before you configure one.

- **Outbound access.** With the templates the Trading Platform host reaches no data source. With sources you configure, the Trading Platform host needs
  access to each of them: the K-line endpoints of the chain (`[markets.cna.source.<kind>] base_url`), the exchange's
  5-minute bars for the after-close revision of the Shanghai bars (`[markets.cna.source.sse]`,
  `[markets.cna.revise]`, [configuration](configuration.md) §14.18), the calendar sites (`[calendar]` URLs, §2.10),
  and the instrument master's endpoints (§2.13); with a MySQL store also TCP to the database host. Check the sources
  once before going live: `kunlun-quote --probe-only --symbol 600519 --config /opt/kunlun/configs/quote/quote.toml`
  sends one request to each source of the chain and prints the bars, the latency, and each source's clock (exit 0
  when every source gave bars; exit 5 when one of them failed while the others still serve).
- **Changing the data source.** Bars stored from another source stay in the store; seeding loads them and the
  history comparison counts them as covered. A complete stored bar is replaced only by the primary or by a source
  ranked before the one that gave it, so bars of a source outside the chain are corrected by every
  source of the chain when they are fetched again. To refetch the stored history from the chain, stop kunlun-quote
  **after the close sweep** (15:20) and before the next open, run `kunlun-quote bars-reset --yes --config
  /opt/kunlun/configs/quote/quote.toml` (it deletes the stored bars in SQLite or MySQL and its buffer; `--symbol
  <code>` for one symbol; without `--yes` it only counts them), then start it: each active symbol gets its history
  from the first source that answers (800 bars from Tencent, about 16.7 trading days, under a second each). The
  gateway's bar pages show only the refetched bars until the history fetches are done.
- **Store.** `KUNLUN_QUOTE_DB_BACKEND=sqlite` (default) keeps subscriptions, subscribers, bars, and the fetch log in
  `data/quote/quote.sqlite3`. `mysql` uses the database `kunlun_quote` with its own account `kunlun_quote`, on the
  same MySQL instance as kunlun-data's `kunlun` but apart from it (own migration table `_quote_migrations`):

  ```sql
  CREATE DATABASE IF NOT EXISTS kunlun_quote CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
  CREATE USER IF NOT EXISTS 'kunlun_quote'@'%' IDENTIFIED BY '<password>' REQUIRE SSL;
  GRANT ALL PRIVILEGES ON kunlun_quote.* TO 'kunlun_quote'@'%';
  GRANT SELECT ON kunlun_quote.* TO 'kunlun'@'%';          -- bar pages and the instrument master read by kunlun-data (§2.2)
  ```

  [`deploy/mysql/`](../deploy/mysql/README.md) creates the database and both grants on a new server
  (`initdb/20-kunlun-quote.sh`) and lists the statements for a server initialized before. Set
  `KUNLUN_QUOTE_DB_HOST`, `KUNLUN_QUOTE_DB_PASSWORD`, and `KUNLUN_QUOTE_DB_SSL_MODE=required` in the Trading Platform host's `.env`,
  then check with `kunlun-quote db-check` (exit 0 when the service can run against it).
- **Moving from SQLite to MySQL.** Stop kunlun-quote, switch the backend in `.env`, run `kunlun-quote db-copy` once
  (copies subscriptions, subscribers, and bars from the SQLite file into MySQL; repeatable), then start it.
- **MySQL outages.** Pushes never wait for the store. While MySQL is unreachable kunlun-quote writes to the local
  buffer `data/quote/quote-buffer.sqlite3` (same schema), keeps answering `/ready` with 200, shows `buffer` in
  `/admin/db`, and replays the buffer idempotently when MySQL is back. A restart during the outage restores from the
  buffer. Bar pages lack the buffered bars until the replay.
- **Subscriptions.** The subscribers on `[registry.subscribers]` (`order-cna`, `position`, `gateway`, and `account`,
  which holds no symbol and only receives the trading calendar) keep their symbols until they remove them; each declares its complete set again after every reconnect, so nothing needs
  manual care. A subscriber that stays away for `orphan_alert_after_days` (7) is reported as an orphan
  (`/admin/subscriptions?orphans=1`, one warning a day); remove its subscriptions with
  `POST /admin/subscriptions/remove?subscriber=...` on the running service, or `kunlun-quote subs remove` while it is
  stopped.
- **Trading calendar.** With `[calendar] enabled = true` (the templates) kunlun-quote keeps the A-share trading
  calendar in its store and pushes it to order and account (§2.10); with `crawl = true` and the calendar sites
  configured it also crawls the exchanges' holiday notices.
  `configs/quote/cna_holidays.txt` (exchange holidays on weekdays, one `YYYY-MM-DD` per line) is imported once per
  year and stays the fallback for the years the calendar does not cover; order reads the same file. An unlisted
  holiday is still detected from the source's answers after 09:45.
- **Restart.** Subscriptions and the recent bars come back from the store before the listener opens; restored
  symbols are fetched at once, and nothing a subscriber already had is pushed again.

#### Data sources

kunlun ships no data-source address, and neither its code defaults nor its templates reach a data website or an
exchange: kunlun-quote reads recorded bars and instrument lists until you configure endpoints, and its default
`User-Agent` names the service and the project (`kunlun-quote/<version> (+https://github.com/fatfingererr/kunlun)`)
without a `Referer`. If you configure endpoints of third-party websites or exchanges:

- The kunlun project is not affiliated with, endorsed by, or sponsored by any of these websites, data vendors, or
  exchanges (among them Tencent, Eastmoney, Sina, the Shanghai Stock Exchange, and the Shenzhen Stock Exchange).
- The endpoints the adapters understand are not public APIs. They may change, stop working, or refuse access at any
  time, and their operators may forbid automated access.
- You are responsible for obtaining the right to fetch, store, display, and pass on the data (the gateway pushes bars
  to its clients) and for complying with each site's terms of use and with the law that applies to you.
- The data comes without any warranty: it may be wrong, delayed, or incomplete, and kunlun does not check it against
  an authoritative source.

### 2.6 Market data in the gateway

With `[market]` and `[bars]` enabled (the templates), the gateway holds state, in memory only:

- **Subscriptions per connection.** Each client connection's market-data subscriptions end with the connection. The
  gateway counts references per symbol across connections and keeps one subscription per symbol at kunlun-quote
  (K22, `[market] quote_addr = "${KUNLUN_ORDER_HOST}:9130"`; use `slot_count = 2` for `gateway_quote` when kunlun-quote
  is on another host). A restarted gateway starts empty and clears its old subscriptions at kunlun-quote with an
  empty `sync`; clients' SDKs subscribe again after they reconnect. TCP keepalive on client sockets
  (`[market] client_keepalive`) detects vanished clients.
- **Bar pages.** The gateway asks kunlun-data (K23, `[bars] data_addr = "${KUNLUN_PROXY_HOST}:9110"`, two slots) one
  page per client request and limits each session (one request in flight, `max_pages_per_sec`).
- **Instrument master pages and notices.** With `[instruments]` (the template) the gateway answers the clients'
  instrument master pages over the same K23 channel and passes every version kunlun-quote announces (K22) to every
  logged-in connection as market notice kind 6 (§2.13).
- **Fill history pages.** With `[fills]` (the template) the gateway answers the clients' pages of their own account's
  fills (`0x24`) over the same K23 channel; kunlun-data reads them from its `position_fill` table, so they reach back to
  the first records kunlun-position sent it. Order of rollout: kunlun-data first (an older one answers `cna_fills` with
  an error, which the gateway answers as `unavailable`), then the gateway, then the trading App; an older App never
  sends `0x24`, a newer App against a gateway without `[fills]` gets `4004` and draws the fills of the reports only.
- **Outages.** With kunlun-quote unreachable, subscriptions are still answered and clients get a `quote unavailable`
  notice; orders and reports are never affected. With kunlun-data unreachable, bar pages are answered `unavailable`.
- With both sections off the gateway relays every frame unchanged, as a stateless front end.

### 2.7 Off-hours order queue (kunlun-account)

account on the Middle Office host holds the orders of a market that arrive outside its direct windows and releases them, in arrival
order, shortly before the venue opens; for A shares orders outside `[09:29, 14:55)` Shanghai time on trading days wait
for 09:29 of the next trading day ([architecture §4.1](architecture.md#41-new-order), keys in
[configuration §4.13](configuration.md#413-offhours_queue-off-hours-order-queue)). The templates enable it for `cna`.

- **Enabling per market.** `[offhours_queue] enabled` is the master switch; each market has its own
  `[offhours_queue.markets.<market>]` table with `enabled`, its direct `windows`, and `release_lead_s`. A market
  without an enabled table, and every market with the master switch off, takes the direct path at any time. Only
  markets whose trading day is the calendar day (`[markets.<market>] day_cutoff = "00:00"`) can queue, so FX cannot.
- **Holidays from kunlun-quote.** With `[calendar] source = "quote"` (the templates) the A-share holidays of the queue
  are kunlun-quote's trading calendar, received over K30 (`[calendar] quote_addr = "${KUNLUN_ORDER_HOST}:9130"`, two
  connection slots) and cached in `data/account/calendar/`; a new calendar moves queued orders at once, without a
  restart (§2.10, [configuration §4.15](configuration.md#415-calendar-trading-calendar-of-the-off-hours-queue-k30)).
  kunlun-quote must list `account` on its allowlist (the templates do) and admit the Middle Office host (`[listener] allowed_peers`,
  as for position).
- **Holiday file on the Middle Office host.** account reads `[offhours_queue.markets.cna] holidays_file`, which the template resolves
  relative to `account.toml`: under systemd `/opt/kunlun/configs/account/account.toml` reads
  `/opt/kunlun/configs/quote/cna_holidays.txt`. The Middle Office host therefore keeps its own copy of the file that quote and order
  read on the Trading Platform host, with the **same contents** ([configuration §8.1](configuration.md#81-checklist), row 42). With the
  trading calendar it supplies only the years the calendar does not cover; with `source = "file"`, or before any
  calendar or cache exists, it decides alone. A missing file means no holidays (`account.queue: holidays.missing` at
  startup); a malformed one stops account (exit code 2).
- **Coverage.** From 30 days before the new year account logs `account.queue: holidays.coverage` at every start,
  reload, and new calendar until the coming year is covered: with the trading calendar, until kunlun-quote has applied
  that year (`hint="kunlun-quote has not applied <year> yet"`; check `GET /admin/calendar` on the Trading Platform host, §2.10); with
  the holiday file alone, until the file lists a date of that year (the summary shows the last date under
  `holidays.last`; the shipped file ends with `2026-10-07`). A holiday missing from both is a trading day for the
  queue: account releases at 09:29, order accepts the orders unless its own holidays list the day, and with no bars
  from kunlun-quote they rest until order expires them (15:30). Adding a year by hand is the fallback of §2.10.
- **Clocks.** The release time comes from the Middle Office host's clock and the acceptance time that decides the first bar from the Trading Platform host's
  clock (§6). With the 60-second lead an order accepted by 09:30:00 meets the 09:30–09:35 bar, so both hosts must run
  NTP: a Trading Platform host clock more than 60 seconds ahead, or a Middle Office host clock behind, makes the released orders miss the first
  bar. Check `chronyc tracking` on both before the open.
- **System and order settings.** Keep system's `[markets.cna]` open all day (`trading_weekdays = [1..7]`,
  `sessions = []`, as the templates) and order's `[engine.cna] session_check = false` with an `entry_window` that
  contains the release (09:29) and `until` (14:55) ([configuration §8.1](configuration.md#81-checklist), rows
  40–41). A system schedule that closes the market logs `account.ctrl: schedule.halt.ignored` at every close.
- **Store.** Queued orders live in `data/account/queue/offhours.wal` (`/opt/kunlun/data/account/queue/` under
  systemd, inside the units' `ReadWritePaths`), which belongs to no trading day and survives restarts and the
  service-day rollover. Each queue or cancel record is synced before the client is answered (`fsync_on_append`, the
  default). Back it up with `data/account/`, and never delete it while it holds orders (`type=queue` shows `count`
  above 0).
- **Rollback and switching it off.** A release without the queue, or `enabled = false`, ignores the store: orders
  still in it stay `PendingNew` in the order cache and are never sent. Empty the queue first: wait for the release, or
  expire the remaining orders one by one with `POST /admin/queue/expire?order_id=<id>`, until `type=queue` shows
  `count` 0.
- **Test hook.** `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` makes the queue read its time from a file
  ([configuration §1.5](configuration.md#15-environment-variables)); it is for tests only. Never set it on a server: the
  summary must show `offhours_queue.clock = "system"`, and account warns `account.queue: clock.file` when it is set.

Operations on the account admin endpoint (loopback, `127.0.0.1:9100`; every accepted operation is audited as `admin`):

```bash
curl -s 'http://127.0.0.1:9100/admin/query?type=summary'                         # offhours_queue: schedule, depth, last release
curl -s 'http://127.0.0.1:9100/admin/query?type=queue&market=cna'                  # waiting orders in release order
curl -s -X POST 'http://127.0.0.1:9100/admin/queue/release?market=cna'             # retry a blocked release (409 outside the direct interval)
curl -s -X POST 'http://127.0.0.1:9100/admin/queue/expire?order_id=<id>'           # expire one waiting order
curl -s -X POST 'http://127.0.0.1:9100/admin/queue/reload'                         # read the holiday files again (merged with the trading calendar)
```

What to watch, in the account log (`journalctl -u kunlun-account`, or kunlun-system's journal under the launcher) and
in the summary:

| Signal | Meaning | Action |
|---|---|---|
| `account.queue: schedule.next mkt=cna at=<release>` | Logged at startup and after every release; the summary's `next_release` | Before the open it must name today's 09:29 on a trading day |
| `release.start` then `release.done released=… rejected=… last.at=…` | The release ran; the summary keeps it as `last_release` | `last.at` before 09:30:00 and `rejected` 0; `depth` back to 0 |
| `release.blocked rsn=order_link_down\|halted\|risk_not_ready` | Due orders wait for the order link (Trading Platform host, K5), an operational halt, or the risk engine; retried every `tick_ms`; the summary shows `state = "blocked"` | Restore the link or lift the halt; `release.unblocked` follows at the next retry, or at once after `POST /admin/queue/release` |
| `release.late` | account started (or the release began) more than 5 seconds after 09:29 | The orders miss the first bar but are still sent the same day |
| `release.overrun` | The release would not, or did not, finish before the open at `release_rate_per_sec` | Raise `release_rate_per_sec` or `release_lead_s` |
| `order.expired.in.queue rsn=not_released_in_window` | The direct interval ended before the order could be sent (OrderStatus `'C'`) | Find why the release was blocked all day |
| `holidays.coverage`, `holidays.missing` | The coming year is not covered (`source=quote`: kunlun-quote has not applied it; otherwise the holiday file lacks it), or the file is missing | `source=quote`: check kunlun-quote's `/admin/calendar` (§2.10); otherwise add the dates on the Middle Office host and the Trading Platform host, then `POST /admin/queue/reload` |
| `account.calendar: link.down`, `request.refused` | K30 cannot reach kunlun-quote, or kunlun-quote refuses `account` (`code=2207`) | The calendar in use stays; check quote on the Trading Platform host, its allowlist, and `allowed_peers` |
| `account.calendar: applied version=…` | A trading calendar from kunlun-quote is in use | Its `version` and `sha256` must equal quote's (§2.10) |
| `schedule.halt.ignored` | system closes the queue market on its own schedule | Keep system's `[markets.cna]` open all day |
| `clordid.reassigned` | An order is released on another service trading day or under another key than it was queued with (a holiday moved it, or the key was rotated) | None; its new ClOrdID is in the accepted status and the reports |
| Counters `queue_accepted`, `queue_canceled`, `queue_expired`, `queue_released`, `queue_release_rejected`, `queue_release_late`, `queue_release_overrun`, `queue_full_rejected`, `queue_type_rejected` | In `counters` of the summary, since the process started | Alert on `queue_expired`, `queue_release_rejected`, `queue_release_late`, `queue_release_overrun`, and `queue_full_rejected` above 0 |
| Counters `calendar_version`, `calendar_link_up` | The trading calendar in use (0 = none) and whether K30 is up (1) | Alert on `calendar_link_up` 0 for long |

Audit records `order_queued`, `order_queue_canceled`, `order_queue_expired`, and one `queue_release` per release reach
kunlun-data's `audit_event` like the other account records.

### 2.8 Manager functions (kunlun-system)

kunlun-system on the Middle Office host is the back end of the manager-app: users, funds, trading accounts, fund banks and
their ledger, the daily directory, and fund PnL ([architecture §4.10](architecture.md#410-manager-functions-kunlun-system)).
Manager-app connections reach it through the gateway (K24: the gateway relays a connection whose first frame is
`0x02` to `<B>:7778`); its administration interface stays on `127.0.0.1:7779`. kunlun-system holds **no database
account**: kunlun-data stores its domain in the database `kunlun_system` (K28 write sets, K12 reads), so the
database settings live only in the Middle Office host's `.env` and are read only by kunlun-data.

#### The `kunlun_system` database (kunlun-data's system store)

| `KUNLUN_SYSTEM_DB_BACKEND` | Primary | While the primary is unreachable | Files under `data/data/` |
|---|---|---|---|
| `sqlite` (template default) | Local file `system.sqlite3` | — | `system.sqlite3` |
| `mysql` | `kunlun_system` on the remote MySQL primary (account `kunlun_sys`, TLS) | Writes go to a local SQLite buffer with the same schema, readable by queries, and are replayed in order when the remote primary is back; a storage check then compares the remote primary with the buffer and the watermark | `system-buffer.sqlite3` (buffer), `system-store-watermark.json` (highest sequence the remote primary confirmed and the writer epoch) |

Create the database and its account once on the MySQL server (the account needs no other rights; kunlun-data
applies the migrations of `libs/kunlun-system-schema` at start):

```sql
CREATE DATABASE IF NOT EXISTS kunlun_system CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
CREATE USER IF NOT EXISTS 'kunlun_sys'@'%' IDENTIFIED BY '<password>' REQUIRE SSL;
GRANT ALL PRIVILEGES ON kunlun_system.* TO 'kunlun_sys'@'%';
```

Then set on the Middle Office host: `KUNLUN_SYSTEM_DB_BACKEND=mysql`, `KUNLUN_SYSTEM_DB_HOST`, `KUNLUN_SYSTEM_DB_PORT`,
`KUNLUN_SYSTEM_DB_NAME=kunlun_system`, `KUNLUN_SYSTEM_DB_USER=kunlun_sys`, `KUNLUN_SYSTEM_DB_PASSWORD` (generate it
with `kunlun-secret db-password`; with `sqlite` it may stay empty) and `KUNLUN_SYSTEM_DB_SSL_MODE=required`.

- `kunlun-data db-check` covers the `kunlun` database only. Check the system store on kunlun-data's `/ready`
  (`127.0.0.1:9111`): `system_store.mode` is `direct` (remote MySQL primary), `sqlite` (local primary), `buffered` or `replaying`,
  with `nas`, `buffer_rows`, and `last_check`. A failed migration of `kunlun_system` stops kunlun-data with exit
  code 6.
- **Never delete** `system-buffer.sqlite3` while it holds rows (`buffer_rows > 0`) or the watermark file: they hold
  committed manager writes the remote primary has not received yet, and the watermark detects a remote MySQL primary restored to an older state
  (`last_check = mismatch`, which blocks kunlun-system's store with E9200 until an operator decides).
- Moving from `sqlite` to `mysql` does not copy data; choose the backend before the first manager writes, or move the
  rows by hand while both services are stopped.

#### First admin and imported clients

kunlun-system creates its first admin (`[bootstrap] admin_username`, default `admin`) once its state is loaded and no
admin exists, from `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` in the Middle Office host's `.env`:

```bash
bin/kunlun-secret hash-password          # prompts twice, prints an argon2id hash
# /opt/kunlun/.env:  KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH='$argon2id$v=19$...'   (single quotes)
```

Without the variable no admin is created and nobody can sign in to the manager-app. The admin then creates
funds, managers and accounts in the App; a manager must change a password set by an admin at the first sign-in. On
its first start with an empty store, kunlun-system imports `clients.toml` once (`[bootstrap] import_clients`):
funds and accounts as they are, with their password hashes and DMA settings, so the accounts keep trading when
dispatch and account switch to the directory. With `[directory]` on, dispatch and account read `clients.toml` only as
the fallback at start when no last-applied publication exists; every applied publication replaces it, so later
changes to `clients.toml` do not reach them.

#### Daily directory files

dispatch, account and position keep the last publication they applied in `data/dispatch/directory-auth.json`,
`data/account/directory-trading.json` and `data/position/directory-funding.json` (written with a temporary file,
fsync and rename). They start from these files while kunlun-system is unreachable; without them dispatch and
account fall back to `clients.toml` (dispatch refuses logins as not ready when that is missing too) until the next
push arrives. The
`auth` file holds password hashes and DMA secrets: keep `data/` at mode `0750`, owner `kunlun`.

#### kunlun-data restarts and systemd

With the launcher (`[launcher.data] restart = "on-failure"`), kunlun-system starts kunlun-data again after a crash: not
after exit codes 0 (stopped), 2 (configuration) and 6 (migration or schema), which need an operator; the first
restart after 2 s, each next wait doubling up to 60 s; after 5 restarts within 10 minutes the next exit gives up
(`system.launcher: child.restart.gave_up`). `GET http://127.0.0.1:7779/admin/launcher` shows the pid, state,
restarts and last exit code; `system_launcher_restarts_total{child}` and `system_launcher_gave_up{child}` are on
`/metrics`. In separate-unit mode `kunlun-data.service` applies the same rule with `Restart=on-failure` and
`RestartPreventExitStatus=2 6`. Manager writes made while kunlun-data is down are answered E6100 and retried by the
manager-app with the same request id; trading is not affected.

#### Emergency journal

While kunlun-data is unavailable (or a write is in doubt), an admin can still suspend an account: in the manager-app
(Accounts, emergency suspension) or on the Middle Office host with
`bin/kunlun-system emergency suspend <full_account> --reason '<text>'` (`status`, `inspect`, `repair --drop <seq>`
are the other commands; they use `127.0.0.1:7779`). kunlun-system writes the suspension to its journal before it
pushes or answers anything, and writes it to `kunlun_system` as the first write once kunlun-data is back.

- **Location**: `[store.emergency] journal`, by default `data/system/emergency.jsonl`; once its records are written,
  the file is renamed to `emergency-<UTC>.persisted.jsonl` next to it and archives older than `archive_keep_days`
  (30) are removed.
- **Protection**: the journal and its archives are created with mode `0600` (owner `kunlun`) on Unix. Each line
  carries the complete `auth` view of an emergency publication, so it **holds the password hashes of every
  account** (and the DMA secrets): treat it like `.env`, keep it out of shared folders, and encrypt its backups.
- **Never edit or delete** `emergency.jsonl` while `kunlun-system emergency status` lists pending suspensions: those
  suspensions are in force at dispatch and account but not yet in the database. A damaged last line (a crash during
  the write) is dropped at start; a damaged line in the middle blocks the store (E9204) until
  `kunlun-system emergency inspect` and `repair --drop <seq>` resolve it.
- **Backups**: include `data/system/` (journal, archives, number ranges) in the Middle Office host's backups, encrypted.

#### Backups

The MySQL server of [`deploy/mysql/`](../deploy/mysql/README.md) runs with `skip-log-bin`, so there is no binary log and no point-in-time recovery. Schedule
logical backups of `kunlun_system` (and `kunlun`) before production use, for example nightly:

```bash
mysqldump --single-transaction --routines --set-gtid-purged=OFF -h <mysql-host> -u <backup user> -p kunlun_system \
  | gzip > kunlun_system-$(date -u +%Y%m%dT%H%M%SZ).sql.gz
```

- With the `sqlite` backend, back up `data/data/system.sqlite3` while kunlun-data is stopped (or with
  `sqlite3 system.sqlite3 ".backup <file>"`), together with its `-wal` file if one exists.
- Restoring an older dump loses the manager writes after it; kunlun-data then reports a storage-check mismatch
  against its watermark and kunlun-system blocks (E9200) instead of continuing on a database that went back in
  time. Restore only with kunlun-system stopped, and remove the watermark file only when the older state is
  intended.
- The ledger tables are append-only, and a daily reconciliation (`[store] reconcile_at`, 07:55) compares
  kunlun-system's balances with kunlun-data's totals; a difference blocks the store and is logged as
  `system.store: reconcile.mismatch`.

#### Cost basis of transfers of shares

Every allocation and recall of shares names a cost basis (成本计价); the account opens or closes its lots at it, and
the bank books the difference to its batches' cost as its transfer PnL (银行转移损益)
([architecture §4.10](architecture.md#410-manager-functions-kunlun-system)). kunlun-data stores it with `kunlun_system`
schema version 4 (migration `0004_transfer_cost_basis`: `ledger_txn.basis_px`, `ledger_event.transfer_pnl`,
`ledger_txn_state.transfer_pnl`), kunlun-position books it, kunlun-system publishes it in the `funding` view (K26)
and answers `pnl.fund` with `transfer_pnl`. Nothing is configured.

**Deployment order, together with the established and liquidation cost of §2.4: kunlun-data → kunlun-position →
kunlun-system → the trading App and the manager-app.**

| Step | Component | Why |
|---|---|---|
| 1 | kunlun-data (Middle Office host) | Applies data migrations 5 and 6 (`position round`, `position drawdown`, §2.4) to `kunlun` and system schema migration 4 to `kunlun_system` (the remote MySQL primary and the SQLite file or buffer) at its start. From then on it accepts only a kunlun-system of schema version 4: the running kunlun-system (3) is refused at its next `open` (9203) and its store stays degraded until step 3, so steps 1–3 follow each other closely |
| 2 | kunlun-position (Middle Office host) | Books transfers of shares at their cost basis and writes the `RECALL-` matches. An older one drops `cost_basis` from the `funding` entries, computes another digest, and rejects every push that carries one, so it must run before a kunlun-system that publishes cost bases |
| 3 | kunlun-system (Middle Office host) | Requires the cost basis on every transfer of shares (E4005 `cost_basis_required`), stores and publishes it, and adds `transfer_pnl` to the ledger and `pnl.fund` |
| 4 | Trading App, through the update channel (§2.9) | The positions tab's `建仓成本` and `平仓成本` (§2.4) |
| 5 | Manager App (the shell rebuilt with this release) and `kunlun-cli` | The `成本计价` field of the transfer dialog, and the bank transfer PnL in the transfer list, the ledger, and the fund PnL. An earlier manager-app sends transfers of shares without a cost basis, which kunlun-system refuses: release it right after step 3 (until then, use this release's `kunlun-cli manager transfer … --cost-basis`) |

The launcher starts data → position → account → dispatch → reply, so replacing the data, position, and system
binaries and restarting the Middle Office host group is steps 1–3 in one go. Transfers of shares requested before step 3 carry
no cost basis and are still booked at the original cost when they are published.

**Checking** (Middle Office host; the MySQL statements on the remote MySQL primary with the `kunlun_sys` account):

```bash
curl -s http://127.0.0.1:9111/ready | jq '.migration, .system_store.mode'   # applied [1, 2, 3, 4, 5, 6, 7]; "direct" or "sqlite"
curl -s http://127.0.0.1:7779/ready | jq '.store'                           # mode "normal"
```

```sql
SELECT version, description, success FROM kunlun_system._system_migrations ORDER BY version;   -- 1 … 4, success 1
SELECT table_name, column_name, column_type, is_nullable FROM information_schema.columns
 WHERE table_schema = 'kunlun_system' AND column_name IN ('basis_px', 'transfer_pnl');
-- ledger_txn.basis_px, ledger_event.transfer_pnl, ledger_txn_state.transfer_pnl: decimal(38,10) YES
```

After a transfer of shares has been applied, `kunlun-cli manager transfer list` shows its `BASIS` and `TRANSFER_PNL`,
and `kunlun-cli manager pnl fund` the fund's `TRANSFER_PNL_DAY` and `TRANSFER_PNL_CUM`
([development §4.6](development.md)).

**Rollback.** kunlun-data and kunlun-system go back together: an older kunlun-system (schema version 3) is refused by
this kunlun-data, and this kunlun-system by an older one.

- **An older kunlun-data binary** refuses `kunlun_system` once migration 4 is applied (exit code 6): stop data and, on
  each database of the system store (`kunlun_system` on the remote MySQL primary, and the SQLite file `system.sqlite3` or the buffer
  `system-buffer.sqlite3`), delete the row with `DELETE FROM _system_migrations WHERE version = 4;`. The columns and
  their values stay and are left NULL by the older services; to deploy again, drop the three columns first
  (`ALTER TABLE ledger_txn DROP COLUMN basis_px;` and the same for `ledger_event.transfer_pnl` and
  `ledger_txn_state.transfer_pnl`), since migration 4 adds them without `IF NOT EXISTS`. Data migrations 5 and 6 are
  rolled back as in §2.4, 6 first.
- **An older kunlun-system** publishes transfers without a cost basis again: the transfers it decides from then on
  move at the original cost, and the transfer PnL already written stays in the ledger without being shown.
- **An older kunlun-position** cannot read a `funding` view that carries a cost basis: roll back kunlun-system first,
  or wait until no pending transfer of shares with a cost basis is left. An older binary that replays a WAL holding
  transfers at a cost basis books them at the original cost, so the accounts that took part show other costs and
  realized PnL than the ones already exported; roll position back only before such a transfer was applied.

### 2.9 Trading-App updates (kunlun-system)

The trading App checks for and downloads new versions of itself over a separate K1 connection whose first frame is
`0x03 UpdateHello`; the gateway relays it to kunlun-system's client-update listener on the Middle Office host (K29, `<B>:7780`),
which offers the version directories under `[client_update] root`
([update protocol](protocols/update-v1.md), [configuration §7.16](configuration.md#716-client_update-client-update-listener-k29)).
No login and no database are involved; integrity rests on every file's SHA-256 in the manifest and on the
manifest's offline signature, which the App verifies (signing: §7.10).
The release procedure, from the version bump through `scripts/dev/publish-update.ps1` to withdrawing a version, is the runbook [operations/release-trading-app.md](operations/release-trading-app.md) (also in [Simplified Chinese](operations/release-trading-app.zh-CN.md)).

| Environment | `root` (relative to the working directory) | Notes |
|---|---|---|
| systemd (Middle Office host) | `/opt/kunlun/updates/trading-app` (working directory `/opt/kunlun`) | Readable by the `kunlun` user; `ProtectSystem=strict` lets the service read it without a `ReadWritePaths` entry. Not under `/home`: `ProtectHome=yes` hides it from the service |
| docker compose | `/opt/kunlun/updates/trading-app` in `kunlun-b`, mounted read-only from `./dist/updates`; no port published | `[client_update]` is off in `deploy/compose/{system,gateway}`; switch both on to try updates |
| Development (Windows, `start-all`) | `updates/trading-app` under the repository root | `/updates/` is ignored by git; a missing root offers nothing |
| Two-host layout (`start-proxy-host.sh`) | `updates/trading-app` under the repository on the proxy host (the script runs in the repository root) | The proxy host's firewall must let the gateway host reach 7780 |

```text
<root>/windows/0.0.2/   kunlun-trading-app.exe, …, update-manifest.json, update-manifest.json.minisig
<root>/macos/0.0.2/     kunlun-trading-app (universal), …, update-manifest.json, update-manifest.json.minisig
```

- **Deployment order: kunlun-system (Middle Office host) → gateway (Gateway host) → release the App.** A gateway that predates the update
  protocol treats `0x03` as a bad first frame and counts it against the client's address (five within a minute
  block the address, its trading logins included, for five minutes). With `[client_update]` off the gateway answers
  4004 `not_served`; with kunlun-system unreachable 6003 `system_unavailable`; neither counts.
- **Placing a release.** Copy the signed version directory to `<root>/<platform>/.incoming-<version>/`, rename it
  to `<version>` when the copy is complete, then on the Middle Office host
  `curl -X POST http://127.0.0.1:7779/admin/client-update/rescan` and check that the platform's `latest` is the
  new version (`GET /admin/client-update`). A half-copied, unsigned or tampered directory is never offered (each
  listed file is checked against its size and SHA-256, and `require_signature = true` needs the signature);
  `GET /admin/client-update` lists every skipped directory with its reason.
- **Withdrawing a release.** Put an empty `YANKED` file into its directory and rescan: `latest` falls back to the
  previous version. Apps already on the withdrawn version are not downgraded; ship a fix as a higher version.
- **Stopping updates at once.** `[client_update] enabled = false` on the Middle Office host (restart kunlun-system) or on the Gateway host
  (restart the gateway), or `YANKED` in every version directory.
- **Bandwidth.** At most `max_downloads` (4) files stream at once, each connection at most `max_bytes_per_sec`
  (4 MiB/s), so the Middle Office host's uplink carries at most about 16 MiB/s of updates; lower them if trading latency suffers.
- Never place a package that was handed out (with `certs/ca.pem` or a filled `.env`) under the root: a manifest that
  lists `.env`, `ca.pem` or `certs/*.pem` is refused. pack-client writes the version directory before it adds the CA
  and `.env` to the package, and checks that the copy holds no `*.pem` and no `.env`; the release's `connection.env`
  is part of it, so an update moves installed Apps to the connection of the release profile, never to another CA.

### 2.10 Trading calendar (kunlun-quote)

kunlun-quote on the Trading Platform host owns the A-share trading calendar: it stores every version in its database and pushes the
calendar to order (K19, loopback) and to account (K30, from the Middle Office host), which swap it in without a restart
([architecture §4.11](architecture.md#411-a-share-trading-calendar-kunlun-quote); keys in
[configuration §14.15](configuration.md#1415-calendar-a-share-trading-calendar), §5.11 and §4.15). With
`crawl = true` it also crawls the SSE holiday notices and checks them against the SZSE month calendar, at the
`sse_list_url`, `sse_base_url`, and `szse_month_url` you configure (no defaults; see [Data sources](#data-sources)).
The templates turn the calendar on without crawling: quote `[calendar] enabled = true` with `crawl = false` (the
holiday file is imported and served), `[registry.subscribers.account]`, and `[admin_query]`; order and account
`[calendar] source = "quote"`. `cna_holidays.txt` stays on the Middle Office host and the Trading Platform host as the fallback.

#### Before crawling: reach the exchange sites from the Trading Platform host

The crawler sends a few requests a month (about 15 a day from 10 December until next year is applied), never during
the trading session except a manual check, with its own `User-Agent` (default
`kunlun-quote/<version> (trading-calendar; +https://github.com/fatfingererr/kunlun)`). Check each configured site once
from the Trading Platform host with the same `User-Agent`: the list page answers `200`, and the month calendar answers JSON whose `data`
lists the days of the month with `"jybz":"0"` on the closed ones (any published month will do). On a timeout, a
`403`, or a verification page, the crawler fails the same way; until the sites can be reached, keep `crawl = false`
and add each year with `POST /admin/calendar/import` (below). The Middle Office host needs no new firewall rule: K30 reaches the Trading Platform host's
9130 like K18.

#### Deployment order

Deploy after 15:30 on a trading day (after the session, away from the 09:29 release of account's off-hours queue):

1. **The Trading Platform host** (the gateway host in the two-host layout): kunlun-quote. Its first start with the calendar applies
   migration 3 (`_quote_migrations`), imports each year of its holiday file (`quote.calendar: file.imported`), and
   logs `calendar="version=… years=[…] provisional=[…] loaded=true crawl=true"` in its startup banner. The startup run
   follows `startup_delay_s` (300 s) later when this year or, from November on, next year has no applied version
   (on a trading day between 09:00 and 15:30 it waits until 15:30); `POST /admin/calendar/check` runs it at once.
2. **The Trading Platform host**: kunlun-order. It declares the calendar on K19 at start and logs `order.calendar: applied version=…`.
3. **The Middle Office host** (the proxy host): kunlun-account (the launcher group, or its unit). It subscribes over K30 and logs
   `account.calendar: applied version=…`.

quote goes first: a kunlun-quote without the calendar answers without one, and order and account then keep their cache
or holiday file. After the first run, `GET /admin/calendar` shows last year applied from its notice, the years of the
holiday file whose notice has the same dates as `source = sse` with `replaced_source = file` (the calendar version does
not change for that), next year `missing` with its provisional 1 January until its notice is out, and `next_run_us` at
the next scheduled run.

#### Checking the calendar

On the Trading Platform host:

```bash
curl -s http://127.0.0.1:9131/admin/calendar | jq '{calendar_version, sha256, years, pending, alerts, last_run, next_run_us}'
curl -s http://127.0.0.1:9131/metrics | grep kunlun_quote_calendar_          # version, year_applied, pending, fetch_total, alerts
curl -s http://127.0.0.1:9131/admin/subscriptions | jq '.'                     # order-cna and account with features ["calendar"]
ls /opt/kunlun/data/quote/calendar/                                           # cna.json, cna_holidays.generated.txt
```

**The three services hold the same calendar** when they show the same version and `sha256`:

```bash
# Trading Platform host: quote and order (order has no /metrics: its log and its cache file)
curl -s http://127.0.0.1:9131/admin/calendar | jq -r '"\(.calendar_version) \(.sha256)"'
jq -r '"\(.version) \(.sha256)"' /opt/kunlun/data/order/calendar/cna.json
journalctl -u kunlun-order | grep 'order.calendar: applied' | tail -1
# Middle Office host: account (origin "quote", link_up true)
curl -s 'http://127.0.0.1:9100/admin/query?type=summary' | jq '.offhours_queue.markets.cna.holidays.calendar'
jq -r '"\(.version) \(.sha256)"' /opt/kunlun/data/account/calendar/cna.json
```

With the development scripts the logs are `logs/order.log` (gateway host) and `logs/proxy.log` (proxy host, the launcher group).
`counters.calendar_version` in account's summary carries the same version.

What to watch on the Trading Platform host: `kunlun_quote_calendar_alerts{level="error"}` above 0, `kunlun_quote_calendar_pending`
above 0 (a decision waits), `kunlun_quote_calendar_next_year_applied` still 0 from 15 December, and the log lines
`quote.calendar: alert event=… level=…` (one per event, level, and day). The alert events and their rules are in
[configuration §14.15](configuration.md#1415-calendar-a-share-trading-calendar).

#### Administrator actions

Every action is on quote's admin port (loopback, the Trading Platform host), answers with the full status, and reaches order and account
at once. `actor` and `reason` are recorded (defaults `admin`, `manual`):

```bash
curl -s -X POST http://127.0.0.1:9131/admin/calendar/check                                         # run the crawler now (409 while a run is in progress)
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/apply?year=2027&revision=2&actor=ops&reason=checked'   # decide a pending version (pending[])
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/reject?year=2027&revision=2&actor=ops&reason=wrong'
curl -s -X POST http://127.0.0.1:9131/admin/calendar/override \
  -d '{"date":"2027-07-21","closed":true,"actor":"ops","reason":"typhoon closure"}'               # close (or reopen with "closed":false) one weekday
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/override/revoke?id=<overrides[].id>&actor=ops'
jq -Rs '{year: 2027, actor: "ops", text: .}' notice-2027.txt \
  | curl -s -X POST http://127.0.0.1:9131/admin/calendar/import --data-binary @-                 # the notice's text, or one date per line
```

A version waits for a decision when SZSE differs (`szse_mismatch`), cannot be reached (`szse_unavailable`), or a
notice changes an applied year (`adds_dates`, `removes_dates`): compare `pending[].added` and `removed` with the
notice and SZSE, then apply or reject it. `waiting_szse` needs nothing: every run tries again.

#### Adding a year by hand (fallback)

When the calendar cannot get a year in time (the sites unreachable, the notice published late, or the calendar off
somewhere), the holiday files carry it:

1. Add the year's weekday holidays (one `YYYY-MM-DD` per line; at least `YYYY-01-01` when the notice is not out yet)
   to **both** copies of `configs/quote/cna_holidays.txt`, on the Trading Platform host (quote, order) and the Middle Office host (account), with the
   same contents (`sha256sum configs/quote/cna_holidays.txt` on both hosts).
2. The Middle Office host: `curl -s -X POST 'http://127.0.0.1:9100/admin/queue/reload'` (or `SIGHUP`). account applies the file at
   once for every year its calendar does not cover; the summary's `holidays.last` shows the new last date.
3. The Trading Platform host, after 15:30: restart kunlun-order and kunlun-quote; they read the file only at start. kunlun-quote with its
   calendar on imports the year as a `file` version (when its calendar has no applied version of that year) and pushes
   the new calendar to order and account.

When the year's SSE notice is out, the crawler adopts the `file` version by itself: the same dates with SZSE agreeing
replace it with an `sse` version (`replaced_source = file`, the calendar version unchanged); the same dates while SZSE
has not published or cannot be reached leave it as it is until a later run; a notice that only adds dates (for example
to a file that held 1 January alone) is applied as a new version once SZSE agrees (`waiting_szse` until then); a notice
that removes a date, or an SZSE calendar that differs, leaves a pending version for an administrator
(`calendar.mismatch`). While kunlun-quote's calendar runs, `POST /admin/calendar/import` of the notice is the quicker
manual path: checked, applied at once (`source = import`), and pushed without any restart.

#### Rollback

- **Turn the calendar off, keep the binaries**: quote `[calendar] enabled = false`, order and account
  `[calendar] source = "file"`, then restart quote and order on the Trading Platform host (after 15:30) and account on the Middle Office host. The
  holiday files decide alone again, so they must cover the coming year. quote keeps its calendar rows for a later
  return; `[admin_query] enabled = false` would only stop the status queries.
- quote alone off: order and account keep their cached calendars for the years they cover and the holiday files for
  the others, until they are set to `file` too.
- **An older kunlun-quote binary** refuses the store once migration 3 is applied (exit code 6): delete the row
  `version = 3` from `_quote_migrations` first (configuration §14.15).

### 2.11 Risk control (kunlun-account)

account on the Middle Office host checks every order of a tracked market against the account's risk plan of the day: a trading limit
per currency and inventory levels per symbol, set by managers in the manager-app (`风控`) and kept by kunlun-system
([architecture §4.12](architecture.md#412-risk-control-kunlun-account-libskunlun-risk); keys in
[configuration §4.16](configuration.md#416-risk-risk-engine) and §7.18). Each market has its own mode: `off`
(unchecked), `shadow` (checked and recorded, never refused), `enforce`. The templates run A-shares in `shadow` and FX
`off`. No new port is needed: the baseline travels on K7 and the settings in the `trading` view.

#### Deployment order

Deploy after 15:30 on a trading day, so that the next risk day (08:00) finds every piece in place:

| Step | Component | Why |
|---|---|---|
| 1 | kunlun-data (Middle Office host) | It carries the `kunlun_system` tables `risk_setting_event` and `risk_baseline` (migration `0002_risk`); kunlun-system refuses a kunlun-data without the schema version it expects (9203) |
| 2 | kunlun-system (Middle Office host) | `risk.*` operations, `risk_baseline` answers, `risk` publications. An earlier account never asks for a baseline; it acknowledges a `risk` publication `rejected` and keeps its view, which changes nothing for it |
| 3 | kunlun-dispatch (Middle Office host) | Decodes query kind 10 and passes it to account (an earlier one answers `Reject 4005`) |
| 4 | Trading App (and SDK clients) | Reads the risk plan, shows the risk columns of `计划`, describes 5015–5019 in Chinese; publish it through the update channel (§2.9) before any market is set to `enforce`, since an earlier App shows the new codes as unknown. An App meeting an earlier server gets no plan for kind 10 (a refusal or no answer) and shows no risk columns |
| 5 | Manager App | The `风控` page (`risk.*`, `risk.changed`) |
| 6 | kunlun-account (Middle Office host), with `[risk]` | Starts taking baselines, recording, and answering kind 10. Its `[risk]` needs this release: an earlier binary refuses the section (exit code 2), so the configuration and the binary change together. account and dispatch come from the same release (§10) |

After step 6, the account log shows `account.risk: engine.on` and, at the next 08:00 (or at once when the day is
due), `account.risk: baseline.request` and `baseline.applied`; `GET /admin/query?type=summary` shows `risk.shards[].day`
and `ready = true`.

#### From `off` to `shadow` to `enforce`

1. **`shadow`** (the templates' A-share setting). The engine does everything except refuse: every refusal it would
   answer is logged on the Middle Office host as `account.risk: shadow.would_reject shd=… acct=… order=… stage=… market=… code=…
   text="…"` and counted in `risk_shadow_would_reject`. Watch it for one or two trading days:
   - the codes and accounts of `shadow.would_reject` (`journalctl -u kunlun-account | grep shadow.would_reject`, or
     `logs/proxy.log` under the development launcher); `5016` on symbols an account does not hold means a manager
     must set an upper level before `enforce`;
   - the baseline against the position service: an account's `base_cash` and `base_qty` in
     `/admin/query?type=risk&account=<full_account>` against the manager-app's PnL page (cash and positions at 08:00);
   - `account.risk: reconcile.mismatch` after a restart (one per order the engine and the order cache disagree on).
     After the first start with `[risk]`, A-share orders still working from before are reported `missing_in_engine`
     once; that is expected.
2. **`enforce`**: set `mode = "enforce"` in `[risk.markets.cna]` and restart account after 15:30 (the change takes
   effect at restart). Do the same for FX later, starting again from `shadow`.

#### Emergency switch

Set the market's `mode = "off"` (or `[risk] engine = "passthrough"` for every market) and restart account: orders pass
as without risk control, and kind 10 answers `4004` once no market is tracked. The engines' files stay and are used
again when a market is tracked once more. The settings stay in kunlun-system.

#### Before `enforce`: operating prerequisites

- **Fund the quote currencies of FX accounts.** The pool of a currency is that currency's cash at the baseline;
  EURUSD and GBPUSD need USD, USDJPY needs JPY. Without it the pool's limit is 0 and every opening FX order is refused
  with 5015. Allocate the cash from the fund bank (manager-app `划拨`).
- **Set upper levels for symbols to buy.** A symbol neither held at the day's baseline nor set by a manager has the
  levels `[0, 0]`: from the day a market is `enforce`d, buying it is refused with 5016 until a manager sets an upper
  level for the day. Use the `shadow` period's `5016` lines to find them; `unlisted_symbol = "allow"` lifts the check
  for such symbols as a temporary measure.
- **Fund the test accounts** of the development hosts: an account without cash has a limit of 0, and every buy is
  refused with 5015.
- The limits and levels a manager sets stay the account's settings from day to day until they are changed or set
  back to the defaults (`恢复默认`): every new risk day starts with them (the intraday funding adjustments belong to
  their day). A level given as 0 (a quantity of 0 or 0 %, an empty field in the manager-app) sets no level on its
  side.
- **After deploying this behaviour**, each account starts the next risk day with the settings it was written last,
  also when they were written on an earlier day (test settings included); check `kunlun-cli manager risk list` and
  reset what should not stay.

#### Defaults you may change

| Item | Default | Key | Note |
|---|---|---|---|
| A-share fee reserve | 0 | `[risk.markets.cna] fee_reserve_bp` | With a limit of 100 % used in full, the fees of the position service can leave a small negative cash; 10 (0.1 %) keeps them covered |
| FX margin | 5 % (20 times) | `[risk.markets.fx] margin_bp`, `margin_overrides` | Keep kunlun-system's `[risk.estimate.fx]` equal |
| Symbols not held and not set | `[0, 0]` | `unlisted_symbol = "allow"` (per market) | Temporary relief before managers set levels |
| Baseline retries | every 5 s | `baseline_retry_ms` | |
| Flush before forwarding | on | `fsync_before_forward = false` falls back to the shard timer's flush | Only if the added latency matters; a host crash can then lose holds of orders already sent |
| Archived log generations | 10 days | `retain_days` | |
| Shadow observation | one or two trading days | | Operations decide when to `enforce` |

#### Files and the `risk-wal` tool

Each shard's engine lives in `data/account/risk/shard-{n}/` (`/opt/kunlun/data/account/risk/` under systemd, inside
the units' `ReadWritePaths`): `risk-{generation}.wal`, `snapshot.bin`, and `archive/`; `data/account/risk/day.json`
holds the due risk day. They belong to no trading day and survive restarts and rollovers. Back them up with
`data/account/`; never delete them while account runs. A lost directory starts its engine empty: the holds of working
orders and the day's use are gone until the next risk day (the reconciliation reports the orders).

`bin/risk-wal` (in the release package; built from the crate `kunlun-risk`) reads a shard directory and never needs
the service:

```bash
risk-wal inspect data/account/risk/shard-1                      # snapshot (generation, last LSN, risk day, accounts), every log generation, torn tails, PROBLEM lines
risk-wal dump data/account/risk/shard-1 --from 1200 | jq -c .   # one JSON line per record: file, lsn, op, name, ts_us, record
risk-wal truncate data/account/risk/shard-1/risk-7.wal --at 1530           # shows what would be removed
risk-wal truncate data/account/risk/shard-1/risk-7.wal --at 1530 --yes     # removes the records from LSN 1530 on (stop account first)
```

Exit codes: 0 all well, 1 a problem found or the operation failed, 2 a usage error. When account logs
`account.risk: engine.open.failed` (damage in the middle of a log, an LSN gap, a damaged snapshot; the order gate then
refuses every order with 6000): stop account, `inspect` the shard, `dump` around the problem, `truncate` the damaged
tail at the first bad LSN (it may be the last good LSN + 1), start account, and read the `reconcile.mismatch` lines.
If the shard cannot be repaired at once, set the markets `off` (above) to trade without risk control. A torn tail
(the last record cut by a crash) needs nothing: the engine cuts it at start and logs `account.risk: wal.torn_tail`.

#### What to watch

| Signal | Meaning | Action |
|---|---|---|
| `account.risk: baseline.retry …` repeating after 08:00 | kunlun-system answered `not_ready` (kunlun-position has not acknowledged the morning's `funding` view) or `unavailable` (kunlun-position or kunlun-data not answering); tracked markets refuse new orders with 6000 | Check `system.risk: baseline.*` on the Middle Office host, kunlun-position's `/ready` and the directory's consumers (`/admin/directory`); the release of the off-hours queue waits meanwhile |
| `account.risk: baseline.refused` | kunlun-system refused the request (an earlier release, `[directory]` or `[position_query]` off, a day older than the one it holds) | Fix kunlun-system's configuration or release |
| `account.risk: day.unconfirmed` | A later-dated publication arrived that does not start a risk day, and no `scheduled` one did | Check kunlun-system's 08:00 publication (`/admin/directory`); after a restart, account takes the date of any publication it applies within its first minute (the restored last-applied one included) as the due day |
| `account.risk: engine.failed`, `engine.open.failed` | The engine's log could not be written or read | See above; the engine stays failed until account restarts |
| `account.risk: reconcile.mismatch` | The engine and the order cache disagree on an order after a restart | Compare with the order cache (`/admin/query?type=orders&account=<full_account>`); nothing is corrected automatically |
| `shadow.would_reject` | A refusal in `shadow` mode | Review before `enforce` |
| Counters `risk_baseline_retries`, `risk_engine_errors`, `risk_reconcile_mismatches`, `risk_shadow_would_reject` | In `counters` of the summary | Alert on `risk_engine_errors` above 0 and on retries after 08:05 |
| `/ready` → `risk_markets` | Each market ready (`true`) or waiting | A tracked market `false` after 08:05 needs the checks above |
| kunlun-system `system_risk_baselines_total{result="not_ready"\|"unavailable"\|"refused"}`, `system_risk_funding_adjustments_total{result="failed"}` | Baseline answers and funding adjustments that failed | Check kunlun-position and kunlun-data |

### 2.12 Tasks (kunlun-system)

kunlun-system on the Middle Office host keeps the funds' tasks (任务): what a manager asks some accounts of a fund to hold in one
symbol by a deadline, judged every day at 08:00 Asia/Shanghai from the positions at the open
([architecture §4.13](architecture.md#413-tasks-kunlun-system); keys in
[configuration §7.19](configuration.md#719-tasks-tasks-of-the-funds)). Managers write them in the manager-app
(`任务`); the trading App shows each account its own (`任务` tab, query kind 11). No new port is needed: the
operations travel on K24, the tasks reach account in the `trading` view (K7), and the evaluation reads kunlun-position
over K27. `[tasks]` is off in the templates.

#### Deployment order

The `tasks` of the `trading` view are part of the view's digest. An account service that predates them drops the
field, computes another digest, refuses the whole publication, and keeps its last one, so it would also miss new
accounts, status changes, markets, and risk settings. Every account service must therefore run this release before
`[tasks] enabled = true`. A view without tasks has the same digest as before, so every step below is safe on its own:

| Step | Component | Why |
|---|---|---|
| 1 | kunlun-data (Middle Office host) | It carries `kunlun_system` schema version 3 (`task`, `task_account`, `task_revision`, `task_eval`; migration `0003_task`); kunlun-system of this release refuses an older one (9203) |
| 2 | kunlun-system (Middle Office host), `[tasks] enabled = false` | The `task.*` operations answer E4004 `not_available`; no publication carries `tasks`, so every account accepts its views |
| 3 | kunlun-dispatch (Middle Office host) | Decodes query kind 11 and passes it to account (an earlier one answers `Reject 4005`) |
| 4 | kunlun-account (Middle Office host), **every instance** | Keeps the `tasks` of each entry, answers query kind 11 (`4004` until a view is applied) and sends Notification kind 7. Must be in place before step 5 |
| 5 | kunlun-system: `[tasks] enabled = true`, restart | Evaluations start, and the next publication (a `task` one, or the 08:00 one) carries the tasks; `GET /admin/tasks` answers 200 |
| 6 | Trading App (and SDK clients), through the update channel (§2.9) | The `任务` tab. An earlier App shows no tasks and is not otherwise affected |
| 7 | Manager App (the shell rebuilt with this release) | The `任务` page, the fund's `任务` tab, `查看任务` on the accounts page |

The launcher starts data → position → account → dispatch → reply, so steps 1–4 can be one restart of the Middle Office host
group with `[tasks]` still off; step 5 is a second restart of kunlun-system alone, after checking that every account
service runs the release and acknowledges the newest publication (`/admin/directory`).

#### Checking

```bash
curl -s http://127.0.0.1:7779/admin/tasks | jq '{enabled, timezone, evaluate_at, clock, today, next_run_us, current, last_run, gave_up, assignments}'
curl -s http://127.0.0.1:7779/metrics | grep -E 'system_task|system_tasks_open|result="task"'
curl -s http://127.0.0.1:7779/admin/directory | jq '.consumers'   # every account acknowledges the newest generation
```

- `clock` must be `"system"`: `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` is a test hook and is never set on a host.
- After the first 08:00 with tasks: `last_run.day` is today, `failed` is empty, and `late` is false;
  `kunlun-cli manager task get <task_id>` shows each account's `last_eval` of today, and `kunlun-cli` `tasks` (signed
  in as one of the accounts) answers status 0 with the task.

#### Operating

- **A missed or failed evaluation.** Groups whose position read or write failed are tried again every `retry_ms`
  (60 s) until the day ends, then given up (`system.tasks: eval.gave_up`). Once kunlun-position answers,
  `POST /admin/tasks/evaluate` runs the day at once; it judges only the assignments the day has not judged, so it is
  safe to repeat. A day kunlun-system was down for entirely is not judged afterwards (its figures at the open are
  gone); the next day judges the assignments as usual. A run that starts more than 60 s after 08:00 (for example the
  start-up catch-up) marks its rows `late`.
- **Closing accounts and funds.** Closing an account removes it from every task (one revision `op = system`, reason
  `account_closed`); closing a fund removes its tasks (`fund_closed`). This happens with `[tasks]` off too.
- **History.** `task_revision` and `task_eval` keep every write and every judgement for good; back them up with
  `kunlun_system`.

#### Rollback

1. Set `[tasks] enabled = false` and restart kunlun-system: the operations answer E4004 and the evaluation stops.
2. **Publish once** (the manager-app's publication page, or wait for 08:00), so that the newest `trading` view
   carries no tasks, and check that every consumer acknowledged it.
3. Only then may an account service go back to an earlier release; one that meets a view with tasks keeps its last
   publication until a view without them arrives.

The tables stay; turning `[tasks]` on again continues with the same tasks (a day passed while it was off is not judged
afterwards).

#### What to watch

| Signal | Meaning | Action |
|---|---|---|
| `system_task_eval_runs_total{result="partial"\|"failed"\|"abandoned"}`, `system_task_eval_failed_groups` above 0 after 08:05 | Groups not read or not written (kunlun-position or kunlun-data not answering) | Check kunlun-position's `/ready` and the store mode; `POST /admin/tasks/evaluate` once they answer |
| `system.tasks: eval.gave_up day=… groups=…` | The day ended with groups not judged | Those assignments are judged again from the next day; nothing to repair |
| `system_task_eval_last_day` not today after 08:05 | No run today | `/admin/tasks` (`next_run_us`, `clock`); with `catchup_on_start = false` a start after 08:00 skips the day |
| `system.tasks: view.truncated account=…` | An account has more tasks than `max_per_account_view` | Remove finished tasks, or raise the limit |
| An account service refusing publications after `[tasks]` was turned on | It runs an earlier release | Turn `[tasks]` off, publish once, upgrade the account, turn it on again |

### 2.13 Instrument master (kunlun-quote, kunlun-data, gateway)

kunlun-quote on the Trading Platform host builds the daily A-share instrument master (商品档: names, boards, status, previous close, price
limits, order sizes) on every trading day: a pre-open version at 08:00 Shanghai time with limits it computes from the
previous close, a confirmation with the source's own values at 09:20, retries until 15:00
([configuration §14.17](configuration.md)). Each version goes into its primary store (`quote_instrument_day`,
`quote_cna_instrument`, migration 4) in one transaction, the newest three ready days are kept, and the gateway is told
over K22. kunlun-data on the Middle Office host reads the master from the quote database (`[instruments]`, the same grant as the bar
pages); the gateway serves it to clients (`0x23`, K23) and tells every logged-in client of each version (market notice
kind 6); kunlun-system answers the manager-app's `instrument.days` and `instrument.list` over K12. It is reference data:
no order is refused because of it, and `instruments.toml` stays the trading settings. No new port is needed. The
templates read recorded lists (`source = "file"`, `exdiv = "file"`); the vendor sources (`eastmoney` with its
ex-dividend list, `sina`) need the endpoints you configure in `[markets.cna.instruments.eastmoney]` and
`[markets.cna.instruments.sina]` and a build with the cargo feature `cn-vendor-sources`
([Data sources](#data-sources)); the Trading Platform host then needs access to each of them.

#### Before deploying: reach the sources from the Trading Platform host

Check each configured instrument-master endpoint once from the Trading Platform host (each answers `200` with a small JSON body), and
the clock of the Middle Office host and the Trading Platform host (`chronyc tracking`; it must be synchronized, §6, because the schedule runs on Shanghai
wall time). When the primary's endpoint cannot be reached, run with `source = "sina"`, `fallback = "none"`,
`exdiv = "none"`, and `confirm_at = ""` (all limits computed, no ex-dividend correction) until it can. With a MySQL quote store, check that
kunlun-data's account reads it: `SHOW GRANTS FOR 'kunlun'@'%';` must list `SELECT ON kunlun_quote.*` (§2.5).

#### Deployment order

Every component can be upgraded and rolled back on its own: an older App never sends `0x23` and ignores notice kind
6; a newer App against an older gateway gets `4004` and shows codes alone; an older gateway skips kunlun-quote's
`instruments` events; an older kunlun-data answers the new query kinds with an error, which the gateway answers as
`unavailable`.

| Step | Component | Action and check |
|---|---|---|
| 0 | Middle Office host and Trading Platform host | Clocks synchronized; the Trading Platform host reaches the three sources (above) |
| 1 | kunlun-quote (Trading Platform host) | A release with the instrument master applies migration 4 at start (`kunlun-quote db-check` lists it). Run a day with `[markets.cna.instruments] enabled = false`, then set `enabled = true` and restart: `GET /admin/instruments` shows today's header and the next run; after 08:00 on a trading day the day is `ready` |
| 2 | kunlun-data (Middle Office host) | `[instruments] source = "mysql_cross_db"` (the template; `sqlite_file` only when kunlun-quote runs on the same host); `/ready` shows `instruments.ok: true` and `schema_version` 4 or higher |
| 3 | gateway (Gateway host) | `[instruments] enabled = true` (the template), with `[market]` on for the notices; `data_addr` as `[bars]` |
| 4 | kunlun-system (Middle Office host) | The release serves `instrument.days` and `instrument.list`; no setting |
| 5 | SDK and `kunlun-cli` | `kunlun-cli` REPL `instruments` (pages through the gateway) and `kunlun-cli manager instrument days` / `instrument list --all` (through kunlun-system) |
| 6 | Trading App, through the update channel (§2.9) | Reads the master at login, at 08:10, on each notice; `商品` columns read `名称 (代码)`. The App needs no setting |
| 7 | Manager App (the shell rebuilt with this release) | The `商品档` page and the `名称 (代码)` labels. It needs no setting |

#### Checking

```bash
curl -s http://127.0.0.1:9131/admin/instruments | jq '{enabled, today, next_run_us, last_error, breaker, days: [.days[] | {trading_day, status, rev, phase, rows, limit_computed, mismatch, attempts, last_error}]}'   # the Trading Platform host
kunlun-quote instruments status --config /opt/kunlun/configs/quote/quote.toml                                                 # the Trading Platform host
kunlun-quote instruments show 600519 --config /opt/kunlun/configs/quote/quote.toml
curl -s http://127.0.0.1:9111/ready | jq '.instruments'                                                                       # the Middle Office host
curl -s http://127.0.0.1:9131/metrics | grep -E 'kunlun_quote_instrument_'
```

- On a trading day after 08:00 today's day is `ready` with about 5,300 rows over the four boards (`rows`, the
  `board_counts`); after 09:20 its phase is `confirmed` and `mismatch` counts what the confirmation changed.
- The gateway's stats line counts `instruments_requests_ok`; its log says `gateway.market: instruments.published` for
  each version.

#### Operating

- **A fetch by hand** (after a failed day, or to publish now): `POST /admin/instruments/fetch?market=cna&phase=preopen`
  on the Trading Platform host's admin port, or `kunlun-quote instruments fetch [--phase confirm] [--force]`; it answers once the version
  is published (phase `manual`) and the gateway tells its clients. `force` fetches on a day that does not trade. The
  manager-app has no fetch button: its `重新读取` only reads again.
- **The industries** of the shares (the trading App's `查询` finds shares by them) come from a source of their own:
  `industries = "sina"` with `node_url` and `tree_url` of `[markets.cna.instruments.sina]`, read at 16:30 on the first
  trading day after a start and then every 7 days; `"none"` (the default) leaves them to the list, and Sina's list has
  none. To have them at once: `POST /admin/instruments/industries`, or `kunlun-quote instruments industries` (some 170
  requests, three to five minutes); the newest ready day gets its next revision and the gateway tells its clients. An
  App before this release skips the field; an App against an older gateway keeps the industries it has.
- **A failed day.** Every attempt failed until 15:00 (`quote.instruments: gave_up`, `last_error` on the day): clients
  keep the newest ready day and hide its previous close and limits; fetch by hand once the source answers.
- **The sources block.** Three failed pages or a blocking status (`403`, `429`, `456`) open the primary's breaker and
  the pre-open attempt goes to Sina (all limits computed); raise `min_interval_ms` when it happens repeatedly.
- **Rules change.** A new price-limit rule of the exchanges is a change of `[markets.cna.instruments.limits]`; the next
  version uses it.

#### Rollback

Set kunlun-quote's `enabled = false` (nothing is fetched; stored days stay readable), the gateway's `[instruments]
enabled = false` (`0x23` answers `4004`, the Apps show codes alone), or kunlun-data's `[instruments] source = "none"`
(pages `unavailable`, `instrument.*` E4004). Migration 4 needs no undo: an earlier kunlun-quote ignores the two tables.

#### What to watch

| Signal | Meaning | Action |
|---|---|---|
| `kunlun_quote_instrument_day_status` not `2` (ready) after 08:15 on a trading day | No version yet | `GET /admin/instruments` (`last_error`, `breaker`, `next_try`); check the Trading Platform host's outbound access |
| `quote.instruments: gave_up` | The day has no version | Fetch by hand when the source answers |
| `quote.instruments: fallback` | The primary failed; the version came from Sina with computed limits | Check Eastmoney's reachability; the confirmation at 09:20 brings the source's limits when it answers |
| `quote.instruments: mismatch`, `kunlun_quote_instrument_mismatch` | The confirmation changed rows of the pre-open version | Expected on ex-dividend days and new listings; many rows on an ordinary day point at the pre-open computation |
| `quote.instruments: rows.changed` | The row count moved more than `max_change_pct` from the previous ready day | Check `board_counts`; a version under `min_rows` is never published |
| `kunlun_quote_instrument_name_outside_gb2312` above 0 | Names with characters outside GB2312 | The trading App's font may lack them; they still show as text |
| kunlun-data `instruments_source_ok` 0, `data.query: instruments.source.unavailable` | kunlun-data cannot read the quote database | The grant, the schema version, kunlun-quote's MySQL |

## 3. Ports and Firewall

| Port | Service | Bind | Allowed Sources | Link |
|---|---|---|---|---|
| 8888 | gateway | `0.0.0.0` | Internet | K1 |
| 8889, 8890 | gateway backup ports (`[gateway] backup_ports`) | `0.0.0.0` (the host of `bind`) | Internet, as 8888 | K1: the same service as 8888 |
| 8080 | dispatch relay | `0.0.0.0` or the Middle Office host's address | Gateway host only, also checked by `[relay] allowed_peers` | K2 |
| 8081 | dispatch DMA listener, only with `[dma] enabled = true` (off by default: nothing listens) | `0.0.0.0` or the Middle Office host's address | DMA clients on a trusted network only; plain TCP unless `[dma.tls]` is enabled | K3 |
| 4880 | reply intake | `0.0.0.0` or the Middle Office host's address | Trading Platform host only, also checked by `[intake] allowed_peers` | K6a |
| 9999 | order | `0.0.0.0` or the Trading Platform host's address | Middle Office host only, also checked by `[order] allowed_peers` | K5, K8 |
| 9130 | quote listener | `0.0.0.0` or the Trading Platform host's address | Middle Office host and Gateway host only, also checked by `[listener] allowed_peers` (order uses loopback) | K18, K19, K22, K30; admin queries `0x1A` (K31 from system) |
| 9131 | quote admin endpoint | `127.0.0.1` | — | `/health`, `/ready`, `/metrics`, `/admin/*` |
| 7777 | system | `127.0.0.1` | — | K7, K10, K25, K26 |
| 7778 | system manager listener | `0.0.0.0` | Gateway host only (the gateway relays manager-app connections), also checked by `[manager] allowed_peers`; loopback for tools on the Middle Office host | K24 |
| 7779 | system admin endpoint | `127.0.0.1` | — | `/health`, `/ready`, `/metrics`, `/admin/store`, `/admin/directory`, `/admin/launcher`, `/admin/emergency/*`, `/admin/client-update`, `/admin/announcements` (`kunlun-system announce` on the Middle Office host, §4) |
| 7780 | system client-update listener | `0.0.0.0` | Gateway host only (the gateway relays the trading App's update connections), also checked by `[client_update] allowed_peers`; loopback for tools on the Middle Office host | K29 |
| 9101 | account K4 | `127.0.0.1` | — | K4 |
| 9100 | account admin endpoint | `127.0.0.1` | — | `/healthz`, `/ready`, `/admin/query` |
| 9102 | dispatch report ingress | `127.0.0.1` | — | K6b |
| 7700 | dispatch admin endpoint | `127.0.0.1` | — | `/health`, `/ready`, `/metrics`, `/admin/*` |
| 9110 | data K11 intake and queries | `0.0.0.0` in the templates; `127.0.0.1` when no other host connects | Gateway host only (K23 bar and instrument master pages; the Trading Platform host as well for optional cross-host log senders), also checked by `[ingest] allowed_peers`; the system store answers loopback only (`[system_store] allowed_peers`) | K11, K12, K13, K17, K23, K28 |
| 9111 | data admin endpoint | `127.0.0.1` | — | `/health`, `/ready`, `/metrics` |
| 9120 | position intake | `127.0.0.1` | — (`[intake] allowed_peers`) | K14 (reply), K15 (dispatch), K16 (launcher probe), K27 (system) |
| 9121 | position admin endpoint | `127.0.0.1` | — | `/health`, `/ready`, `/metrics`, `/admin/*` |
| 3306 | MySQL (database host) | Database host | Middle Office host and Trading Platform host only | kunlun-data (`kunlun`, `kunlun_system`), kunlun-quote (`kunlun_quote`) |
| Ports of the configured sources (outbound) | K-line sources, exchange bars and sites, instrument master sources | — | From the Trading Platform host only | K21: kunlun-quote's requests to the data sources you configure ([Data sources](#data-sources)): the K-line chain, the after-close revision of the Shanghai bars (`[markets.cna.revise]`) and `bars-refetch --source sse`, the trading calendar's sites (§2.10), the instrument master's endpoints (§2.13). None with the templates |

Configure the firewall as default-deny with explicit allow rules. Service-level source validation provides defense in depth. See example rules in
[`deploy/README.md` §9](../deploy/README.md#9-minimum-firewall-rules).

The gateway listens on 8888 and on its backup ports 8889 and 8890 (`[gateway] backup_ports`, one gateway process; it
does not start unless every port is free); each port serves trading, update and manager connections alike, under one
connection limit and one blocklist. Open all three inbound on the Gateway host: the trading App, the manager App and kunlun-cli
try 8889 and 8890 by default when 8888 cannot be connected to. Updates add one inbound rule on the Middle Office host (Gateway host → Middle Office host:7780) and
nothing more on the Gateway host.

## 4. Startup and Shutdown Order

**Start Trading Platform host → Middle Office host → Gateway host**:

1. **Trading Platform host: quote → order**. quote first, so order's K19 subscription finds it (order retries if it does not; resting
   A-share orders simply wait for bars) and the trading calendar is there for order and account (until it answers,
   they use their cached calendar or holiday file). order need not wait for reply: reports are journaled first, and K6a
   reconnects and retransmits in the background.
2. **Middle Office host: system → data → position → account → dispatch → reply**.
   - system first listens on 7777 for sequence ranges and control traffic, and binds its manager listener (7778), its
     client-update listener (7780, which scans the release root in the background) and administration interface
     (7779). Its store connects to kunlun-data once the launcher started it and loads the
     manager state; until then manager logins are answered 6100 `degraded` and no directory is published. Once
     loaded, it publishes a missed publication time (`[directory] catchup_on_start`).
   - data listens on 9110 and 9111 and connects to the database in the background; the launcher continues as soon as 9110 accepts connections, even while the database is unreachable.
   - position listens on 9121 at once, recovers its state and reads reply's FIX log, then listens on 9120; the launcher continues once 9120 accepts connections.
   - account listens on 9101, requests an order_id range from system, subscribes to control, connects to order over K5, and subscribes to kunlun-quote's trading calendar over K30. With `[risk]` it reopens each shard's risk engine from `data/account/risk/`, compares it with the order cache, and asks system for a missing risk baseline (K7); a tracked market accepts new orders once the baseline is in place (§2.11). The tasks of its last-applied `trading` view answer query kind 11 at once (§2.12).
   - dispatch connects to account over K4 (and to position over K15) and listens on 9102 and 8080.
   - account, dispatch and position start from their last-applied directory files and subscribe at system (K7, K25,
     K26); a publication they lack is pushed at once.
   - reply requests a reply_seq range from system, connects to dispatch over K6b (and to position over K14), and only then listens on 4880. order reports therefore enter only after downstream is ready.
   - In launcher mode, system starts services in this order and probes readiness over TCP. Separate-unit mode uses systemd `After=` ordering.
3. **Gateway host: gateway**. Before dispatch is ready, client login receives `6003` and may retry with backoff. It subscribes
   at kunlun-quote with an empty set at once (declaring the `instruments` feature with `[instruments]`) and asks
   kunlun-data for bar and instrument master pages only when clients request them.

A connection kind that the gateway relays to the Middle Office host (the manager connection `0x02`, the update connection `0x03`)
needs the Middle Office host's service in place before the gateway, and the clients that send it come last (§2.9).

**Stop Gateway host → Middle Office host → Trading Platform host**: block new clients first, let the Middle Office host drain and persist in reply → dispatch → account → position → data → system order,
then stop order, then quote (it announces `shutting_down` to its subscribers and flushes its store). data stops after account, dispatch, and position so that their last audit records and positions are stored. On SIGTERM, each service stops intake, drains, and persists according to `[shutdown] grace_ms` / `drain_ms`.

**Announcing a stop.** The clients learn of a stop only from a system announcement sent before it: the gateway sends
them nothing when it stops, and dispatch's `ServiceShutdown` (notice kind 5) cannot reach them once the gateway is
down. Announcements are created on the Middle Office host only, with `kunlun-system announce` over kunlun-system's loopback
administration interface, while kunlun-system and kunlun-dispatch run. Before the stop, announce the maintenance with
`--until-restart` (kunlun-system ends it at its next start, and reconnecting Apps take it down) and wait about five
seconds for the Apps to show it; after the start, end the maintenance notices still in force and announce
`maintenance_done`. A refused or unacknowledged announcement never holds up the stop. Commands:
[`deploy/README.md` §7.1](../deploy/README.md#71-announcing-a-stop). In the two-host layout
`scripts/dev/start-proxy-host.sh --announce` does all of it around the restart of the proxy host, and the gateway
host, which runs no kunlun-system, announces through the proxy host with `scripts/dev/announce.ps1`
([operations/release-trading-app.md §2.6](operations/release-trading-app.md#26-deployment-order)).

Incorrect ordering does not lose data: connections reconnect automatically, while orders and reports remain in outboxes, journals, and WALs. It only delays readiness.

## 5. system Launcher and systemd

| Mode | Setting | Units Enabled on the Middle Office host | Characteristics |
|---|---|---|---|
| Launcher (default) | `[launcher] enabled = true` | `kunlun-system` | One unit manages the group; child output joins system's journal; kunlun-data is started again after a crash (§2.8), the other children only log an unexpected exit |
| Separate units | `[launcher] enabled = false` | `kunlun-system`, `kunlun-data`, `kunlun-position`, `kunlun-account`, `kunlun-dispatch`, `kunlun-reply` | systemd restarts and exposes logs for each service independently; `kunlun-data.service` does not restart after exit codes 2 and 6 (`RestartPreventExitStatus=2 6`), the launcher's rule |

- The launcher searches `{working directory}/bin`, the system executable's directory, `target/release`, then `target/debug` for child executables and starts them with `--config <[launcher.<svc>] config>`. Configuration paths are relative to the working directory.
- kunlun-quote and kunlun-order on the Trading Platform host always run as their own units (`kunlun-quote.service`, `kunlun-order.service`); the launcher manages the Middle Office host only.
- `kunlun-system.service` uses `KillMode=mixed`: SIGTERM goes only to system, which shuts down children in sequence (reply, dispatch, account, position, data). `TimeoutStopSec` must cover `[shutdown_grace] ready_timeout_ms` and each child's `children_ms`.
- The launcher starts data → position → account → dispatch → reply. In separate-unit mode, `kunlun-position.service` is ordered `After=kunlun-data.service` and `kunlun-account.service` `After=` both. account and dispatch still run without data and only log throttled `[data_log]` warnings; everything runs without position. `kunlun-position.service` does not restart after exit codes 2 (configuration) and 3 (unusable state), which need an operator.
- Do not mix the two modes; their ports conflict.

## 6. Time Synchronization (NTP)

All three hosts **must** run NTP, preferably chrony against the same sources:

- Trading days, rollover, DAY expiry, Tag 34 reset, and ExecID dates use the system clock and market time zone. Clock disagreement causes account and order to disagree about the current trading day.
- FIX tags 52 and 60 use UTC timestamps; deduplication sets are retained by trading day.
- At Linux startup, system checks with `adjtimex`: an unsynchronized clock logs `clock.unsynced`, and offset above `[system] max_clock_offset_ms` (default 500 ms) logs `clock.offset.high`. Both are warnings, not startup blockers.
- The Trading Platform host: kunlun-quote judges whether a bar is complete by the source's clock (its HTTP `Date` header) and reports the
  difference to the local clock (`kunlun_quote_clock_skew_ms`, one warning when it grows large), while order's A-share
  entry window (09:15–14:55) and expiry deadline (15:30) and the freshness of pushed values use the local clock. A
  host clock off by tens of seconds shifts when orders are refused or expire and when values turn stale.
- The Middle Office host and the Trading Platform host: account's off-hours queue releases at 09:29 by the Middle Office host's clock, and order's acceptance time on the Trading Platform host
  decides the first bar a released order meets. The 60-second lead absorbs a disagreement of about 30 seconds; beyond
  that the orders miss the 09:30–09:35 bar (§2.7).

## 7. TLS

gateway K1 always uses TLS. Clients verify the gateway against a CA certificate file (`ca.pem`) that they
receive with their App package (as `certs/ca.pem`, next to the App's `connection.env`) or pass to `kunlun-cli
--ca`; clients prove their identity only with account and password, never with certificates. gateway → dispatch K2 uses plaintext on the private network; restrict access
to gateway through the firewall and `[relay] allowed_peers`.

### 7.1 Certificate selection

| `[tls] cert_path` and `key_path` | `dev_self_signed` | Result |
|---|---|---|
| Both set | any | **Fixed certificate**: the files are loaded at every start |
| Neither set | `true` | **Development mode**: a new CA and server certificate are generated at every start |
| Neither set | `false` | Startup fails |
| Exactly one set | any | Startup fails (configuration error) |

- An empty or whitespace-only path counts as unset. The templates read both paths from the environment
  (`cert_path = '${KUNLUN_TLS_CERT:-}'`, `key_path = '${KUNLUN_TLS_KEY:-}'`), so a host switches to the fixed
  certificate by setting the two variables in its `.env`; with both variables empty the behavior is development mode.
- Development mode keeps the private keys only in memory and writes the CA certificate to
  `{[logging] dir}/{dev_ca_file}` (`logs/gateway-dev-ca.pem`). **That CA changes on every restart**, so any
  client that was given it fails after the next restart; the gateway logs a warning saying so. Use it only for
  clients on the same machine.
- Every environment that clients on other machines connect to, test environments on a gateway host included,
  uses the fixed certificate.
- In production also set `dev_self_signed = false`: a missing `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY` then stops
  the gateway at startup instead of falling back to a development CA.
- Certificates load only at startup; restart the gateway after replacing them.

### 7.2 Files and where they live

The CA and the server certificate are created offline with `kunlun-secret tls-cert` (ECDSA P-256). Nothing on
a server ever signs a certificate.

| File | Content | Location | Mode |
|---|---|---|---|
| `ca.pem` | CA certificate (public) | The offline CA machine; `certs/ca.pem` of every trading-App and manager-App package and installation (never part of an update); `kunlun-cli --ca`; the build Mac's `~/kunlun-ca/ca.pem` while it packs a release | any |
| `ca.key` | CA private key | **Offline only** (and its backups). Never on the gateway host, never on a website, never in a package | `0600` |
| `server.pem` | Server certificate followed by the CA certificate | Gateway host, `/opt/kunlun/configs/tls/` | `0644` |
| `server.key` | Server private key | Gateway host only, `/opt/kunlun/configs/tls/` | `0640`, group `kunlun` |

`kunlun-secret` creates private keys with mode `0600` on Unix and never prints them. `*.pem` and `*.key` are
excluded by `.gitignore` and `.dockerignore`.

### 7.3 Create the CA (once, offline)

```bash
kunlun-secret tls-cert init-ca --name 'kunlun gateway CA' --out-dir ./kunlun-ca
kunlun-secret tls-cert show ./kunlun-ca/ca.pem          # subject, validity, SHA-256 fingerprint
```

- Writes `ca.pem` and `ca.key`; the default validity is 3650 days (`--days`).
- `--not-after <time>` ends the validity at a fixed time instead of after `--days` (the two exclude each
  other). `init-ca` and `issue-server` take the same values; a time that is not in the future is refused:

  | Value | End of validity |
  |---|---|
  | `YYYY-MM-DD`, e.g. `2027-01-31` | 23:59:59 UTC+08:00 of that day, i.e. `2027-01-31T15:59:59Z` |
  | RFC 3339 with an offset, e.g. `2027-01-31T23:59:59+08:00` or `2027-01-31T15:59:59Z` | That second (a fraction of a second is dropped) |
  | `ca` (`issue-server` only) | The same second as the CA |

- An existing `ca.pem` or `ca.key` is never replaced without `--force`. Replacing a CA that clients already
  trust disconnects all of them (§7.8).
- `show --json` prints the same information as a JSON array for scripts.
- **What the CA's end of validity means.** Clients verify with rustls (webpki): the trading App, the manager
  App, `kunlun-cli` and the SDK. They load `ca.pem` as a trust anchor and never check the CA certificate's own
  validity period; they check the server certificate's. A client therefore keeps connecting with an expired CA
  as long as the server certificate is valid, and stops the second the server certificate expires (a TLS error
  at login, reconnect or update check). The CA's end of validity still bounds everything: `issue-server`
  refuses an expired CA and never issues a server certificate that ends after its CA. To make a CA's date the
  moment clients stop connecting, issue its server certificate with `--not-after ca`.

### 7.4 Issue the gateway server certificate

```bash
kunlun-secret tls-cert issue-server --ca-dir ./kunlun-ca \
  --san gateway.example.com --san 192.0.2.10 --out-dir ./gateway-tls
```

- Writes `server.pem` (server certificate, then the CA certificate) and `server.key`; the default validity is
  825 days (`--days`), at most the CA's remaining validity.
- `--not-after <time>` instead of `--days` takes the values of §7.3; `--not-after ca` ends the server
  certificate in the same second as the CA.
- A server certificate never outlives its CA: a validity that would end after the CA's is refused (ending in
  the same second is allowed), and so is an expired CA.
- `--san` is repeatable and accepts DNS names and IP addresses. Clients verify the certificate against the host
  of the gateway address they connect to (`KUNLUN_GATEWAY_ADDR` of the Apps' `connection.env`, `--addr` of
  `kunlun-cli`), so the certificate must contain every IP address or host name that clients put in the gateway
  address.
- Existing outputs are not replaced without `--force`.

**A CA with a fixed end date, in one step.** `scripts/dev/new-gateway-ca.ps1` (Windows; `new-gateway-ca.sh` on
Linux and macOS, or in Git Bash with `--secret-exe`) creates a CA that ends at `-NotAfter` together with a
server certificate that ends in the same second (`--not-after ca`), checks both with `show --json` (the CA's
end and CA flag; the server certificate's end, names, issuer and chain), and prints the next steps. It has no
default names: every SAN comes from `-San`.

```powershell
.\scripts\dev\new-gateway-ca.ps1 -NotAfter 2027-01-31 -Name 'kunlun gateway CA 2027-01-31' `
    -OutDir <ca-dir>\ca-2027-01-31 -ServerDir <ca-dir>\ca-2027-01-31\gateway `
    -San gateway-host,<gateway-private-ip>,192.0.2.10,localhost,127.0.0.1,<public IP>
```

- It refuses an `-OutDir` that already holds `ca.pem` or `ca.key` (there is no `-Force`), and a `-ServerDir`
  that already holds `server.pem` or `server.key`. A failure after it started writing removes what that run
  created.
- `-ServerOnly -OutDir <CA dir> -ServerDir <new dir> -San …` re-issues only the server certificate with the
  existing CA, ending with it, for example when the gateway's names or addresses change; clients keep their
  `ca.pem` (§7.7).
- It builds `kunlun-secret` with `cargo build --release --locked -p kunlun-secret` unless `-SecretExe` names a
  built one. Exit code `0` on success, `1` on a build, `kunlun-secret` or check failure, `2` on invalid options
  (nothing is written).

### 7.5 Configure the gateway

Copy only `server.pem` and `server.key` to the gateway host:

```bash
install -d -o root -g kunlun -m 0750 /opt/kunlun/configs/tls
install -o root -g kunlun -m 0644 server.pem /opt/kunlun/configs/tls/
install -o root -g kunlun -m 0640 server.key /opt/kunlun/configs/tls/
```

In `/opt/kunlun/.env` (relative paths resolve from the working directory):

```bash
KUNLUN_TLS_CERT=/opt/kunlun/configs/tls/server.pem
KUNLUN_TLS_KEY=/opt/kunlun/configs/tls/server.key
```

Set `[tls] dev_self_signed = false` in `gateway.toml`, then `systemctl restart kunlun-gateway`. The startup log
shows `gateway.tls: loaded cert=... subject=... san=[...] not_after=...`. Check from a client machine:

```bash
openssl s_client -connect gateway.example.com:8888 -servername gateway.example.com \
  -verify_hostname gateway.example.com -CAfile ca.pem </dev/null
# Expect: Verify return code: 0 (ok); the backup ports present the same certificate:
openssl s_client -connect gateway.example.com:8889 -servername gateway.example.com \
  -verify_hostname gateway.example.com -CAfile ca.pem </dev/null
kunlun-cli --addr gateway.example.com:8888 --ca ca.pem --account <account>
# A login through a backup port: --addr names it and --backup-ports none keeps the CLI there
kunlun-cli --addr gateway.example.com:8890 --backup-ports none --ca ca.pem --account <account>
```

On a development machine that others connect to, put the same two variables in the repository `.env`
(`scripts/dev/start-*` run the gateway from the repository root). The Docker Compose simulation mounts the files
into the container: [`deploy/compose/README.md`](../deploy/compose/README.md#fixed-gateway-certificate).

### 7.6 Client App packages

`scripts/dev/pack-client.ps1` / `pack-client.sh` build the App package (trading App and `kunlun-cli`). Every
package carries the connection of a profile as `connection.env` and its CA certificate as `certs/ca.pem`; the
connection never goes into `.env`, and the App's window cannot change it:

| Option (`.ps1` / `.sh`) | Effect |
|---|---|
| `-Profile` / `--profile <release\|dev>` | Connection profile `configs/app-connection/<profile>.env`, copied as `connection.env` (default `release`). `dev` (the local cluster of `start-all`) names the package `...-dev` and is refused with `-UpdateLayout` |
| `-ConnectionFile` / `--connection-file <file>` | Another connection file, for example one with a deployment's own gateway address kept outside the repository; the profile still decides the CA source. Refused with `-UpdateLayout`. A public gateway address in a file that git tracks is refused |
| `-Ca` / `--ca <file>` | The CA certificate copied as `certs/ca.pem`, instead of the profile's: dev `logs/gateway-dev-ca.pem`, release `$env:KUNLUN_RELEASE_CA`, else `ReleaseCa` of `scripts/dev/release.local.ps1`, else `kunlun-ca\ca.pem` in the user's home directory (`.sh`: `$KUNLUN_RELEASE_CA` or `~/kunlun-ca/ca.pem`) |
| `-AllowExpiringCa` / `--allow-expiring-ca` | Accepts a release CA with fewer than 30 days left |
| `-Account` / `--account <account>` | `KUNLUN_ACCOUNT` in `.env`; a package for one client, whose directory and archive names end in `-<account>` |
| `-Lang` / `--lang`, `-Tz` / `--tz` | Default interface language (`en`, or `zh-CN` for Simplified Chinese) and display time zone, in `.env` |
| `-BinDir` / `--bin-dir <dir>` | Reuse already built executables: no Rust toolchain or compilation needed, one build serves many packages. A version directory of an update layout (signed or not) works too: its manifest must name the repository's version and list both executables with their size and SHA-256, so the package holds exactly the executables of that release |
| `-Target` / `--target <triple>` | Target of the executables; names the package and selects `.exe` and the archive format. With `--bin-dir` the default is derived from the host OS and CPU without `rustc`, or from the manifest of a version directory |
| `-OutDir` / `--out-dir <dir>` | Output directory (default `dist/`) |

The CA is checked before anything is written (exit code 2 otherwise): the file exists, holds at least one
`CERTIFICATE` block and no `PRIVATE KEY`, every certificate is a CA (basic constraints `CA:TRUE`); for the release
profile at least one certificate is valid now and the latest end of validity is at least 30 days away. The run logs
`pack.connection: profile=… file=… sha256=… addr=…`, `pack.ca: ca=… subject=… not_after=… not_after_local=…
days_left=… sha256=…` and `pack.ca: ca.in_update_layout=no`.

```bash
scripts/dev/pack-client.sh --bin-dir <built-binaries> --connection-file ./gateway-connection.env \
  --ca ./kunlun-ca/ca.pem --account A0010000002
```

One build, one package per client (Windows):

```powershell
cargo build --release --locked -p kunlun-trading-app -p kunlun-cli
foreach ($a in 'A0010000001', 'A0010000002') {
    .\scripts\dev\pack-client.ps1 -BinDir target\release -Ca <ca-dir>\ca.pem -OutDir dist\packs `
        -Account $a -Lang zh-CN
}
```

- Output: `<out-dir>/kunlun-trading-app-<version>-<target>[-<account>][-dev]/`, its `.zip` (Windows targets) or
  `.tar.gz`, and `<out-dir>/SHA256SUMS` with one line per archive. The package's own `SHA256SUMS` covers every file
  except the protected paths (`.env`, `ca.pem`, `certs/*.pem`), so it is the same file as in the release's version
  directory.
- Every client receives the same `connection.env` and `certs/ca.pem`; only `.env` differs.
- An update never delivers a CA: `certs/ca.pem` and `ca.pem` are protected paths. A release
  (`-UpdateLayout`, see [operations/release-trading-app.md](operations/release-trading-app.md)) writes its version directory before the CA
  is added; the zip to hand out is that version directory plus `certs/ca.pem` (and `.env`). Its `connection.env`
  is listed in the manifest, so every update replaces it: changing the gateway address means a new release whose
  profile has the new address, sent while the old address still works.
- Client packages carry no password; deliver it through a separate channel. `-Password` / `--password` (with
  `-Account`) writes `KUNLUN_PASSWORD` into `.env` in plain text for personal test packages only: anyone holding
  such a package can log in as that account.
- Before archiving, the script fails and removes its output if any file other than the two executables
  contains `PRIVATE KEY`, or an executable contains a PEM private-key header.
- Non-interactive; exit code `0` on success, `1` on a build or packaging failure, `2` on invalid options or
  inputs (nothing is written).
- A package depends only on the CA: gateway restarts and server-certificate re-issues (§7.7) do not affect packages
  already handed out.

### 7.7 Server certificate rotation

Re-issue when the server certificate nears expiry or when the gateway's names or addresses change. Check the
remaining validity with `kunlun-secret tls-cert show /opt/kunlun/configs/tls/server.pem` (the gateway also logs
`not_after` at startup and warns when the certificate is outside its validity period).

1. On the offline machine, run `issue-server` again with **the same** `--ca-dir` (into a new `--out-dir`, or
   with `--force`).
2. Replace `server.pem` and `server.key` on the gateway host at the same paths.
3. `systemctl restart kunlun-gateway`.

Clients keep their `certs/ca.pem`; no App package or installer has to be rebuilt or resent.

### 7.8 Replacing the CA

Needed when the CA expires (its server certificate, which ends with it at the latest, stops every client at that
second; §7.3) or `ca.key` may have been exposed (whoever holds it can impersonate the gateway).

Online updates never deliver a CA certificate, so switching to a new CA means a new `certs/ca.pem` in **every**
installation: each trading-App folder and each manager-App installation. A client that still holds only the old CA
fails TLS verification from the moment the gateway presents the new server certificate, and then cannot check for
updates either.

1. Create a new CA in a **new** directory (`new-gateway-ca.ps1` or `init-ca`); keep the old one until the switch is
   done.
2. Optionally, before the switch: hand every installation that should stay connected a `certs/ca.pem` holding both
   certificates, new and old (one PEM file with two `CERTIFICATE` blocks; the Apps and `kunlun-cli` trust every CA
   in it). Those clients then keep working through the switch; anyone who receives nothing drops out at the switch.
3. Issue a server certificate with the new CA, install it, and restart the gateway outside trading hours. From this
   moment clients with only the old CA fail TLS verification.
4. Put the new `ca.pem` into `certs/ca.pem` of every installation (where step 2 was skipped, or to drop the old CA),
   and give `kunlun-cli` users the new `ca.pem`. The Apps pick it up at the next sign-in, without a restart.
5. Rebuild the packages that are handed out with the new CA, without compiling anything: the trading App with
   `pack-client.ps1 -Profile release -BinDir dist\updates\windows\<version>` (the signed version directory of the
   current release, so the executables stay byte for byte those of the online update; `-Ca` when the new CA is not
   the profile's default) and `pack-client.sh --bin-dir ~/dist/updates/macos/<version> --ca ~/kunlun-ca/ca.pem` on
   the Mac; the manager App with `pack-manager.ps1` (installer and portable package).

After a suspected `ca.key` exposure, switch immediately and destroy the old CA files.

### 7.9 Manager-app packages

The manager-app (`apps/kunlun-manager-app`) is a Windows desktop App (Tauri 2; the window needs Microsoft Edge
WebView2). `scripts/dev/pack-manager.ps1` builds it on a Windows machine with Node.js, pnpm and the Rust toolchain:

```powershell
.\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\ca.pem -Lang zh-CN
```

`-Profile` (`release` by default, the same file as the trading App), `-ConnectionFile`, `-Ca` and
`-AllowExpiringCa` work as in §7.6, with the same checks of the connection file and the CA.

- Output under `dist\` (`-OutDir`): the portable directory `kunlun-manager-app-<version>-<target>\` and its `.zip`,
  the NSIS installer `kunlun-manager-app_<version>_x64-setup.exe` (per-user install under `%LOCALAPPDATA%`; it
  downloads WebView2 when the machine lacks it), and `SHA256SUMS` with one line per archive and installer. The
  portable directory has its own `SHA256SUMS`, which leaves out `.env` and the CA. A `-Profile dev` run names them
  `...-dev`.
- **Connection**: the portable directory and the installation folder both hold `connection.env` and
  `certs\ca.pem` next to the executable. For the installer, `pack-manager.ps1` passes `cargo tauri build --config`
  a temporary file that adds both to `bundle.resources` (on Windows Tauri's resource folder is the executable's
  folder); the temporary copies live outside the source tree and are deleted after the build. The manager-app has no
  online update: a new address or CA reaches its users with a new installer or portable package, and reinstalling
  replaces both files.
- **Unsigned**: neither the installer nor the executable is code-signed, so Windows SmartScreen may warn on first
  start; hand out the checksum lines with the files and have users compare them first.
- **Settings**: personal settings are in `.env`, looked up in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`,
  the executable's directory (portable package), `%APPDATA%\kunlun-manager-app\.env` (installed App), then the
  working directory. Keys: `KUNLUN_MANAGER_USER`, `KUNLUN_GUI_LANG`, `KUNLUN_GUI_TZ` and the retry limits
  ([configuration.md §15](configuration.md#15-desktop-apps-connectionenv-env)). `-User`, `-Lang` and `-Tz` write the
  portable package's `.env`; a password and the connection are never written there.
- A direct connection to kunlun-system without the gateway (on the Middle Office host only) is `KUNLUN_MANAGER_DIRECT_ADDR` in a
  connection file of its own, packaged with `-ConnectionFile`.
- The App trusts the gateway through `certs\ca.pem`, the same CA as the trading App (§7.6); the gateway's host must
  be in the server certificate's `--san` values. The App checks the CA at start and at every sign-in.
- The App keeps its pending writes (without passwords or tokens) in the WebView's local storage under
  `%LOCALAPPDATA%\com.kunlun.manager-app`, and its logs in `logs\` next to the executable or under
  `%LOCALAPPDATA%\kunlun-manager-app\logs`.

### 7.10 Trading-App update signing key

Every trading-App version offered as an update is a version directory `<platform>/<x.y.z>/` (the whole package
directory) with `update-manifest.json`, which lists every file with its size and SHA-256, and
`update-manifest.json.minisig`, a signature of that manifest made offline. The App verifies the signature with the
public keys built into it before it uses anything it downloaded, so a server or update directory that was tampered
with cannot hand out other files. Keys and signatures use the [minisign](https://jedisct1.github.io/minisign/) formats
(Ed25519); `kunlun-secret` creates and uses them, so no other tool is needed.

| File | Content | Location |
|---|---|---|
| `update.key` | Secret key, encrypted with a password (scrypt) | **Offline only**, on the Windows signing machine in `<signing-dir>`. Never on a build machine (the Mac included), gateway or system host |
| `update.pub` | Public key | Written next to `update.key`; a copy is committed in `apps/kunlun-trading-app/update-keys/`, and every App build embeds the keys there |
| `update-backup.key`, `update-backup.pub` | Backup key pair | The secret key offline in another place than `update.key` (for example a USB drive attached only when needed); the public key committed next to `update.pub` |

The App trusts at most two keys, the signing key and its backup. Keys must exist before the first App version that
updates itself is built: a key that is lost after that leaves the installed Apps unable to accept any update, and
only a manual reinstall helps. That is what the backup key is for.

```powershell
# Once: the signing key and its backup (each asks for its password twice, without echo)
kunlun-secret update-key generate --out-dir <signing-dir>
kunlun-secret update-key generate --out-dir <backup-signing-dir> --name update-backup

# Each release: sign the version directories made by pack-client (asks for the password once)
$env:KUNLUN_UPDATE_SIGNING_KEY = '<signing-dir>\update.key'
kunlun-secret sign-update dist\updates\windows\0.0.2 dist\updates\macos\0.0.2

# The App's own check, before anything is uploaded
kunlun-secret verify-update --pub apps\kunlun-trading-app\update-keys\update.pub `
    --pub apps\kunlun-trading-app\update-keys\update-backup.pub dist\updates\windows\0.0.2 dist\updates\macos\0.0.2
```

- `update-key generate` writes `<name>.key` and `<name>.pub` into `--out-dir` (default name `update`), prints the key
  id and the public key, and never replaces an existing file. An empty password is refused. The secret key is
  created with mode `0600` on Unix.
- `sign-update` takes the secret key from `--key` or `KUNLUN_UPDATE_SIGNING_KEY` and refuses a key without a
  password. It checks every directory first (manifest rules, every listed file's size and SHA-256) and signs none
  when one of them fails, before the password is asked. The signature's trusted comment names the release, for
  example `kunlun-trading-app version=0.0.2 platform=windows`; the App refuses a signature whose comment does not
  match the manifest, so an older signed release cannot be passed off as a newer one. An existing signature is
  replaced, and each new one is verified again from disk. A directory not named `<platform>/<version>` of its
  manifest gets a warning: kunlun-system offers versions only under that name.
- `verify-update` runs the App's check on each directory (signature with one of the `--pub` keys, trusted comment,
  manifest, every file) and prints one `ok` line per directory; any failure makes the exit status 2.
- The password is typed on the terminal without echo. Scripts pass `--password-stdin` and write the password as one
  line to standard input; it is never a command-line argument.
- The minisign tool reads the same files: `minisign -Vm update-manifest.json -p update.pub` verifies a manifest.
- `sign-file` signs any file with the same key and writes `<file>.minisig` next to it, in the format the minisign tool
  verifies (`minisign -Vm <file> -p update.pub`); the release of the GitHub packages signs their `SHA256SUMS` with it
  ([operations/release-github.md](operations/release-github.md)). It takes the key and the password like `sign-update`
  (`--key` or `KUNLUN_UPDATE_SIGNING_KEY`, one password prompt or `--password-stdin` for any number of files), refuses a
  key without a password, signs nothing when one of the files cannot be read, and replaces an older signature.
- `verify-file --pubkey <update.pub> [--pubkey <update-backup.pub>] <file>...` checks `<file>.minisig` of each file against
  the public keys and prints one `ok` line per file; any failure makes the exit status 2.

```powershell
kunlun-secret sign-file --key <signing-dir>\update.key SHA256SUMS
kunlun-secret verify-file --pubkey apps\kunlun-trading-app\update-keys\update.pub SHA256SUMS
```

## 8. Persistent Data

| Service | Location | Contents | Retention Requirement |
|---|---|---|---|
| system | `data/system/ranges/{kind}-distribution.log` | Allocated order_id and reply_seq ranges | **Must not be lost**, or IDs may be reused; back it up |
| system | `data/system/emergency.jsonl` | Emergency suspensions not yet written to `kunlun_system`, with their publications (password hashes included; mode `0600`) | **Must not be lost or edited** while suspensions are pending (§2.8); encrypted backups |
| system | `data/system/emergency-<UTC>.persisted.jsonl` | Archived journals whose suspensions are in the database | Removed after `[store.emergency] archive_keep_days` (30); hold password hashes |
| data | Database `kunlun_system` (tables `sys_user`, `sys_fund`, `sys_account`, `ledger_*`, `bank_*`, `account_funding`, `directory_publication`, `directory_ack`, `audit_log`, …) | kunlun-system's users, funds, accounts, banks, append-only ledger, publications and audit | Kept; back it up (§2.8: without a binary log there is no point-in-time recovery) |
| data | Database `kunlun_system` tables `risk_setting_event`, `risk_baseline` | Every change of an account's risk settings (managers and the system), and each risk day's baseline as read from kunlun-position | Kept; part of the `kunlun_system` backup |
| data | Database `kunlun_system` tables `task`, `task_account`, `task_revision`, `task_eval` | The funds' tasks and their assignments, every revision with its full content, and every daily judgement with its figures (§2.12) | Kept; part of the `kunlun_system` backup |
| data | `data/data/system.sqlite3` (`sqlite` backend), `system-buffer.sqlite3` and `system-store-watermark.json` (`mysql` backend) | The system store itself; writes not yet on the remote primary; the remote primary's confirmed sequence and writer epoch | **Must not be lost**: the buffer while it holds rows, the watermark always |
| dispatch, account, position | `data/dispatch/directory-auth.json`, `data/account/directory-trading.json`, `data/position/directory-funding.json` | Last applied directory publication (`auth` holds password hashes) | Rewritten with each publication; keep with `data/` |
| order | `data/order/{fx,cna}/{YYYYMMDD}.journal` | Accepted requests, raw reports, Tag 34, ExecID, and acknowledgment high-water marks | Retain current and previous trading days |
| account | `data/account/{YYYYMMDD}/order_cache.wal`, `reply_cache.wal` | Orders and requests with their ClOrdIDs, reports including reply_seq, deduplication keys, and ranges | Retain current trading day |
| account | `data/account/queue/offhours.wal` | Orders waiting in the off-hours queue and their release state; no trading day, compacted after each release | **Must not be lost** while it holds orders (§2.7); back it up with `data/account/` |
| account | `data/account/risk/shard-{n}/` (`risk-{generation}.wal`, `snapshot.bin`, `archive/`), `data/account/risk/day.json` | Each shard's risk engine: the risk day, the limit pools' use, the holds of working orders, applied settings; the due risk day | **Must not be lost** while account runs with `[risk]` (§2.11): a lost directory forgets the day's use and holds until the next risk day; `archive/` is removed after `[risk] retain_days` |
| account | `data/account/audit/{UTC YYYYMMDD}/audit-account.jsonl` | Audit records | Per audit policy |
| reply | `logs/{UTC YYYYMMDD}/reply-fix.log` | Received raw FIX | Per audit policy |
| reply | `logs/{UTC YYYYMMDD}/reply-deadletter.bin` | Invalid reports | Requires manual review |
| reply | `logs/{UTC YYYYMMDD}/reply-seq.log` | Received reply_seq ranges | Reference only |
| data | Database tables `log_event`, `audit_event` | Business log events and audit records | Purged by `[retention]`: log rows after 30 days; audit rows are kept unless `audit_days` is set |
| data | `data/data/kunlun.sqlite3` (SQLite backend) | The database itself | Back it up like any database: copy it while the service is stopped |
| data | `data/data/spool/` | Acknowledged batches waiting for the database | **Must not be lost**; keep on persistent storage, on the same file system as `data_dir` |
| data | `data/data/dead-letter/{UTC YYYYMMDD}/data-deadletter.jsonl` | Input that could not be stored | Requires manual review; removed after `[retention] dead_letter_days` |
| data | Database tables `position_fill`, `position_fifo_match`, `position_pnl`, `position_pnl_history`, `position_mark`, `position_lot_eod`, `position_target_event` | Fills with fee and tax, FIFO matches, PnL of every level, history samples, marks, end-of-day lots, every change of the clients' trading targets | Kept; `position_pnl_history` purged after `[retention] position_history_days` (90) |
| position | `data/position/{YYYYMMDD}/position.wal`, `position.snapshot` | Booked reports and fills, FIFO effects, rollovers, the clients' trading targets and their versions, export cursor, FIX-log offsets | **Must not be lost** while kunlun-data has not acknowledged their fills and target changes (the snapshot holds the target book); removed after `[position] keep_wal_days` and the export cursor |
| position | `data/position/eod/{market}/{YYYYMMDD}[.r{N}].jsonl` | End-of-day exports and their revisions | Per audit policy; source of the final database rows |
| position | `data/position/dead_letter/{UTC YYYYMMDD}.jsonl` | Reports that could not be booked | Requires manual review (`late_fill_expired` needs a correction) |
| quote | `data/quote/quote.sqlite3` (SQLite store) or database `kunlun_quote` (MySQL) | Subscriptions (`quote_subscription`), subscribers (`quote_subscriber`), 5-minute bars with revisions (`quote_cna_bar`), fetch log (`quote_fetch_log`), the trading calendar's versions, emergency changes, and requests (`quote_calendar_revision`, `quote_calendar_override`, `quote_calendar_fetch`) | Subscriptions are kept until removed; bars are kept (`[retention] cna_bar_days = 0`); the fetch log is purged after `fetch_log_days` (14); the calendar's rows are append-only and kept. Back up like data's database |
| quote | `data/quote/quote-buffer.sqlite3` (MySQL backend) | Writes not yet replayed into MySQL, tombstones of removals | **Must not be lost** while it holds rows; emptied after each replay |
| quote | `data/quote/server_epoch` | Start counter announced to subscribers | Keep it; a lost file only makes subscribers resynchronize |
| quote | `data/quote/calendar/cna.json`, `cna_holidays.generated.txt` | The trading calendar in use and its dates in the holiday-file format | Rewritten on every change; served while the database cannot be read at start |
| order, account, position | `data/order/calendar/`, `data/account/calendar/`, `data/position/calendar/` (`cna.json`, `cna_holidays.generated.txt`) | The last trading calendar received from kunlun-quote | Rewritten on every calendar; used from the next start until kunlun-quote answers. A lost file only means the holiday file decides until then |
| quote, order (Trading Platform host), account, position (Middle Office host) | `configs/quote/cna_holidays.txt` | Exchange holidays; the same contents on both hosts | The fallback of the trading calendar: imported once per year by quote, used for the years the calendar does not cover (§2.10) |

account WALs preallocate file capacity through mmap; reserve adequate disk headroom.

## 9. Monitoring

| Item | Method |
|---|---|
| Service liveness | `systemctl status kunlun-<svc>`, `journalctl -u kunlun-<svc>` |
| dispatch readiness and counters | `GET http://127.0.0.1:7700/ready`, `/metrics` in Prometheus text format, `/admin/sessions` |
| account readiness | `GET http://127.0.0.1:9100/ready`, `/healthz`; use `/admin/query` for orders, reports, and instruments |
| account off-hours queue | `/admin/query?type=summary` (`offhours_queue`: `state`, `depth`, `blocked`, `next_release`, `last_release`, `holidays` with the trading calendar in use; queue and calendar counters) and `type=queue`; alert on `release.blocked`, `release.late`, `release.overrun`, `order.expired.in.queue`, `holidays.coverage`, and `account.calendar: link.down` (§2.7) |
| account risk control | `/admin/query?type=summary` (`risk`: engine, modes, markets, per shard `day`, `ready`, `synced_us`, the baseline still needed, `failure`), `type=risk&account=<full_account>` (the account's plan), `/ready` (`risk_markets`), counters `risk_*`; alert on `account.risk: engine.failed`, `engine.open.failed`, `baseline.retry` after 08:05, `reconcile.mismatch`, and a tracked market not ready after 08:05 (§2.11) |
| data readiness and counters | `GET http://127.0.0.1:9111/ready` (database, writer, and spool state; `bars` shows whether bar pages can be served) and `/metrics` (`kunlun_data_*`, including `query_*`); alert on writer state `holding`, a growing spool, and `data.db: unavailable.persistent` |
| position readiness and counters | `GET http://127.0.0.1:9121/ready`, `/metrics` (`kunlun_position_*`), `/admin/pnl`, `/admin/export`, `/admin/reconcile`, `/admin/targets` (targets and the calendar of the target day); alert on `rollup_mismatch_total`, `invariant_violations_total`, `late_fills_expired_total`, `fixlog_unrecoverable_total`, and a growing `export_in_flight` |
| system readiness and counters | `GET http://127.0.0.1:7779/ready` (store mode, epoch, head, manager sessions, position link, newest update release per platform), `/metrics` (`system_store_*`, `system_manager_*`, `system_directory_*`, `system_ledger_reconciliations_total`, `system_position_queries_total`, `system_launcher_*`, `system_client_update_*`, `system_risk_*`, `system_task_*`, `system_tasks_open`), `/admin/store`, `/admin/directory`, `/admin/launcher`, `/admin/emergency/status`, `/admin/client-update` (offered and skipped release directories), `/admin/tasks` (the tasks' schedule and newest evaluation, §2.12); alert on a store mode other than `normal` for minutes (`system.store: data.unavailable.long`), `blocked`, `system_launcher_gave_up`, `system_store_emergency_pending` above 0, consumers behind (`system_directory_consumers_behind`), `system_ledger_reconciliations_total{result="mismatch"}`, `publish.waiting`, and with `[tasks]` on `system_task_eval_failed_groups` above 0 or `system_task_eval_last_day` not today after 08:05 |
| data system store | `/ready` → `system_store` (mode, nas, buffer rows, last check) and `/metrics` (`system_store_*`); alert on `buffer.long`, `check.mismatch`, and a growing `system_store_buffer_rows` |
| quote readiness and counters | `GET http://127.0.0.1:9131/ready`, `/metrics` (`kunlun_quote_*`), `/admin/subscriptions[?orphans=1]`, `/admin/schedule`, `/admin/fetch`, `/admin/source`, `/admin/db`; alert on `breaker_open` (the primary's breaker; `source_breaker_open{source}` for each source of the chain), a growing `fetch_total{outcome}` other than `ok`, `round_overrun_total`, the `quote.cna: fetch.capacity_high` warning, `orphan_subscriptions`, `db_mode{mode="buffer"}`, and a large `clock_skew_ms` |
| quote instrument master | `GET http://127.0.0.1:9131/admin/instruments` (today's state, next run, last attempt, breaker, stored days) and `/metrics` (`kunlun_quote_instrument_*`); data's `/ready` → `instruments`; alert on `instrument_day_status` not ready after 08:15 on a trading day, `quote.instruments: gave_up`, `fallback`, and `instruments_source_ok` 0 at kunlun-data (§2.13) |
| quote trading calendar | `GET http://127.0.0.1:9131/admin/calendar` (years, pending versions, last and next run, alerts) and `/metrics` (`kunlun_quote_calendar_version`, `_year_applied{year}`, `_next_year_applied`, `_pending`, `_alerts{level}`, `_fetch_total{kind,outcome}`); alert on `calendar_alerts{level="error"}` and `calendar_pending` above 0 and on `quote.calendar: alert` log lines; order's `order.calendar: applied` log and account's summary carry the same version (§2.10) |
| reply and gateway counters | Periodic log records: reply `[reply] metrics_interval_ms`; gateway every 60 seconds only when values change, including market-data counters (connections, symbols, quote link) and bar-page results |
| Clock | `chronyc tracking`; system startup logs |
| Blocklist | dispatch `GET /admin/ban`; `POST /admin/ban?ip=...&secs=...`, `DELETE /admin/ban?ip=...` |

## 10. Preproduction Checklist

See [`deploy/README.md` §11](../deploy/README.md#11-checklist). Key items:

- Production `clients.toml` without development samples, mode `0640`.
- `/opt/kunlun/.env` on every host with that host's variables (§2.1); mode `0640`; secrets generated with `kunlun-secret`.
- `KUNLUN_CLORDID_KEY` set on the Middle Office host, identical on every account instance, and backed up (§2.3); the account log shows
  `account.boot: clordid.ready`.
- dispatch and account come from the same release; otherwise the K4 link never becomes ready
  ([internal protocols §4.3](protocols/internal.md#43-rules)).
- gateway loads `server.pem` / `server.key` through `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY` with
  `dev_self_signed = false` (§7.5); `ca.key` is on no server.
- Each service's source allowlist contains only its expected peer hosts.
- Only the gateway is reachable from the Internet. dispatch's `[dma] enabled` stays `false` unless DMA clients on a
  trusted network need it; order's `[order] allowed_peers` names the Middle Office host (account and kunlun-system).
- Login protection stays on: dispatch's `[login_backoff]` (repeated wrong passwords of a trading account delay its next
  logins, never lock it), kunlun-system's `[manager]` `max_failed_logins` and `source_backoff_after` (per username and
  address, and per address), and the gateway's `[guard] ban_after_failures`, which also counts refused manager logins.
- NTP is healthy on all three hosts.
- `data/system/ranges/` and `data/system/` (emergency journal, encrypted) are covered by backups.
- Manager functions (§2.8): `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` set on the Middle Office host and the first admin able to sign in;
  with the remote MySQL primary, `kunlun_system` and `kunlun_sys` created, `KUNLUN_SYSTEM_DB_*` set, data's `/ready` shows
  `system_store.mode = "direct"`, and nightly `mysqldump` of `kunlun_system` scheduled (no binary log on the remote MySQL primary);
  The Middle Office host accepts 7778 from the Gateway host only and `[manager] allowed_peers` holds the gateway; `/admin/launcher` shows
  `data` running with `restart_burst` 5; `kunlun-system emergency status` lists nothing pending.
- `kunlun-data db-check` exits 0 against the production database, and `data/data/spool/` sits on persistent storage.
- position runs in reply's working directory (or with an absolute `[reconcile] fix_log_dir`), its fee and tax rates
  (`[charges.markets.*]`) are the production ones, and `/admin/reconcile` shows passes over the FIX log.
- kunlun-quote starts before order on the Trading Platform host; `--probe-only` gets bars from every source of the chain (a failing
  fallback while the others serve exits 5); `kunlun-quote db-check` exits 0;
  `/admin/subscriptions` lists `order-cna`, `position`, `gateway`, and `account` online; `cna_holidays.txt` covers the
  current year.
- Trading calendar (§2.10): with `crawl = true`, the Trading Platform host reaches the configured calendar sites; `GET /admin/calendar` shows the current
  year `applied` from `sse`, `alerts` without `error`, and `next_run_us` set; quote, order, and account show the same
  `calendar_version` and `sha256`; account's summary shows `holidays.source = "quote"` and `calendar.link_up = true`;
  position's `/admin/targets` shows `enabled: true` and `calendar.origin = "quote"` with that version (§2.4).
- Off-hours queue (§2.7): the Middle Office host has `configs/quote/cna_holidays.txt` with the same contents as the Trading Platform host; the coming
  year is covered (no `account.queue: holidays.coverage` at startup, or only its `source=quote` form while kunlun-quote
  waits for that year's notice); system's `[markets.cna]` is
  open all day and order's `entry_window` contains 09:29–14:55; the account summary shows
  `offhours_queue.clock = "system"` and a `next_release` at 09:29 of a trading day.
- Firewall: port 9130 of the Trading Platform host open to the Gateway host and the Middle Office host only, port 9110 of the Middle Office host to the Gateway host only; with MySQL, 3306 on the database host to the Middle Office host and the Trading Platform host.
- Tasks (§2.12): kunlun-data, kunlun-system (with `[tasks] enabled = false`), dispatch, and **every** account service of
  the release deployed before `[tasks] enabled = true`; then `GET /admin/tasks` answers with `clock = "system"`, and
  after the next 08:00 `last_run.day` is today with no failed groups.
- Risk control (§2.11): kunlun-data, kunlun-system, dispatch, the trading App, and the manager App of the release
  deployed before account's `[risk]`; account's `/ready` shows every tracked market in `risk_markets` ready after
  08:05 and its summary `risk.shards[].day` today; before a market is set to `enforce`: its `shadow.would_reject` lines
  reviewed, FX accounts funded in their quote currencies, upper levels set for symbols to be bought, and test accounts
  funded; `risk-wal` copied to the Middle Office host.
- Trading-App updates (§2.9): port 7780 of the Middle Office host open to the Gateway host only and `[client_update] allowed_peers` holds the gateway;
  `require_signature = true`; the root `/opt/kunlun/updates/trading-app` exists outside `/home` and is readable by
  `kunlun`; `GET /admin/client-update` shows `root_state = "ok"` and the expected `latest`; kunlun-system was
  upgraded before the gateway, and the gateway's `[client_update]` is on before an App with updates is released.
- With `[bars] source = "mysql_cross_db"`, data's `/ready` shows `"bars": {"ok": true, ...}`.
- Instrument master (§2.13): the Trading Platform host reaches the configured instrument-master endpoints (or `files_dir` holds the
  recorded lists); kunlun-quote runs migration 4 and, with `[markets.cna.instruments] enabled = true`,
  `GET /admin/instruments` shows today `ready` after 08:00 on a trading day; data's `/ready` shows
  `"instruments": {"ok": true, ...}`; the gateway's `[instruments]` and `[market]` are on.
