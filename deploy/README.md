# kunlun Deployment Guide (Three Hosts)

This guide covers installation and operations. See [`docs/deployment.md`](../docs/deployment.md) and
[`docs/architecture.md`](../docs/architecture.md) for topology, connectivity, and design rationale, and
[`docs/configuration.md`](../docs/configuration.md) for every configuration key. For single-host development,
use `scripts/dev/start-all.*` or the [three-host Docker Compose simulation](compose/README.md).

All addresses below use documentation networks; replace them with actual deployment addresses.

| Host | Example address | Services | Exposed ports |
|---|---|---|---|
| Gateway host | `192.0.2.10` | `kunlun-gateway` | 8888, 8889, 8890 (Internet-facing; 8889 and 8890 are its backup ports) |
| Middle Office host | `198.51.100.20` | `kunlun-system`, `kunlun-data`, `kunlun-position`, `kunlun-account`, `kunlun-dispatch`, `kunlun-reply` | 8080 (Gateway host only), 7778 (Gateway host only), 7780 (Gateway host only), 4880 (Trading Platform host only), 9110 (Gateway host only) |
| Trading Platform host | `203.0.113.30` | `kunlun-quote`, `kunlun-order` | 9999 (Middle Office host only), 9130 (Gateway host and Middle Office host only) |

The Trading Platform host needs network access to the data sources you configure for kunlun-quote (the shipped templates configure none:
they read recorded files), and to the database host when kunlun-quote's store is MySQL. kunlun ships no data-source
address; whoever configures one is responsible for the right to use it
([`docs/deployment.md`](../docs/deployment.md#data-sources)).

---

## 1. Requirements

- Linux x86_64 (glibc) with systemd.
- **NTP time synchronization is mandatory.** Trading-day rollover, UTC FIX timestamps, and cross-service log
  correlation depend on the system clock. Chrony is recommended, with all three hosts using the same time sources.
- Installation package: `kunlun-<version>-<target>.tar.gz`, produced by `scripts/dev/build-release.sh` on Linux or
  `scripts/dev/build-release.ps1 -Docker` on Windows with Docker Desktop. It contains `bin/`, `configs/`, `deploy/`,
  and `.env.example` (template of the per-host `/opt/kunlun/.env`).
- A dedicated non-login `kunlun` service account that runs every service.

## 2. Directory Layout

Use the same layout on every host:

```text
/opt/kunlun/
├── .env        host addresses, secrets, database        root:kunlun   0640
├── bin/        Executables                              root:root     0755
├── configs/    Configs required by services on this host root:kunlun  0750 (files 0640)
│   ├── <svc>/<svc>.toml
│   ├── quote/cna_holidays.txt                            (Middle Office host and Trading Platform host: exchange holidays, the trading calendar's fallback; quote and order on the Trading Platform host, account on the Middle Office host)
│   ├── clients.toml, instruments.toml                   (Middle Office host; instruments.toml also on the Trading Platform host)
│   └── tls/server.pem, server.key                       (Gateway host: gateway certificate chain and private key)
├── data/       Persistent data                          kunlun:kunlun 0750
│   ├── account/{YYYYMMDD}/order_cache.wal, reply_cache.wal                   (Middle Office host)
│   ├── account/queue/offhours.wal (off-hours queue, no trading day)          (Middle Office host)
│   ├── account/risk/shard-{n}/, account/risk/day.json (risk engines, no trading day) (Middle Office host)
│   ├── account/calendar/cna.json, cna_holidays.generated.txt (cached trading calendar) (Middle Office host)
│   ├── account/audit/{UTC YYYYMMDD}/audit-account.jsonl                      (Middle Office host)
│   ├── system/ranges/{order_id,reply_seq}-distribution.log                   (Middle Office host)
│   ├── system/emergency.jsonl, emergency-<UTC>.persisted.jsonl (0600)       (Middle Office host)
│   ├── data/kunlun.sqlite3 (SQLite backend), spool/, dead-letter/{UTC YYYYMMDD}/ (Middle Office host)
│   ├── data/system.sqlite3 or system-buffer.sqlite3 + system-store-watermark.json (Middle Office host)
│   ├── dispatch/directory-auth.json, account/directory-trading.json,
│   │   position/directory-funding.json (last applied directory publication)   (Middle Office host)
│   ├── position/{YYYYMMDD}/position.wal, position.snapshot; eod/, dead_letter/ (Middle Office host)
│   ├── quote/server_epoch, quote.sqlite3 (SQLite store), quote-buffer.sqlite3 (MySQL buffer) (Trading Platform host)
│   ├── quote/calendar/cna.json, cna_holidays.generated.txt (trading calendar in use) (Trading Platform host)
│   ├── order/calendar/cna.json, cna_holidays.generated.txt (cached trading calendar) (Trading Platform host)
│   └── order/{fx,cna}/{YYYYMMDD}.journal                                     (Trading Platform host)
├── logs/       File-based logs                          kunlun:kunlun 0750
│   └── {UTC YYYYMMDD}/reply-fix.log, reply-deadletter.bin, reply-seq.log      (Middle Office host)
└── updates/trading-app/<platform>/<version>/  Trading-App releases (Middle Office host), read-only for kunlun
```

- Each service uses `/opt/kunlun` as its working directory. Relative paths such as `data/...` and `./logs` are
  resolved from it. Account's `routes`, `clients`, `instruments`, and `[offhours_queue.markets.cna] holidays_file`
  (template `../quote/cna_holidays.txt`) paths are the exception: they resolve relative to `account.toml`; so do position's `[position] instruments`, `[marks] manual_file`, `[opening] file`, and the
  `[quote]` files, relative to `position.toml`; quote's `[quote] instruments` and `[markets.cna] holidays_file`,
  relative to `quote.toml`; and order's `[engine.cna.quote_bar] holidays_file`, relative to `order.toml`. The cached
  trading calendar of order and account (`[calendar] cache_dir`) is relative to their `data_dir`.
- kunlun-position reads reply's FIX log (`[reconcile] fix_log_dir = "./logs"`, the same directory as reply's
  `logs_dir`) to recover reports it missed: run it on the Middle Office host in the same working directory as reply, or set an
  absolute `fix_log_dir`.
- systemd writes each service's stdout tracing stream to the journal: `journalctl -u kunlun-<svc>`.
- Units use `ProtectSystem=strict`; only `data/` and `logs/` are writable. Create both before startup.
- `updates/trading-app/` (Middle Office host) holds the trading App's update releases, which kunlun-system only reads
  (`[client_update] root`); keep it under `/opt/kunlun`, never under `/home`, which `ProtectHome=yes` hides
  ([`docs/deployment.md` §2.9](../docs/deployment.md#29-trading-app-updates-kunlun-system)).
- Releasing a trading-App version into it (build, sign, upload, withdraw, emergency stop) follows the release runbook [`docs/operations/release-trading-app.md`](../docs/operations/release-trading-app.md) (also in [Simplified Chinese](../docs/operations/release-trading-app.zh-CN.md)).

## 3. Common Setup on All Hosts

Run the following commands as root.

```bash
# 3.1 Time synchronization
systemctl enable --now chronyd          # Or systemd-timesyncd
chronyc tracking                        # Verify Leap status: Normal and millisecond-level offset

# 3.2 Account and directories
useradd --system --home-dir /opt/kunlun --shell /usr/sbin/nologin kunlun
install -d -o root   -g root   -m 0755 /opt/kunlun /opt/kunlun/bin
install -d -o root   -g kunlun -m 0750 /opt/kunlun/configs
install -d -o kunlun -g kunlun -m 0750 /opt/kunlun/data /opt/kunlun/logs

# 3.3 Executables (Windows-created archives lack executable bits; always set them with install)
tar -xzf kunlun-<version>-x86_64-unknown-linux-gnu.tar.gz
cd kunlun-<version>-x86_64-unknown-linux-gnu
install -o root -g root -m 0755 bin/kunlun-* /opt/kunlun/bin/
```

Copy and customize the `configs/dev/` templates. The host-specific sections below list the required files.

```bash
cp -r configs/dev/<svc> /opt/kunlun/configs/
chown -R root:kunlun /opt/kunlun/configs
find /opt/kunlun/configs -type d -exec chmod 0750 {} +
find /opt/kunlun/configs -type f -exec chmod 0640 {} +
```

Install the unit file:

```bash
install -o root -g root -m 0644 deploy/systemd/kunlun-<svc>.service /etc/systemd/system/
systemctl daemon-reload
```

Every unit sets `User=kunlun`, `WorkingDirectory=/opt/kunlun`,
`Environment=KUNLUN_CONFIG_DIR=/opt/kunlun/configs`, `EnvironmentFile=-/opt/kunlun/.env`,
`--config /opt/kunlun/configs/<svc>/<svc>.toml`, `Restart=on-failure`, and `LimitNOFILE=65536`.

### 3.4 Environment file

The configs copied from `configs/dev/` do not contain peer addresses or secrets; they reference
`${KUNLUN_*}` variables that each host sets in `/opt/kunlun/.env` (which variables a host needs:
[`docs/deployment.md` §2.1](../docs/deployment.md#21-per-host-env); syntax and precedence:
[`docs/configuration.md` §1.8](../docs/configuration.md#18-environment-variables-and-env)).

```bash
install -o root -g kunlun -m 0640 .env.example /opt/kunlun/.env
vi /opt/kunlun/.env        # set this host's addresses; on the Middle Office host also the client secrets, KUNLUN_CLORDID_KEY and KUNLUN_DB_*
```

- Host variables default to `127.0.0.1`; set every one the host uses to the peer's real address.
- Generate the password hashes with `bin/kunlun-secret hash-password` (argon2id hash, wrap it in single
  quotes). Only the Middle Office host needs them.
- The Middle Office host also sets `KUNLUN_CLORDID_KEY`, the master key of the ClOrdIDs that account assigns
  (`bin/kunlun-secret clordid-key`, 64 hex characters). Use the same value on every account instance serving the same
  accounts and change it only between trading days
  ([`docs/deployment.md` §2.3](../docs/deployment.md#23-clordid-master-key)). Only the Middle Office host needs it.
- The Gateway host also sets `KUNLUN_TLS_CERT` and `KUNLUN_TLS_KEY` to its server certificate files (§6.1).
- The Middle Office host also sets the `KUNLUN_DB_*` variables of kunlun-data: backend, MySQL address, database, user, and
  `KUNLUN_DB_PASSWORD` (`bin/kunlun-secret db-password`; required even for SQLite) (§5).
- The Middle Office host also sets `KUNLUN_SYSTEM_DB_*` (kunlun-system's database `kunlun_system`, read only by kunlun-data;
  `sqlite` by default) and `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` (the first manager-app admin, from
  `bin/kunlun-secret hash-password`) (§5.3).
- The Trading Platform host sets the `KUNLUN_QUOTE_DB_*` variables of kunlun-quote when its store is MySQL (§4.1); with the default
  SQLite store it needs none.
- systemd reads the file through `EnvironmentFile=`: keep comments on their own lines and do not use `export`.
- Values exported in the unit's environment (for example a drop-in `Environment=` line) take precedence over
  the file.

## 4. Trading Platform host: quote and order

Required configuration: `configs/quote/quote.toml`, `configs/quote/cna_holidays.txt`, `configs/order/order.toml`, and
`configs/instruments.toml` (quote reads the exchange and price scale of the listed A-shares from it).

### 4.1 kunlun-quote

| Setting | Required change |
|---|---|
| `[listener] bind` | `0.0.0.0:9130` or `203.0.113.30:9130` (K18 from position, K19 from order, K22 from the gateway, K30 from account) |
| `[listener] allowed_peers` | `["127.0.0.1", "198.51.100.20", "192.0.2.10"]`: order (loopback), position and account (Middle Office host), gateway (Gateway host) |
| `[registry.subscribers.*]` | `order-cna`, `position`, `gateway`, each with its `max_symbols`, and `account` with `max_symbols = 1` (K30: no symbol, the trading calendar only); other names are refused |
| `[database]`, `[database.buffer]` | Keep the `${KUNLUN_QUOTE_DB_*}` references and set the values in `.env` |
| `[markets.cna.schedule] cycle_s` | 300 (default), 600, or 900 seconds: the fetch cycle per symbol; longer when many symbols are subscribed |
| `[markets.cna.source]` | Template: `kind = "file"` (recorded bars in `bars_fixture/`, no network). For live bars, a chain of HTTP sources (`kind` plus ranked `fallback`; a request a source fails, or cannot take while paused, goes on to the next) with each source's endpoint in `[markets.cna.source.<kind>] base_url` (no defaults); the vendor kinds `tencent`, `eastmoney` and `sina` need kunlun-quote built with `--features kunlun-quote/cn-vendor-sources` (`configs/examples/quote-cn-vendors.toml` shows the structure); `[markets.cna.schedule] history_bars = 800` |
| `[calendar]` | Template: `enabled = true`, `crawl = false` (the A-share trading calendar imported from `cna_holidays.txt` and pushed to order and account; years are added by hand). `crawl = true` reads the exchanges' holiday notices and month calendar from `sse_list_url`, `sse_base_url` and `szse_month_url`, which you configure |
| `[admin_query]` | Template: `enabled = true`, `clients = ["system"]` (read-only calendar status queries, `0x1A`) |
| `[markets.cna.revise]` | Template: `enabled = false`. With `enabled = true` (`at = "15:20"`, `retry_s = 600`, `give_up_at = "18:00"`) the day's bars of the Shanghai-listed symbols are revised after the close sweep from the exchange's own 5-minute bars at `[markets.cna.source.sse] base_url`, which you configure; Shenzhen bars stay as the chain gave them ([`docs/configuration.md` §14.18](../docs/configuration.md)) |
| `[markets.cna.instruments]` | Template: `enabled = true` (the daily A-share instrument master: pre-open version at 08:00, confirmation at 09:20, retries until 15:00, three ready days kept; the four traded boards, `bse` not collected), `source = "file"`, `fallback = "none"`, `exdiv = "file"` (recorded lists in `instruments_fixture/`, `min_rows = 10`), `industries = "file"` (the industries of the shares, read at 16:30 and then every 7 days). The vendor sources `eastmoney` and `sina` need their endpoints and the `cn-vendor-sources` build. Deploy a release that turns it on with `enabled = false` first, then switch it on ([`docs/deployment.md` §2.13](../docs/deployment.md#213-instrument-master-kunlun-quote-kunlun-data-gateway)) |

With the template, `allowed_peers` is `["127.0.0.1", "${KUNLUN_PROXY_HOST:-127.0.0.1}", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]`:
set `KUNLUN_PROXY_HOST=198.51.100.20` and `KUNLUN_GATEWAY_HOST=192.0.2.10` in `/opt/kunlun/.env`.

The store is SQLite (`data/quote/quote.sqlite3`) unless `.env` selects MySQL. For MySQL, create the database
`kunlun_quote` and its account on the database server first (statements in
[`docs/deployment.md` §2.5](../docs/deployment.md#25-market-data-kunlun-quote); for the MySQL test server
[`deploy/mysql/README.md`](mysql/README.md) §4.3), then:

```bash
KUNLUN_QUOTE_DB_BACKEND=mysql
KUNLUN_QUOTE_DB_HOST=198.51.100.40          # database host
KUNLUN_QUOTE_DB_PORT=3306
KUNLUN_QUOTE_DB_NAME=kunlun_quote
KUNLUN_QUOTE_DB_USER=kunlun_quote
KUNLUN_QUOTE_DB_PASSWORD='<password of the MySQL account kunlun_quote>'
KUNLUN_QUOTE_DB_SSL_MODE=required
```

Check the store and the sources before enabling the service; the probe sends exactly one request to each source of
the chain. For each endpoint you configured (the chain's, `[markets.cna.source.sse]`, the instrument master's and the
calendar's), check from the Trading Platform host that it answers before you switch the feature that uses it on
([`docs/deployment.md` §2.10](../docs/deployment.md#210-trading-calendar-kunlun-quote)):

```bash
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote db-check --config configs/quote/quote.toml'          # 0: usable
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote --probe-only --symbol 600519 --config configs/quote/quote.toml'   # every source of the chain
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote db-copy --config configs/quote/quote.toml'           # once, after switching from SQLite
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-reset --yes --config configs/quote/quote.toml'  # service stopped, after a change of data source
```

An installation whose store holds bars of another source keeps them until they are deleted or fetched again: a
complete stored bar is replaced only by the chain's primary or by a source ranked before the one that gave it. To
refetch the stored history, stop kunlun-quote after the close sweep (15:20) and before the next open, run
`bars-reset --yes` (without `--yes` it only counts the bars), and start it again; every active symbol then fetches its
history from the first source of the chain that answers ([`docs/configuration.md` §14.10](../docs/configuration.md)).

To keep the history and only replace the bars of a less accurate source (Sina's by default) for the days the new
source still serves (Tencent: its newest 800 bars, about 16 trading days), use `bars-refetch` instead. It sends one
request per symbol (at least `min_interval_ms` apart) to the primary source of the chain (`[markets.cna.source] kind`,
or the source `--source` names), rewrites each replaced bar with the next revision under the new source's name,
inserts the bars the store lacks, and leaves every other stored bar alone. Order, after the close sweep
(15:20) and before the next open:

```bash
systemctl stop kunlun-quote                                    # bars-refetch refuses while the admin port is in use (exit 4)
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-refetch --config configs/quote/quote.toml'            # lists the symbols, sends nothing (exit 2)
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-refetch --dry-run --config configs/quote/quote.toml'  # counts per symbol and the largest differences; writes nothing
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-refetch --yes --config configs/quote/quote.toml'      # writes, one transaction per symbol
systemctl start kunlun-quote
```

- The report prints the range (`from=` the oldest day the answers hold whole, `to=` the newest day complete by the
  source's clock) and per symbol `changed relabeled inserted kept unavailable failed`. Progress lines go to stderr.
- Exit code 5: some symbols' requests failed (their lines say why) while the others were done; running it again
  later fetches only what still differs. Exit code 6: MySQL is unreachable, or its local buffer still holds bars:
  start kunlun-quote once so that it replays the buffer (`/admin/db` shows `mode=mysql`), stop it, and run again.
- `--symbol 600519,000001`, `--from YYYYMMDD`, `--to YYYYMMDD`, `--replace sina,eastmoney` (or `all`) and
  `--source eastmoney|sina` narrow or change it ([`docs/configuration.md` §14](../docs/configuration.md)).
- Past simulated fills and PnL are not computed again. A running trading App keeps the past days it has shown in
  memory; it shows the rewritten bars after a restart.
- `--source sse` rewrites the Shanghai symbols' stored bars with the exchange's own (Shenzhen symbols are listed
  `skipped (not served)` and get no request); without `--replace` it replaces every vendor source. `--bars <n>` sets
  the depth (default 800; with `--from`, enough for the days from it on). Once, when `[markets.cna.revise]` is first
  switched on, revise every stored day; the daily revision keeps the following days:

```bash
systemctl stop kunlun-quote
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-refetch --source sse --from <oldest stored day> --dry-run --config configs/quote/quote.toml'
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-quote bars-refetch --source sse --from <oldest stored day> --yes --config configs/quote/quote.toml'
systemctl start kunlun-quote
curl -s http://127.0.0.1:9131/admin/fetch | jq .revise          # after 15:20 on a trading day: "state": "done"
```

```bash
install -o root -g root -m 0644 deploy/systemd/kunlun-quote.service /etc/systemd/system/ && systemctl daemon-reload
systemctl enable --now kunlun-quote
ss -ltn 'sport = :9130'                 # Confirm LISTEN state
curl -s http://127.0.0.1:9131/ready     # store open, listener bound, schedule built
curl -s http://127.0.0.1:9131/admin/subscriptions
curl -s http://127.0.0.1:9131/admin/calendar | jq '{calendar_version, sha256, years, alerts, next_run_us}'
curl -s http://127.0.0.1:9131/admin/instruments | jq '{enabled, today, next_run_us, last_error, days: [.days[] | {trading_day, status, rev, phase, rows}]}'
journalctl -u kunlun-quote -f
```

A release with the instrument master applies migration 4 (`quote_instrument_day`, `quote_cna_instrument`) at its first
start. With `[markets.cna.instruments] enabled = true` today's header appears at once and, on a trading day after
08:00, the version follows within a minute; `bin/kunlun-quote instruments fetch [--phase confirm] [--force]` publishes
one by hand.

The first start with the calendar applies migration 3 and imports every year of `cna_holidays.txt`; when this year, or
from November on next year, has no applied version, the crawler's startup run follows 5 minutes later (at 15:30 when
that falls inside a trading session), and `curl -s -X POST http://127.0.0.1:9131/admin/calendar/check` runs it at
once. `cna_holidays.txt` (exchange holidays on weekdays, one
`YYYY-MM-DD` per line) stays the fallback for the years the calendar does not cover; keep the Middle Office host's copy identical.
Administrator actions, the check that quote, order, and account hold the same calendar, the manual fallback, and the
rollback are in [`docs/deployment.md` §2.10](../docs/deployment.md#210-trading-calendar-kunlun-quote).

### 4.2 kunlun-order

| Setting | Required change |
|---|---|
| `[order] bind` | `0.0.0.0:9999` or `203.0.113.30:9999` (shared by K5 orders and K8 heartbeat) |
| `[report] reply_addr` | `198.51.100.20:4880` (reply on the Middle Office host) |
| `[engine.cna] fill_mode`, `[engine.cna.quote_bar]` | `quote_bar` (template): A-share orders fill on kunlun-quote's 5-minute bars; `instant` fills at once without market data |
| `[quote_link]` | `enabled = true`, `addr = "127.0.0.1:9130"` (kunlun-quote on this host), `subscriber = "order-cna"` |
| `[calendar]` | Template: `source = "quote"` (the engine's holidays follow kunlun-quote's trading calendar over K19, cached in `data/order/calendar/`); `"file"` uses `[engine.cna.quote_bar] holidays_file` alone |
| `[engine.*]`, `[markets.*]`, `[heartbeat.stop_times]` | Adjust as required; see configuration.md |

With the template, `reply_addr` is `"${KUNLUN_PROXY_HOST:-127.0.0.1}:4880"`: set
`KUNLUN_PROXY_HOST=198.51.100.20` in `/opt/kunlun/.env` instead of editing the file.

```bash
cp deploy/systemd/kunlun-order.service /etc/systemd/system/ && systemctl daemon-reload
systemctl enable --now kunlun-order
ss -ltn 'sport = :9999'                 # Confirm LISTEN state
journalctl -u kunlun-order -f
```

reply does not need to be online when order starts. Execution reports are journaled first; K6a reconnects in the
background and replays them in order after the connection is established. kunlun-quote should be running: without
it, resting A-share orders wait for bars and expire at the close, and the engine keeps its cached calendar (or the
holiday file). `journalctl -u kunlun-order | grep 'order.calendar:'` shows `loaded` at start and `applied version=…`
once kunlun-quote answers.

## 5. Middle Office host: system, data, position, account, dispatch, and reply

Required configuration: `configs/system/`, `configs/data/`, `configs/position/` (`position.toml`, `marks.toml`,
`quotes.toml`, `quote_watchlist.toml`), `configs/account/` (including `routes.toml`), `configs/dispatch/`,
`configs/reply/`, `configs/clients.toml`, `configs/instruments.toml`, and `configs/quote/cna_holidays.txt` (a copy
of the Trading Platform host's file, the fallback of account's off-hours queue for the years the trading calendar does not cover).

| File | Key | Required change |
|---|---|---|
| `system/system.toml` | `[launcher.data]`, `[launcher.position]`, `[launcher.account]`, `[launcher.dispatch]`, and `[launcher.reply]` `config` | `configs/<svc>/<svc>.toml` (relative to `/opt/kunlun`; template uses `configs/dev/...`) |
| | `[order_heartbeat] addr` | `203.0.113.30:9999` |
| | `[markets.fx]` / `[markets.cna]` | Trading sessions and weekdays (continuously open by default); keep `[markets.cna]` open all day while account's off-hours queue owns the A-share schedule |
| | `[manager] allowed_peers` | `["127.0.0.1", "192.0.2.10"]`: the gateway relays manager-app connections (K24, port 7778) |
| | `[client_update]` | `enabled = true` once releases are placed, `allowed_peers = ["127.0.0.1", "192.0.2.10"]` (the gateway relays update connections, K29, port 7780), `root = "./updates/trading-app"`, `require_signature = true` |
| | `[bootstrap] import_clients` | `"configs/clients.toml"` (imported once into an empty store), or `""` |
| | `[store.emergency] journal`, `[directory]`, `[position_query]`, `[admin_http]` | Keep the template values (journal `./data/system/emergency.jsonl`, publication at 08:00 Asia/Shanghai, admin interface on `127.0.0.1:7779`) |
| | `[quote_admin]`, `[redundant_channel.overrides.quote_admin]` | Template: `addr = "${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"` (K31 to kunlun-quote on the Trading Platform host: the read-only trading calendar status of the manager-app's page, `calendar.status`, and the fetch status of its quote subscriptions page, `quote.fetch_status`), two connection slots. Deploy kunlun-quote first; it lists `system` in `[admin_query] clients` |
| | `[risk]`, `[risk.estimate.fx]` | Keep the template values (the risk baseline waits 30 s for position's funding acknowledgment; risk changes published within 1 s); keep `[risk.estimate.fx] margin_bp` equal to account's `[risk.markets.fx] margin_bp` ([`docs/configuration.md` §7.18](../docs/configuration.md#718-risk-and-riskestimatefx-account-risk-control)) |
| | `[tasks]` | Template: `enabled = false`. Set `enabled = true` only after **every** account service runs the same release (an earlier account refuses every `trading` view that carries tasks); evaluation at 08:00 in `[directory] timezone`, A-shares only. Steps and rollback: [`docs/deployment.md` §2.12](../docs/deployment.md#212-tasks-kunlun-system) |
| `account/routes.toml` | `[[endpoint]] addr` | `203.0.113.30:9999` |
| `account/account.toml` | `[clordid] key` | Keep the `${KUNLUN_CLORDID_KEY}` reference and set the value in `.env` |
| | `[offhours_queue]`, `[offhours_queue.markets.cna]` | Template: enabled, A-share orders outside 09:29–14:55 wait in account and leave at 09:29 of the next trading day; `holidays_file = "../quote/cna_holidays.txt"` reads the Middle Office host's copy. Keep system's `[markets.cna]` open all day ([`docs/deployment.md` §2.7](../docs/deployment.md#27-off-hours-order-queue-kunlun-account)) |
| | `[calendar]`, `[redundant_channel.overrides.account_quote]` | Template: `source = "quote"`, `quote_addr = "${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"` (K30 to kunlun-quote on the Trading Platform host: the queue's A-share holidays follow its trading calendar, cached in `data/account/calendar/`), two connection slots; `source = "file"` uses the holiday file alone |
| | `[risk]`, `[risk.markets.cna]`, `[risk.markets.fx]` | Template: the risk engine on, A-shares `shadow` (checked and recorded, never refused), FX `off`; needs `[directory] enabled = true`. Raise a market to `enforce` only after the steps of [`docs/deployment.md` §2.11](../docs/deployment.md#211-risk-control-kunlun-account); `mode = "off"` or `engine = "passthrough"` is the emergency switch |
| `dispatch/dispatch.toml` | `[relay] allowed_peers` | `["192.0.2.10"]` (gateway only) |
| | `[relay] bind` | May bind to `198.51.100.20` |
| `reply/reply.toml` | `[intake] allowed_peers` | `["203.0.113.30"]` (order only) |
| `data/data.toml` | `[database]` | Keep the `${KUNLUN_DB_*}` references and set the values in `.env` |
| | `[system_store]`, `[system_store.database]` | Keep the `${KUNLUN_SYSTEM_DB_*}` references and set the values in `.env`; `allowed_peers` stays loopback |
| | `[ingest] bind`, `allowed_peers` | `0.0.0.0:9110` and `["127.0.0.1", "192.0.2.10"]`: the gateway asks for bar pages (K23) |
| | `[bars] source` | `"mysql_cross_db"` when kunlun-quote's store is the same MySQL instance (reads `kunlun_quote` with a `SELECT` grant); otherwise `"none"` |
| | `[instruments] source` | The same choice as `[bars] source` (template `"mysql_cross_db"`, the same grant): the instrument master pages of the gateway and kunlun-system's `instrument.*`; `"none"` answers them `unavailable` (E4004 in the manager-app). `/ready` shows `instruments` |
| | `[retention]`, `[spool] max_bytes` | Retention policy (log 30 days, audit kept, position history 90 days) and spool cap (1 GiB) |
| `position/position.toml` | `[charges.markets.*]` | Fee and tax rates per market (template: fee 0.1% on both sides, tax 0) |
| | `[position] instruments` | `"../instruments.toml"` (relative to `position.toml`) |
| | `[reconcile] fix_log_dir` | `"./logs"` = reply's `logs_dir`; position must run in reply's working directory, or use an absolute path |
| | `[quote]` | `enabled = true`, `source = "subscribe"`, `addr = "203.0.113.30:9130"` (kunlun-quote on the Trading Platform host), `subscriber = "position"`; `[redundant_channel.overrides.position_quote] slot_count = 2` |
| `reply/reply.toml` | `[position_link] enabled` | `true` (copies every report to position; never delays reply) |
| `dispatch/dispatch.toml` | `[position_link] enabled` | `true` (client position queries go to position; `false` answers them with `4004`) |
| `clients.toml` | Entire file | Production client records; **do not reuse development fixtures** (see §8) |
| `instruments.toml` | Entire file | Instrument file (static trading settings, not the daily instrument master); an empty file is ready with no instruments, leaving market inference to order |

All other addresses (7777, 7779, 9100, 9101, 9102, 7700, 9111, 9120, and 9121) are loopback-only; keep their template values.
7778 (kunlun-system's manager listener) accepts the Gateway host and is restricted by `[manager] allowed_peers` and the firewall.
7780 (kunlun-system's client-update listener) accepts the Gateway host and is restricted by `[client_update] allowed_peers` and the firewall.
9110 accepts the Gateway host for bar and instrument master pages and is restricted by `[ingest] allowed_peers` and the firewall.
account and dispatch report to kunlun-data at `127.0.0.1:9110` (`[data_log] enabled = true`); without it they keep
running and log throttled warnings. kunlun-position exports positions and PnL to the same listener
(`[data_export] enabled = true`); while kunlun-data is down it keeps computing and catches up afterwards.

With the templates, the cross-host keys above already reference variables, so the Middle Office host only sets them in
`/opt/kunlun/.env`: `KUNLUN_ORDER_HOST=203.0.113.30` (routes endpoint, order heartbeat, reply
`allowed_peers`, position `[quote] addr`, account `[calendar] quote_addr`, system `[quote_admin]
addr`), `KUNLUN_GATEWAY_HOST=192.0.2.10` (dispatch `[relay] allowed_peers`, data
`[ingest] allowed_peers`, system `[manager] allowed_peers` and `[client_update] allowed_peers`), the client secrets referenced by
`clients.toml`, and `KUNLUN_CLORDID_KEY` (account `[clordid] key`). The templates keep `127.0.0.1` in the allow lists in
addition to the configured peer.

kunlun-data needs the database settings in the same file. With MySQL (default backend):

```bash
KUNLUN_DB_BACKEND=mysql
KUNLUN_DB_HOST=198.51.100.40          # database host
KUNLUN_DB_PORT=3306
KUNLUN_DB_NAME=kunlun
KUNLUN_DB_USER=kunlun
KUNLUN_DB_PASSWORD='<password of the MySQL account>'
KUNLUN_DB_SSL_MODE=required
```

Check it before enabling the services; exit code 0 means the service can run against the database:

```bash
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-data db-check --config configs/data/data.toml'   # reads ./.env
```

With `KUNLUN_DB_BACKEND=sqlite`, the database is `data/data/kunlun.sqlite3` and is created on first start. An
unreachable database does not stop kunlun-data; `/ready` answers 503 and batches are spooled under `data/data/spool/`.

Bar pages (`[bars] source = "mysql_cross_db"`) need kunlun-data on the MySQL instance that holds `kunlun_quote` and
`GRANT SELECT ON kunlun_quote.* TO 'kunlun'@'%'` there; until kunlun-quote has created its tables, pages are answered
`unavailable` and `/ready` explains why under `bars` (readiness is not affected).

### 5.1 Select one operating mode

**A. Launcher mode (default, `[launcher] enabled = true`):** system starts data → position → account → dispatch → reply and
stops them in reverse order. Install and enable only `kunlun-system.service`:

```bash
install -m 0644 deploy/systemd/kunlun-system.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now kunlun-system
```

Child output appears in `journalctl -u kunlun-system`. system starts kunlun-data again after a crash (not after exit
codes 0, 2 and 6; at most 5 restarts within 10 minutes, `GET http://127.0.0.1:7779/admin/launcher`); the other
children only log an unexpected exit. Use `systemctl restart kunlun-system` to restart the group.

**B. Separate units (`[launcher] enabled = false`):** systemd manages and restarts each service independently
(`kunlun-data.service` keeps the launcher's rule with `RestartPreventExitStatus=2 6`):

```bash
install -m 0644 deploy/systemd/kunlun-{system,data,position,account,dispatch,reply}.service /etc/systemd/system/
systemctl daemon-reload
systemctl enable --now kunlun-system kunlun-data kunlun-position kunlun-account kunlun-dispatch kunlun-reply
```

Do not mix the modes. Enabling data, position, account, dispatch, or reply units while the launcher is active causes
port conflicts. Both modes keep position and reply in `/opt/kunlun`, so position finds reply's FIX log.

### 5.2 Verification

```bash
ss -ltnp | grep -E ':(7777|7778|7779|7780|9100|9101|9102|7700|9110|9111|9120|9121|8080|4880)\b'   # all but 7778/7780/8080/4880/9110 must use 127.0.0.1; 7780 only with [client_update] on
curl -s http://127.0.0.1:7779/ready     # system: store mode normal, manager listener, position link
curl -s http://127.0.0.1:7779/admin/launcher   # system: children with pid, state, restarts, last exit code
curl -s http://127.0.0.1:7779/admin/tasks | jq '{clock, today, next_run_us, last_run}'   # system with [tasks] on: clock "system", the newest 08:00 evaluation
sudo -u kunlun sh -c 'cd /opt/kunlun && bin/kunlun-system emergency status'   # no pending suspensions
curl -s http://127.0.0.1:9111/ready     # data: database connected and migrated, K11 listener, writer, spool; bars; system_store mode
curl -s http://127.0.0.1:9121/ready     # position: state recovered, K14/K15 listener bound
curl -s 'http://127.0.0.1:9121/admin/pnl?level=total'   # position: figures per market and currency
curl -s http://127.0.0.1:9121/admin/quote/watchlist     # position: subscription at kunlun-quote and marks per symbol
curl -s http://127.0.0.1:9100/ready     # account: K4 listener, ID range, sharded engines
curl -s 'http://127.0.0.1:9100/admin/query?type=summary'   # account: offhours_queue clock "system", next_release, holidays
curl -s 'http://127.0.0.1:9100/admin/query?type=summary' | jq '.offhours_queue.markets.cna.holidays.calendar'   # account: K30 calendar version, sha256, origin "quote", link_up
curl -s 'http://127.0.0.1:9100/admin/query?type=queue'     # account: orders waiting in the off-hours queue
curl -s 'http://127.0.0.1:9100/admin/query?type=summary' | jq '.risk'   # account: risk engine, market modes, per shard the risk day and ready
curl -s 'http://127.0.0.1:9100/admin/query?type=risk&account=<full_account>'   # account: one account's risk plan (limits, levels)
curl -s http://127.0.0.1:7700/ready     # dispatch: account link, relay, report ingress; position_link_up (not required)
curl -s http://127.0.0.1:7700/metrics
```

### 5.3 kunlun-system's database and first admin

kunlun-system keeps users, funds, accounts, banks and its ledger in `kunlun_system`, which kunlun-data owns
([`docs/deployment.md` §2.8](../docs/deployment.md#28-manager-functions-kunlun-system)). The template uses SQLite
(`data/data/system.sqlite3`). For the remote MySQL primary, create the database and account once, then set the variables:

```sql
CREATE DATABASE IF NOT EXISTS kunlun_system CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
CREATE USER IF NOT EXISTS 'kunlun_sys'@'%' IDENTIFIED BY '<password>' REQUIRE SSL;
GRANT ALL PRIVILEGES ON kunlun_system.* TO 'kunlun_sys'@'%';
```

```bash
KUNLUN_SYSTEM_DB_BACKEND=mysql
KUNLUN_SYSTEM_DB_HOST=198.51.100.40
KUNLUN_SYSTEM_DB_PORT=3306
KUNLUN_SYSTEM_DB_NAME=kunlun_system
KUNLUN_SYSTEM_DB_USER=kunlun_sys
KUNLUN_SYSTEM_DB_PASSWORD='<password of kunlun_sys>'
KUNLUN_SYSTEM_DB_SSL_MODE=required
KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH='<output of bin/kunlun-secret hash-password>'
```

While the remote primary is unreachable kunlun-data keeps these writes in `data/data/system-buffer.sqlite3` and replays them
later; never delete that file or `system-store-watermark.json`. Without a binary log (the MySQL server of `deploy/mysql/` has none) schedule a nightly
`mysqldump --single-transaction kunlun_system` (§10). Without `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` no admin is
created and nobody can sign in to the manager-app.

## 6. Gateway host: gateway

Required configuration: `configs/gateway/gateway.toml` and the server certificate under `configs/tls/`.

| Setting | Required change |
|---|---|
| `[gateway] bind`, `backup_ports` | Keep the template's `0.0.0.0:8888` and `[8889, 8890]`: the same service on three ports of one process, so a client whose path to 8888 is blocked reaches 8889 or 8890 (the Apps and `kunlun-cli` try them by default). Every port must be free, or the gateway does not start; open all three in the firewall (§9) |
| `[dispatch] addr` | `198.51.100.20:8080` |
| `[market]` | `enabled = true`, `quote_addr = "203.0.113.30:9130"` (kunlun-quote on the Trading Platform host), `subscriber = "gateway"`; `[redundant_channel.overrides.gateway_quote] slot_count = 2` across hosts |
| `[bars]` | `enabled = true`, `data_addr = "198.51.100.20:9110"` (kunlun-data on the Middle Office host); `[redundant_channel.overrides.gateway_data] slot_count = 2` |
| `[instruments]` | `enabled = true` once kunlun-data reads the instrument master and kunlun-quote fetches it, `data_addr = "198.51.100.20:9110"` (the `[bars]` channel); with `[market]` on every logged-in client is told of each version. Off, instrument requests are answered 4004 and the Apps show codes alone |
| `[manager]` | `enabled = true`, `system_addr = "198.51.100.20:7778"` (kunlun-system's manager listener on the Middle Office host) |
| `[client_update]` | `enabled = true` after kunlun-system serves `[client_update]`, `system_addr = "198.51.100.20:7780"` (kunlun-system's client-update listener on the Middle Office host); off, update hellos are answered 4004 `not_served` |
| `[tls] cert_path`, `key_path` | Keep the template values `'${KUNLUN_TLS_CERT:-}'` and `'${KUNLUN_TLS_KEY:-}'`; set the variables in `.env` (§6.1) |
| `[tls] dev_self_signed` | `false`, so that missing certificate variables stop the gateway instead of falling back to a development CA |
| `[guard]` | Size connection limits and ban thresholds for the client population |

With the template, `[dispatch] addr`, `[bars] data_addr`, `[instruments] data_addr`, `[manager] system_addr` and `[client_update] system_addr` use `${KUNLUN_PROXY_HOST:-127.0.0.1}` and
`[market] quote_addr` uses `${KUNLUN_ORDER_HOST:-127.0.0.1}`: set `KUNLUN_PROXY_HOST=198.51.100.20` and
`KUNLUN_ORDER_HOST=203.0.113.30` in `/opt/kunlun/.env`, and raise the `gateway_quote` slot count to 2 (the template's 1
fits a gateway on the order host). `KUNLUN_GATEWAY_HOST` only adds a SAN to the development certificate and has no
effect with a fixed certificate.

The gateway keeps the clients' market-data subscriptions in memory only; a restart clears them at kunlun-quote and
the clients' SDKs subscribe again after they reconnect.

### 6.1 TLS certificate installation

The gateway uses a server certificate issued by the deployment's own long-lived CA. Create the CA and the
server certificate **on an offline machine**, not on the Gateway host (full flow, rotation and CA replacement:
[`docs/deployment.md` §7](../docs/deployment.md#7-tls)):

```bash
kunlun-secret tls-cert init-ca --name 'kunlun gateway CA' --out-dir ./kunlun-ca      # once: ca.pem, ca.key
kunlun-secret tls-cert issue-server --ca-dir ./kunlun-ca \
  --san gateway.example.com --san 192.0.2.10 --out-dir ./gateway-tls                 # server.pem, server.key
```

List in `--san` every IP address or host name that clients put in the gateway address (`KUNLUN_GATEWAY_ADDR` of the
Apps' `connection.env`, `--addr` of `kunlun-cli`): clients verify the certificate against that host. Copy only
`server.pem` and `server.key` to the Gateway host; `ca.key` stays offline, and `ca.pem` goes to the clients (`certs/ca.pem` of
the App packages, `kunlun-cli --ca`).

```bash
install -d -o root -g kunlun -m 0750 /opt/kunlun/configs/tls
install -o root -g kunlun -m 0644 server.pem /opt/kunlun/configs/tls/
install -o root -g kunlun -m 0640 server.key /opt/kunlun/configs/tls/
cat >> /opt/kunlun/.env <<'EOF'
KUNLUN_TLS_CERT=/opt/kunlun/configs/tls/server.pem
KUNLUN_TLS_KEY=/opt/kunlun/configs/tls/server.key
EOF
```

- `server.pem` holds the server certificate followed by the CA certificate; certificates from another CA work the
  same way as long as the file is a PEM full chain (server certificate first) and the key is PKCS#8, PKCS#1, or SEC1.
- Set both variables or neither; with exactly one set the gateway refuses to start.
- Certificates load only at startup. To rotate, re-issue with the same CA, replace both files, and run
  `systemctl restart kunlun-gateway`; clients need no change. Only a new CA requires a new `certs/ca.pem` in every
  installation: online updates never deliver a CA certificate.
- Never commit private keys, `*.pem`, `*.key`, or `*.pfx`; `.gitignore` excludes them.

```bash
systemctl enable --now kunlun-gateway
ss -ltn '( sport = :8888 or sport = :8889 or sport = :8890 )'   # three LISTEN lines
journalctl -u kunlun-gateway | grep 'gateway.boot'    # listen addr="0.0.0.0:8888" backups="0.0.0.0:8889,0.0.0.0:8890"
journalctl -u kunlun-gateway | grep 'gateway.tls'     # loaded cert=... not_after=...
openssl s_client -connect gateway.example.com:8888 -servername gateway.example.com \
  -verify_hostname gateway.example.com -CAfile ca.pem </dev/null
```

### 6.2 Client App packages

Clients get the trading App as a package: the App and `kunlun-cli`, `connection.env` (the gateway address, its
backup ports and where the CA certificate is) and `certs/ca.pem`, plus a `.env` with their account when you prepare
one per client; never a password, never a private key. Build them on the machine that holds `ca.pem` (not the Gateway host),
with `scripts/dev/pack-client.sh` or `pack-client.ps1` from the repository
([`docs/deployment.md` §7.6](../docs/deployment.md#76-client-app-packages)). The connection comes from a profile in
`configs/app-connection/` (`--profile release`, the default) or, for a deployment of your own, from a connection
file kept outside the repository; the CA is copied in automatically from `--ca` (or the profile's default) after it
passed the checks (a CA certificate, no private key, at least 30 days left):

```bash
cat > ./gateway-connection.env <<'EOF'
KUNLUN_GATEWAY_ADDR=gateway.example.com:8888
KUNLUN_GATEWAY_BACKUP_PORTS=
KUNLUN_TLS_CA=certs/ca.pem;ca.pem
EOF
cargo build --release --locked -p kunlun-trading-app -p kunlun-cli     # once per App version
scripts/dev/pack-client.sh --bin-dir target/release --connection-file ./gateway-connection.env \
  --ca ./kunlun-ca/ca.pem --account A0010000002 --lang zh-CN --out-dir ./client-packages   # once per client
```

- The host of `KUNLUN_GATEWAY_ADDR` must be one of the `--san` values of the server certificate (§6.1). The backup
  ports share the host and the certificate: empty means 8889 and 8890, `none` no backup port.
- A public gateway address never goes into a file that git tracks (the scripts refuse it); keep such a connection
  file next to the CA, outside the repository.
- `--bin-dir` needs no Rust toolchain; pass `--target` when the executables were built for another platform
  (for example `x86_64-pc-windows-msvc` for Windows clients). A signed version directory of a release works as
  `--bin-dir` too, so the package holds exactly the released executables.
- Hand out `kunlun-trading-app-<version>-<target>-<account>.zip` (or `.tar.gz`) with its line from
  `client-packages/SHA256SUMS`; deliver the password separately. Never add `--password` to a client package:
  it stores the password in `.env` in plain text and is meant for your own test packages.
- Server certificate rotation and gateway restarts need no new packages. After a CA change (`docs/deployment.md`
  §7.8), every installation needs the new `certs/ca.pem` (updates never deliver it); rebuild the packages you hand
  out with the new `--ca` using the same command.

### 6.3 Manager-app packages

Managers and admins use the desktop manager-app on Windows; it connects through the gateway like the trading App,
with the same `connection.env` and `certs\ca.pem` next to its executable. Build it on a Windows machine with Node.js,
pnpm and Rust ([`docs/deployment.md` §7.9](../docs/deployment.md#79-manager-app-packages)):

```powershell
.\scripts\dev\pack-manager.ps1 -ConnectionFile .\gateway-connection.env -Ca .\kunlun-ca\ca.pem -Lang zh-CN
```

`-Profile` (`release` by default) or `-ConnectionFile` gives the connection, `-Ca` the CA; the script puts both into
the portable package and, as Tauri resources, into the installer. Hand out the NSIS installer or the portable zip
from `dist\` with its line from `dist\SHA256SUMS`; neither is code-signed. The installer downloads Microsoft Edge
WebView2 when it is missing. The manager-app has no online update: a new gateway address or CA reaches its users
with a new installer or package.

## 7. Startup and Shutdown Order

**Start Trading Platform host → Middle Office host → Gateway host:**

```bash
# Trading Platform host
systemctl start kunlun-quote
systemctl start kunlun-order
# Middle Office host (launcher mode)
systemctl start kunlun-system
# Middle Office host (separate-unit mode)
systemctl start kunlun-system kunlun-data kunlun-position kunlun-account kunlun-dispatch kunlun-reply
# Gateway host
systemctl start kunlun-gateway
```

- Start quote, then order first so account can route orders and K6a reports have a journal-backed destination; order
  subscribes its A-share symbols at quote over loopback (K19). quote also comes before order and account because both
  take its trading calendar (K19, K30); until it answers they use their cached calendar or holiday file.
- The Middle Office host order: system (7777) → data (9110, 9111; database in the background) → position (9121; recovers its state
  and reads reply's FIX log before binding 9120) → account (9101) → dispatch (account link, position link, 9102,
  8080) → reply (obtains ranges from system, connects to dispatch and position, and listens on 4880). Launcher mode enforces this sequence with TCP readiness
  probes. Separate-unit mode uses `After=`; every service also reconnects, so an ordering error only delays readiness.
- Start gateway last. Client login receives `6003` until dispatch is ready.

**Stop Gateway host → Middle Office host → Trading Platform host** in reverse order. Stop gateway first to reject new clients, then the Middle Office host; system stops reply →
dispatch → account → position → data and waits for draining, so data stores the last audit records and positions. Stop order,
then quote last; quote announces `shutting_down` to its subscribers and flushes its store. On SIGTERM, each service stops intake, drains, and flushes
durable state. Forced termination occurs only after the unit's `TimeoutStopSec` expires.

### 7.1 Announcing a stop

Clients learn of a stop only from a system announcement sent before it: the gateway sends nothing when it stops, and
once it is down nothing from the Middle Office host reaches them. Announcements are created on the Middle Office host only, with
`kunlun-system announce` over kunlun-system's loopback administration interface (`127.0.0.1:7779`), while
kunlun-system and kunlun-dispatch run. The CLI needs no privileges; run it as yourself, since it records `--operator`
(default `$USER`) in the announcement's audit trail:

```bash
# Middle Office host, before stopping the Gateway host: the maintenance notice to every client and manager, ended at kunlun-system's next start
/opt/kunlun/bin/kunlun-system announce send --code maintenance_upgrade --param minutes=10 --minutes 10 \
  --until-restart --audience all --wait 3
sleep 5                                                   # the lead: the Apps show it before their connections close
# Stop Gateway host → Middle Office host → Trading Platform host, upgrade (§10), start Trading Platform host → Middle Office host → Gateway host; then, once the gateway listens:
/opt/kunlun/bin/kunlun-system announce end --category maintenance --reason 'maintenance finished'
/opt/kunlun/bin/kunlun-system announce send --code maintenance_done --minutes 10 --audience all
/opt/kunlun/bin/kunlun-system announce list --all         # the maintenance notice ended (restart); maintenance_done active
```

- Exit codes: 0 done (kunlun-dispatch acknowledged it); 1 refused, the printed answer says why (404: this
  kunlun-system has no announcements, or `[announcements]` is off); 2 usage or connection error; 3 created, but no
  kunlun-dispatch acknowledged it, so the Apps online may not have it. None of them is a reason not to stop.
- `--until-restart` ends the notice when kunlun-system starts again, and reconnecting Apps take it down. Leave it out
  when the Middle Office host does not restart (a stop of the Gateway host or the Trading Platform host alone): the notice then ends after its minutes or with
  `announce end`.
- The lead is short. To give clients time to cancel orders, announce the maintenance earlier, for example
  `announce send --code maintenance_scheduled --param start=16:00 --param end=16:30 --minutes 60`; the
  `end --category maintenance` after the start ends it too.
- Only clients online before the stop see the notice; `announce catalog` lists the codes and their texts.

## 8. Client Data and Sensitive Configuration

- Keep secrets out of `clients.toml`: reference them as `password_hash = "${KUNLUN_CLIENT_<full_account>_PASSWORD_HASH}"`
  and put the values into `/opt/kunlun/.env` (`root:kunlun 0640`). `clients.toml` itself stays
  `root:kunlun 0640` and out of version control.
- Generate the values with `kunlun-secret hash-password` (see
  [`docs/configuration.md` §9.3](../docs/configuration.md#93-generating-password-hashes)).
- The accounts of `configs/dev/clients.toml` are development samples; production uses its own client data.
- A missing secret stops account and dispatch at startup with an error that names every missing variable;
  a missing `KUNLUN_DB_PASSWORD` stops kunlun-data the same way, and a missing or malformed `KUNLUN_CLORDID_KEY`
  stops account (exit code 2).
- The database password exists only in `/opt/kunlun/.env` on the Middle Office host; logs, `/ready`, and `db-check` show it as `***`.
- The ClOrdID key (`KUNLUN_CLORDID_KEY`) also exists only in `/opt/kunlun/.env` on the Middle Office host and is never logged. Back it
  up with the other secrets. Rotate it only between trading days: stop account (or system in launcher mode) before the
  account trading day rolls over, set the new value, and start it after the rollover
  ([`docs/deployment.md` §2.3](../docs/deployment.md#23-clordid-master-key)).
- dispatch loads `clients.toml` only at startup; restart dispatch after changes, or system in launcher mode. Changes to
  `.env` likewise take effect on restart.

## 9. Minimum Firewall Rules

| Host | Direction | Port | Source | Purpose |
|---|---|---|---|---|
| Gateway host | Inbound | 8888/tcp | Internet | K1 client TLS |
| Gateway host | Inbound | 8889/tcp, 8890/tcp | Internet | K1 client TLS on the gateway's backup ports (`[gateway] backup_ports`), the same service as 8888 |
| Middle Office host | Inbound | 8080/tcp | `192.0.2.10` (Gateway host) | K2 gateway relay |
| Middle Office host | Inbound | 7778/tcp | `192.0.2.10` (Gateway host) | K24 manager-app relay to kunlun-system; checked by system `[manager] allowed_peers` |
| Middle Office host | Inbound | 7780/tcp | `192.0.2.10` (Gateway host) | K29 trading-App update relay to kunlun-system; checked by system `[client_update] allowed_peers` |
| Middle Office host | Inbound | 4880/tcp | `203.0.113.30` (Trading Platform host) | K6a execution reports |
| Middle Office host | Inbound | 9110/tcp | `192.0.2.10` (Gateway host); the Trading Platform host only when it sends logs (optional) | K23 bar and instrument master pages; K11 cross-host intake; checked by data `[ingest] allowed_peers` |
| DB host | Inbound | 3306/tcp | `198.51.100.20` (Middle Office host), `203.0.113.30` (Trading Platform host) | kunlun-data and kunlun-quote to MySQL |
| Trading Platform host | Inbound | 9999/tcp | `198.51.100.20` (Middle Office host) | K5 orders and K8 heartbeat |
| Trading Platform host | Inbound | 9130/tcp | `198.51.100.20` (Middle Office host), `192.0.2.10` (Gateway host) | K18 position, K30 account (trading calendar), and K22 gateway subscriptions, and K31 system admin queries (trading calendar status), at kunlun-quote; checked by quote `[listener] allowed_peers` |
| Trading Platform host | Outbound | The ports of your sources | — | K21 kunlun-quote to the data sources you configure (K-line chain, exchange bars of the after-close revision and `bars-refetch --source sse`, trading calendar sites, instrument master); none with the shipped templates |
| All | — | All others | — | Deny; 7777, 7779, 9100, 9101, 9102, 7700, 9111, 9120, 9121, and 9131 bind to loopback only |

Gateway host, inbound (firewalld: `firewall-cmd --permanent --add-port=8888/tcp --add-port=8889/tcp --add-port=8890/tcp`,
then `firewall-cmd --reload`):

```text
    tcp dport { 8888, 8889, 8890 } accept                 # client TLS: the gateway and its backup ports (K1)
```

nftables example for the Middle Office host; apply the table above analogously to the Gateway host and the Trading Platform host:

```text
table inet kunlun {
  chain input {
    type filter hook input priority 0; policy drop;
    ct state established,related accept
    iif lo accept
    tcp dport 22 accept                                   # Administrative SSH; adjust for the environment
    ip saddr 192.0.2.10     tcp dport 8080 accept         # gateway relay
    ip saddr 192.0.2.10     tcp dport 7778 accept         # manager-app relay (K24)
    ip saddr 192.0.2.10     tcp dport 7780 accept         # trading-App update relay (K29)
    ip saddr 192.0.2.10     tcp dport 9110 accept         # gateway bar and instrument master pages (K23)
    ip saddr 203.0.113.30   tcp dport 4880 accept         # order execution reports
  }
}
```

Trading Platform host, inbound:

```text
    ip saddr 198.51.100.20  tcp dport 9999 accept         # account orders, system heartbeat
    ip saddr 198.51.100.20  tcp dport 9130 accept         # position quote subscription (K18), account trading calendar (K30), system calendar status (K31)
    ip saddr 192.0.2.10     tcp dport 9130 accept         # gateway market-data subscriptions (K22)
```

Services also enforce source allowlists through dispatch `[relay] allowed_peers`, reply `[intake] allowed_peers`,
data `[ingest] allowed_peers`, system `[manager] allowed_peers` and `[client_update] allowed_peers`, and quote
`[listener] allowed_peers`. Configure both application controls and the firewall as defense in depth.

## 10. Upgrades, Backups, and Data Retention

- **Upgrade:** Announce the maintenance on the Middle Office host (§7.1), stop Gateway host → Middle Office host → Trading Platform host, replace `/opt/kunlun/bin/`, start
  Trading Platform host → Middle Office host → Gateway host, then end the maintenance notices and announce `maintenance_done`. Preserve `data/`. Replace all
  executables of the Middle Office host together: dispatch and account exchange orders only when they carry the same K4 protocol
  version, otherwise clients get `6003`. The binaries are replaced while the services are stopped, so the
  announcement before the stop comes from the installed release; one without announcements refuses it (the
  `announce` command, or the endpoint, is missing) and the upgrade goes on without a notice.
- **Data that must be retained:**
  - `data/system/ranges/*-distribution.log`: allocated order_id and reply_seq ranges. Loss can cause duplicate IDs;
    **never delete these files**, and back them up.
  - `data/system/emergency.jsonl`: emergency suspensions not yet in `kunlun_system`. **Never edit or delete it**
    while `kunlun-system emergency status` lists pending ones. It and its archives
    `emergency-<UTC>.persisted.jsonl` (kept 30 days) hold password hashes: mode `0600`, encrypted backups only.
  - kunlun-system's database `kunlun_system` (users, funds, accounts, banks, ledger, publications, audit):
    schedule `mysqldump --single-transaction kunlun_system` against the remote MySQL primary (without a binary log, as on the server of `deploy/mysql/`, there is
    no point-in-time recovery), or copy `data/data/system.sqlite3` while kunlun-data is stopped. With MySQL,
    `data/data/system-buffer.sqlite3` holds writes not yet replayed to the remote primary (**never delete it** while data's
    `/ready` shows `buffer_rows` above 0) and `system-store-watermark.json` detects a remote primary restored from a backup.
  - `data/{dispatch,account,position}/directory-*.json`: the last applied directory publication of each consumer;
    the `auth` file holds password hashes.
  - `data/order/{fx,cna}/`: current-day order journals, including FIX tag 34 sequence numbers, ExecIDs, and unacknowledged reports.
  - kunlun-quote's store: the MySQL database `kunlun_quote`, or `data/quote/quote.sqlite3` while kunlun-quote is
    stopped (subscriptions, bars, the trading calendar's versions and emergency changes). `data/quote/quote-buffer.sqlite3`
    holds writes not yet replayed into MySQL; **never delete it** while it holds rows. A lost store loses the
    calendar's history: the next start imports the holiday file again and numbers the calendar from 1, and order and
    account accept it whatever its version.
  - Rolling back the trading calendar: quote `[calendar] enabled = false`, order and account
    `[calendar] source = "file"`, then restart them; the holiday files decide again. A kunlun-quote binary without the
    calendar needs the row `version = 3` deleted from `_quote_migrations` first, or it exits with code 6
    ([`docs/deployment.md` §2.10](../docs/deployment.md#210-trading-calendar-kunlun-quote)).
  - `data/account/`: trading-day-partitioned order/report cache WALs and audit records, and the off-hours queue's
    `queue/offhours.wal`, which belongs to no trading day; **never delete it** while `type=queue` lists orders.
  - Before rolling back to a release without the off-hours queue, or turning it off, empty the queue (wait for the
    release, or `POST /admin/queue/expire?order_id=<id>` for each remaining order); otherwise its orders stay
    `PendingNew` in account and are never sent.
  - `data/account/risk/`: each shard's risk engine (`shard-{n}/`: log generations, snapshot, `archive/`) and the due
    risk day (`day.json`); they belong to no trading day. **Never delete them** while account runs with `[risk]`: a
    lost directory forgets the day's use and the holds of working orders until the next risk day. Inspect and repair
    them with `bin/risk-wal` ([`docs/deployment.md` §2.11](../docs/deployment.md#211-risk-control-kunlun-account)).
  - Upgrading to the release with the tasks: kunlun-data first (schema version 3 of `kunlun_system`), then
    kunlun-system with `[tasks] enabled = false`, dispatch, and every account service; only then `[tasks] enabled =
    true` and a restart of kunlun-system; then the trading App and the manager App. Rolling an account service back to
    an earlier binary: set `[tasks] enabled = false`, restart kunlun-system, and publish once first
    ([`docs/deployment.md` §2.12](../docs/deployment.md#212-tasks-kunlun-system)). The task tables stay.
  - Upgrading to the release with the risk control: kunlun-data first (`kunlun_system` with the risk tables), then
    kunlun-system, dispatch, the trading App and the manager App, and account's `[risk]` last (an earlier account
    binary refuses the section). Rolling account back to an earlier binary: remove `[risk]` from its
    configuration first; `data/account/risk/` may stay for a later return.
  - `logs/{YYYYMMDD}/reply-fix.log`: raw inbound FIX; `reply-deadletter.bin`: reports that failed validation.
  - The kunlun-data database (`log_event`, `audit_event`): back up the MySQL database, or `data/data/kunlun.sqlite3`
    while kunlun-data is stopped. Retention deletes log rows after `[retention] log_days` (30); audit rows are kept.
  - `data/data/spool/`: batches already acknowledged to the senders and not yet in the database. **Never delete it**
    while it holds files; keep it on persistent storage, on the same file system as `data/data/`.
  - `data/data/dead-letter/`: input kunlun-data could not store; review it. Removed after `[retention] dead_letter_days`.
  - `data/position/`: position's daily WAL and snapshot directories (removed only after kunlun-data acknowledged
    their fills and they are older than `[position] keep_wal_days`), end-of-day exports `eod/{market}/{day}.jsonl`
    with their revisions `{day}.r{N}.jsonl`, and dead letters (`late_fill_expired` needs a manual correction). The
    database tables `position_*` hold the same records; `position_pnl_history` is purged after
    `[retention] position_history_days`, the other position tables are kept.
  - kunlun-data refuses a database whose applied migrations differ from the files built into its binary
    (checksum mismatch, exit code 6); applied migrations are never edited.
- Archive older trading-day directories according to the retention policy; retain the current and prior trading day locally.

## 11. Checklist

- [ ] `chronyc tracking` is healthy on all three hosts; system startup logs contain no `clock.unsynced` or `clock.offset.high`.
- [ ] The firewall opens only 8888/8889/8890 (Gateway host), 8080/7778/7780/4880/9110 (Middle Office host) and 9999/9130 (Trading Platform host) to other hosts (§9), plus 3306 on
      the database host to the Middle Office host and the Trading Platform host; the Trading Platform host reaches the three K-line sources and the two exchange sites over HTTPS.
- [ ] dispatch `[relay] allowed_peers`, reply `[intake] allowed_peers`, data `[ingest] allowed_peers`, system
      `[manager] allowed_peers` and `[client_update] allowed_peers`, and quote `[listener] allowed_peers` contain only
      the corresponding hosts.
- [ ] Trading-App updates: kunlun-system on the Middle Office host serves `[client_update]` (`require_signature = true`, root
      `/opt/kunlun/updates/trading-app`, `GET http://127.0.0.1:7779/admin/client-update` shows `root_state = "ok"`)
      before the gateway's `[client_update]` is switched on, and both before an App that checks for updates is
      released.
- [ ] the Middle Office host's `.env` holds `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` and, with the remote MySQL primary, `KUNLUN_SYSTEM_DB_*`; data's
      `/ready` shows the expected `system_store.mode` (`direct` or `sqlite`); system's `/ready` shows store mode
      `normal`; the first admin can sign in through the gateway with the manager-app; a nightly backup of
      `kunlun_system` is scheduled; `data/system/` is backed up encrypted.
- [ ] kunlun-quote runs before kunlun-order on the Trading Platform host; `kunlun-quote --probe-only` gets bars from every source of the chain (at least from the primary), `kunlun-quote db-check`
      exits 0, `/admin/subscriptions` on `127.0.0.1:9131` lists `order-cna`, `position`, `gateway`, and `account`
      online, and `configs/quote/cna_holidays.txt` covers the current year.
- [ ] Trading calendar: with `crawl = true`, the Trading Platform host reaches the configured calendar sites (§4.1); `GET http://127.0.0.1:9131/admin/calendar`
      shows the current year `applied` from `sse`, no `error` alert, and `next_run_us`; `curl -s
      http://127.0.0.1:9131/metrics | grep kunlun_quote_calendar_` lists the calendar gauges; quote, order
      (`order.calendar: applied`, `data/order/calendar/cna.json`), and account (summary
      `offhours_queue.markets.cna.holidays.calendar`, `origin = "quote"`, `link_up = true`) hold the same version and
      `sha256`.
- [ ] After-close revision (when enabled): the Trading Platform host reaches the configured `[markets.cna.source.sse] base_url` (§4.1); after 15:20 on a trading day
      `GET http://127.0.0.1:9131/admin/fetch` shows `revise.state` `done` with `failed` 0.
- [ ] Instrument master: the Trading Platform host reaches the configured instrument-master endpoints, or `files_dir` holds the
      recorded lists (§4.1); `GET http://127.0.0.1:9131/admin/instruments` shows today `ready` after
      08:00 on a trading day; kunlun-data's `/ready` shows `instruments.ok = true`; the gateway's `[instruments]` and
      `[market]` are on ([`docs/deployment.md` §2.13](../docs/deployment.md#213-instrument-master-kunlun-quote-kunlun-data-gateway)).
- [ ] gateway has `dev_self_signed = false`, `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY` set in the Gateway host's `.env`, and
      correct certificate/private-key permissions; `ca.key` is on no host.
- [ ] `clients.toml` contains no development fixtures and has mode `0640`.
- [ ] `/opt/kunlun/.env` exists on every host with that host's variables, mode `0640`; the service logs show
      `env.file ... loaded=true`.
- [ ] the Middle Office host's `.env` holds `KUNLUN_CLORDID_KEY` (backed up, the same on every account instance); the account log
      shows `account.boot: clordid.ready`.
- [ ] the Middle Office host has `configs/quote/cna_holidays.txt` with the same contents as the Trading Platform host; the coming year is covered by the
      trading calendar or, with the calendar off, by the file (no `account.queue: holidays.coverage` at startup other
      than its `source=quote` form while kunlun-quote waits for that year's notice); `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` is set
      nowhere, and the account summary shows `offhours_queue.clock = "system"` and `next_release` at 09:29 of a
      trading day.
- [ ] `curl http://127.0.0.1:7700/ready`, `curl http://127.0.0.1:9100/ready`, `curl http://127.0.0.1:9111/ready`, and
      `curl http://127.0.0.1:9121/ready` return HTTP 200; `kunlun-data db-check` exits 0.
- [ ] position runs in reply's working directory (or has an absolute `[reconcile] fix_log_dir`); `/admin/reconcile`
      shows the FIX log directory and passes; `kunlun_position_rollup_mismatch_total` and
      `kunlun_position_late_fills_expired_total` stay 0.
- [ ] `kunlun-cli` `positions` and `pnl` through the Gateway host answer with status 0; `md sub 600519` answers with the
      current value, and `bars 600519 from=... to=...` with `result=ok` once kunlun-data reads kunlun-quote's bars.
- [ ] Submit an order with `kunlun-cli` through the Gateway host and receive its execution report.
- [ ] Risk control: account's `/ready` shows every tracked market ready in `risk_markets` after 08:05 and the summary's
      `risk.shards[].day` is today; `kunlun-cli` `plan` answers with status 0; before a market goes to `enforce`, its
      `account.risk: shadow.would_reject` lines are reviewed, FX accounts hold cash in their quote currencies, managers
      have set upper levels for the symbols to be bought, and `risk-wal` is on the Middle Office host.
- [ ] Tasks (with `[tasks] enabled = true`): every account service runs the release; `GET :7779/admin/tasks` answers
      with `clock = "system"`; after 08:05 `last_run.day` is today with an empty `failed`; `kunlun-cli` `tasks`
      answers with status 0.
