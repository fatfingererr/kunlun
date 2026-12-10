# kunlun Configuration Reference

This document covers every section and key in the configuration files for the nine kunlun services (gateway, dispatch, account, order, reply, system, data, position, and quote; data is in §12, position in §13, quote in §14), plus the formats of the shared `clients.toml` and `instruments.toml` data files, the account routing table `routes.toml`, the holiday file and the files of the A-share trading calendar (§11), and the two settings files of the desktop Apps, `connection.env` and the manager-app's `.env` (§15).

- Source-code defaults (`Default` implementations and `#[serde(default = ...)]`) are authoritative.
- When a `configs/dev/` template differs from the program default, the table also lists it as "Template: ...".
- "Minimum N" means the program clamps smaller values to N at runtime without reporting an error.

---

## 1. General Rules

### 1.1 File Overview

| File | Consumer | Contents |
|---|---|---|
| `configs/dev/gateway/gateway.toml` | gateway | External TLS listener, dispatch relay address, connection protection, market-data subscriptions (K22), bar pages and instrument master pages (K23) with the instrument master notices, and the manager-app relay to kunlun-system (K24) |
| `configs/dev/dispatch/dispatch.toml` | dispatch | Relay listener, report ingress, account connection, rate limits, and the `auth` view of the daily directory (K25) |
| `configs/dev/account/account.toml` | account | Account service, WALs, sharding, sequence ranges, ClOrdID master key reference, market parameters, the off-hours order queue with the trading calendar it follows from kunlun-quote (K30), and the `trading` view of the daily directory (K7) |
| `configs/dev/account/routes.toml` | account | K5 routing table, endpoints, and rules |
| `configs/dev/order/order.toml` | order | Order intake, simulation engines (A-shares filled on quote bars, `[engine.cna.quote_bar]`), the subscription at the quote service (K19) and the trading calendar it carries (`[calendar]`), reports, journal, and market parameters |
| `configs/dev/reply/reply.toml` | reply | Report ingress, sequence ranges, dispatch connection, and persistence |
| `configs/dev/system/system.toml` | system | Sequence-range allocation, child-service launcher (kunlun-data restarted after a crash), order heartbeat, session schedules, and the manager back end: store persisted through kunlun-data (K28, K12), manager listener (K24), first admin, daily directory, emergency journal, PnL link to position (K27), administration interface (§7.9–§7.15) |
| `configs/dev/data/data.toml` | data | Database connection and migrations, K11 log and K17 position intake, bar and instrument master queries of the gateway (K23) and kunlun-system (K12; `[instruments]`, §12.15), batch writer, spool, retention, admin endpoint, and kunlun-system's store (K28 write sets, `system_*` queries; database `kunlun_system`, §12.13) |
| `configs/dev/position/position.toml` | position | Report intake (K14), client queries and target changes (K15) and kunlun-system's PnL queries (K27), fee and tax rules, marks, the quote subscription (K18), export to data (K17), FIX-log read-back, rollover, the clients' trading targets and the trading calendar of their target day (`[targets]`, `[calendar]`), and the `funding` view of the daily directory (K26) |
| `configs/dev/position/marks.toml`, `quotes.toml`, `quote_watchlist.toml` | position | Manual marks, quotes of the development quote source, symbols always on the quote list (§13) |
| `configs/dev/quote/quote.toml` | quote | Subscription listener (K18, K19, K22, K30) and its admin queries (`0x1A`), subscriber allowlist, push hub, store (MySQL or SQLite), A-share fetch schedule, data source, the A-share trading calendar crawled from the exchanges (`[calendar]`, `[admin_query]`), the daily A-share instrument master (`[markets.cna.instruments]`, §14.17), and admin endpoint (§14) |
| `configs/dev/quote/cna_holidays.txt` | quote, order, account | A-share exchange holidays: imported by quote's trading calendar, and the fallback for the years the calendar does not cover (§11) |
| `{data_dir}/calendar/cna.json`, `cna_holidays.generated.txt` | written by quote, order, and account | The trading calendar each service last used (its snapshot, and the same dates in the holiday-file format); read back by order and account at their next start (§11) |
| `configs/dev/clients.toml` | dispatch, account | Client records, accounts, and password hashes |
| `configs/dev/instruments.toml` | account, position, quote | Instrument file (static trading settings, §10); order does not read this file. Not the daily instrument master (§14.17) |
| `.env` (git-ignored; template `.env.example`) | every service | Host addresses, client secrets, the ClOrdID master key, the first manager-app admin's password hash, and the database settings that the files above reference as `${NAME}` (see §1.8) |
| `connection.env` next to the executable of each desktop App (profiles `configs/app-connection/{dev,release}.env`) | `kunlun-trading-app`, `kunlun-chan`, `kunlun-manager-app` | The connection: gateway address, backup ports, where the CA certificate is (`certs/ca.pem`); the manager-app's direct address. Belongs to the App: packages and installers provide it, every trading-App update replaces it (§15) |
| `.env` of the manager-app (template `apps/kunlun-manager-app/package/.env.example`) | `kunlun-manager-app` | Personal settings: sign-in user, language and time zone, retry limits of writes (§15) |

### 1.2 Format and Unknown Keys

All configuration files are TOML and are deserialized with serde. Omitted keys and sections use program defaults.

Every configuration structure uses `deny_unknown_fields`. Misspelled keys and sections that do not belong to a service, such as `[markets]` in `gateway.toml` or `[shutdown]` in `system.toml`, cause startup to fail.

| Service/file | Scope that rejects unknown keys |
|---|---|
| gateway | Top level and every section, including gateway-specific `[logging]` and `[shutdown]`, `[market]` with `client_keepalive`, `[bars]`, and all `[redundant_channel]` subtables |
| dispatch | Top level and every section, including `[logging]`, `[shutdown]`, `[data_log]`, and all `[redundant_channel]` subtables |
| account | Top level and every section, including `[logging]`, `[shutdown]`, all `[redundant_channel]` subtables, keys within `[markets.*]`, every `sessions` entry, `[offhours_queue]`, every `[offhours_queue.markets.*]` table, every `windows` entry, and `[calendar]`; `[markets]` and `[offhours_queue.markets]` subtable names may only be `fx` or `cna` |
| order | Top level and every section, including `[engine.*]`, `[engine.*.chaos]`, `[engine.*.quote_bar]`, `[quote_link]`, `[calendar]`, `[logging]`, `[shutdown]`, all `[redundant_channel]` subtables, keys within `[markets.*]`, and every `sessions` entry; `[markets]` may only contain `fx` and `cna` |
| reply | Top level and every section, including `[logging]`, `[shutdown]`, and all `[redundant_channel]` subtables |
| system | Top level and every section, including system-specific `[markets.*]`, every `[launcher.<child>]`, `[store.emergency]`, `[logging]`, and all `[redundant_channel]` subtables |
| data | Top level and every section, including `[query]`, `[bars]`, `[system_store]`, `[system_store.database]`, `[logging]`, `[shutdown]`, and all `[redundant_channel]` subtables |
| position | Top level and every section, including `[charges.markets.*]` rules, `[data_export] mark_refresh_ms`, `[markets.*]`, `[logging]`, `[shutdown]`, and all `[redundant_channel]` subtables; the manual-mark, quotes, watchlist, and opening files |
| quote | Top level and every section, including every `[registry.subscribers.<name>]`, `[database.buffer]`, `[markets.cna]` with its `schedule`, `source`, and `breaker` tables and every `sessions` entry, `[markets.fx]`, `[calendar]`, `[admin_query]`, `[logging]`, `[shutdown]`, and all `[redundant_channel]` subtables; `[markets]` may only contain `cna` and `fx` |
| `routes.toml` | Top level, `[order_routing]`, `[endpoint_defaults]`, every `[[endpoint]]`, and every `[[route]]` |
| `clients.toml` | Top level and every `[[client]]` entry |
| `instruments.toml` | Top level and every `[[instrument]]` entry |

The only unchecked value is `<label>` in `[redundant_channel.overrides.<label>]`. A misspelled label does not produce an error, but the override is never read.

Empty files cause dispatch, order, reply, system, and quote to start with all defaults (quote then listens on loopback only and keeps its store in a local SQLite file). An empty gateway file fails because `[tls] enabled` defaults to `true`, but neither certificate files nor `dev_self_signed` are configured. An empty account file fails because `[clordid] key` has no default (§4.12). An empty data file fails because the default MySQL backend needs `[database] password`.

If a configuration file cannot be read, parsed, or validated, the service exits immediately. order uses exit code 1; every other service uses exit code 2.

### 1.3 Configuration Paths and Precedence

Each service resolves its configuration file in this order:

1. Command-line `--config <path>`; `--config=<path>` is also accepted, and every service except account accepts `-c <path>`.
2. If `KUNLUN_CONFIG_DIR` is set: `$KUNLUN_CONFIG_DIR/<service>/<service>.toml`.
3. Otherwise: `./configs/dev/<service>/<service>.toml`, relative to the working directory.

"Configuration directory" means `KUNLUN_CONFIG_DIR`, or `./configs/dev` when unset. It is used only by steps 2 and 3 above and by dispatch's `{configuration directory}/clients.toml` default when `[customer] clients_path` is unset.

system always starts child services with `--config <[launcher.*] config>`, so `[launcher.*] config` alone selects each child's configuration file, independently of `KUNLUN_CONFIG_DIR`. The default location of dispatch's `clients.toml` still depends on `KUNLUN_CONFIG_DIR` because child processes inherit system's environment.

### 1.4 Relative-Path Bases

| Key | Base for relative paths |
|---|---|
| account `[account] routes`, `clients`, and `instruments` | Directory containing the account configuration file |
| account `[account] data_dir` | Working directory |
| account `[offhours_queue.markets.<market>] holidays_file` | Directory containing the account configuration file |
| account `[offhours_queue] store_dir` and `[calendar] cache_dir` | account `[account] data_dir` |
| dispatch `[customer] clients_path` | Working directory; defaults to `{configuration directory}/clients.toml` |
| gateway `[tls] cert_path`, `key_path`, and `[logging] dir` | Working directory |
| gateway `[tls] dev_ca_file` | gateway `[logging] dir` |
| order `[order] data_dir` | Working directory |
| order `[calendar] cache_dir` | order `[order] data_dir` |
| order `[engine.cna.quote_bar] holidays_file` | Directory containing the order configuration file |
| reply `[reply] logs_dir`, `[fix_log] dir`, and `[dead_letter] dir` | Working directory |
| system `[system] data_dir` | Working directory |
| system `[store.emergency] journal` and `[bootstrap] import_clients` | Working directory; an empty `journal` is `{[system] data_dir}/emergency.jsonl` |
| system `[client_update] root` | Working directory (`/opt/kunlun` under systemd, the repository root under `start-all` and `start-proxy-host.sh`) |
| data `[system_store] buffer_path` and `[system_store.database] sqlite_path` | Working directory; empty values are `{[data] data_dir}/system-buffer.sqlite3` and `{[data] data_dir}/system.sqlite3` |
| dispatch, account, and position `[directory] last_applied` | Working directory; an empty value is `{[account] data_dir}/directory-trading.json` (account) or `{[position] data_dir}/directory-funding.json` (position) |
| data `[data] data_dir` and `[database] sqlite_path` | Working directory |
| position `[position] data_dir` and `[reconcile] fix_log_dir` | Working directory (the same as reply's, so `./logs` is reply's FIX log) |
| position `[position] instruments`, `[marks] manual_file`, `[opening] file`, `[targets] holidays_file`, `[quote] file`, and `watchlist_file` | Directory containing the position configuration file |
| position `[calendar] cache_dir` | position `[position] data_dir` |
| data `[bars] sqlite_path` | Working directory |
| quote `[quote] instruments`, `[markets.cna] holidays_file`, and `[markets.cna.source] bars_dir` | Directory containing the quote configuration file |
| quote `[quote] data_dir`, `[database] sqlite_path`, and `[database.buffer] path` | Working directory; the trading calendar's files are always `{[quote] data_dir}/calendar/` |
| system `[launcher.*] config` | Child service's working directory, inherited from system |
| system `[launcher.*] binary` without `/` or `\` | Search `{working directory}/bin`, the system executable's directory, `{working directory}/target/release`, then `{working directory}/target/debug`; append the platform extension automatically (`.exe` on Windows) |
| Environment variable `KUNLUN_CONFIG_DIR` | Working directory |
| Environment variable `KUNLUN_ENV_FILE` and the default `.env` | Working directory |

Absolute paths are always used unchanged.

### 1.5 Environment Variables

| Variable | Consumer | Purpose |
|---|---|---|
| `KUNLUN_CONFIG_DIR` | Every service; dispatch | Configuration directory; see §1.3. dispatch also uses it to locate the default `clients.toml` |
| `RUST_LOG` | Every service | `tracing` EnvFilter expression; overrides `[logging] level` when set |
| `TOKIO_WORKER_THREADS` | Every service, read by the Tokio runtime | Number of asynchronous runtime worker threads; defaults to the logical CPU count. It must be a positive integer or runtime construction aborts. Child services launched by system inherit system's environment |
| `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` | account | Test and verification hook: the off-hours queue reads its time from this file (one RFC 3339 instant, which stands still until the file changes) instead of the system clock (§4.13). Never set in production; account logs `account.queue: clock.file` and the summary shows `offhours_queue.clock = "file:<path>"` |
| `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` | system | Test and verification hook: the tasks (§7.19) read their time from this file (one RFC 3339 instant such as `2026-11-12T08:00:01+08:00`, read again on every tick of the schedule) instead of the system clock: the evaluation day and time, and every "today" of the `task.*` operations (deadline check, `judged_from`, `days_left`). The times the rows record stay real. A missing or unreadable file keeps the last reading (the system clock before the first good one). Never set in production; `/admin/tasks` shows `clock = "file:<path>"` and the start line `system.tasks: start … clock=file:<path>` |
| `KUNLUN_ORDER_FAULT_REJECT_EVERY_N` | order | Fault injection: reject one business packet with an envelope Reject every N packets. A value greater than zero overrides `[order] fault_reject_every_n`; zero, blank, or invalid values fall back to the configured value |
| `KUNLUN_PASSWORD` | `kunlun-cli` | Login password when `--password` is omitted; if neither is present, read one line from standard input |
| `KUNLUN_ANNOUNCE_LEAD_S` | the dev scripts (`scripts/lib/announce.sh`, `scripts/lib/announce.ps1`) | Seconds between a maintenance announcement before a stop and the stop (default `5`) |
| `KUNLUN_OPERATOR` | the dev scripts | Operator name recorded with the announcements they send (`--operator`); default `$USER` (`$env:USERNAME` on Windows). `kunlun-system announce` itself defaults `--operator` to `USER` or `USERNAME` |
| `KUNLUN_GATEWAY_ADDR`, `KUNLUN_TLS_CA` | the trading App and the manager-app (`connection.env`, §15), the SDK examples | The gateway `host:port` and the CA certificate file. The Apps read them from `connection.env` next to the executable; a process environment variable of the same name overrides the file key by key, for development and operations only. The same keys in an App's `.env` are ignored with a log line. The SDK examples take them from their options or the environment |
| `KUNLUN_GATEWAY_BACKUP_PORTS` | the trading App and the manager-app (`connection.env`, or the process environment), the SDK examples | Backup ports of the gateway on the host of `KUNLUN_GATEWAY_ADDR`, comma-separated, at most 4, tried in order while the address cannot be connected to (K1, §1.6). Unset or empty: `8889,8890`; `none`: no backup port; an item that is not a port from 1 to 65535 is skipped with a warning, and a value without any usable port gives the default (`kunlun_client::parse_backup_ports`). `kunlun-cli` takes the same list as `--backup-ports` |
| `KUNLUN_MANAGER_USER`, `KUNLUN_MANAGER_PASSWORD` | `kunlun-cli manager` | Username (otherwise `admin`) and password when `--user` / `--password` are omitted; without either password one line is read from standard input |
| `KUNLUN_MANAGER_RETRY_MAX_MS`, `KUNLUN_MANAGER_RETRY_CAP_MS`, `KUNLUN_MANAGER_RETRY_QUEUE` | `kunlun-manager-client` (`kunlun-cli manager`, the manager-app) | Retry policy of writes: time limit of one write (default `600000`), longest wait between two retries (`15000`), writes waiting for a retry at once (`20`). A value that is not a positive integer is logged and the defaults kept (§15) |
| `KUNLUN_ENV_FILE` | every service | Path of the dotenv file; `./.env` when unset (see §1.8) |
| `KUNLUN_*_HOST`, `KUNLUN_TLS_CERT`, `KUNLUN_TLS_KEY`, `KUNLUN_CLORDID_KEY`, `KUNLUN_DB_*`, `KUNLUN_QUOTE_DB_*`, `KUNLUN_SYSTEM_DB_*`, `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` | config files | Referenced as `${NAME}` inside the config files; full list in §1.8.4 |
| `KUNLUN_TEST_MYSQL_URL` | kunlun-data tests | MySQL URL for the `#[ignore]` MySQL integration tests (`mysql://user:password@host:3306/db?ssl-mode=required`); never read by a service. See [development](development.md) |
| `KUNLUN_TEST_MYSQL_QUOTE_DB` | kunlun-data tests | Optional database of the MySQL test of bar queries read across databases; defaults to the database of `KUNLUN_TEST_MYSQL_URL` |
| `KUNLUN_QUOTE_TEST_MYSQL_URL` | kunlun-quote tests | MySQL URL of a disposable database for the `#[ignore]` MySQL test of the quote store; never read by a service |
| `KUNLUN_COMPOSE_DB_BACKEND` | `docker-compose.dev.yml` only | Backend of kunlun-data in the Compose simulation: `sqlite` (default) or `mysql`. Read by Compose, not by any service, and not listed in `.env.example` |
| `KUNLUN_COMPOSE_QUOTE_DB_BACKEND` | `docker-compose.dev.yml` only | Backend of kunlun-quote's store in the Compose simulation: `sqlite` (default) or `mysql`. Read by Compose only, and not listed in `.env.example` |
| `KUNLUN_COMPOSE_SYSTEM_DB_BACKEND` | `docker-compose.dev.yml` only | Backend of kunlun-data's system store (`kunlun_system`) in the Compose simulation: `sqlite` (default) or `mysql`. Read by Compose only, and not listed in `.env.example` |

`kunlun-common` also provides helpers for `KUNLUN_SOCKET_DIR` (the UDS socket directory) and `TOKIO_EVENT_INTERVAL`, but no service currently calls them, so setting either variable has no effect. `KUNLUN_BUILD_DATE` is a compile-time variable and is not read at runtime.

### 1.6 Connection IDs and Default Addresses

| ID | Direction | Listener (default address) | Client setting |
|---|---|---|---|
| K1 | Internet client → gateway (TLS) | gateway `[gateway] bind` (`0.0.0.0:8888`), and `[gateway] backup_ports` on the same host (none by default; 8889 and 8890 in the templates) | Client tool `--addr` and `--backup-ports` (default `8889,8890`); `KUNLUN_GATEWAY_ADDR` and `KUNLUN_GATEWAY_BACKUP_PORTS` of the Apps' `connection.env` (§15) |
| K2 | gateway → dispatch relay | dispatch `[relay] bind` (`0.0.0.0:8080`) | gateway `[dispatch] addr` |
| K4 | dispatch ↔ account | account `[account_link] bind` (`127.0.0.1:9101`) | dispatch `[account_link] addr` |
| K5 | account → order | order `[order] bind` (`0.0.0.0:9999`) | account `routes.toml` `[[endpoint]] addr` |
| K6a | order → reply | reply `[intake] bind` (`0.0.0.0:4880`) | order `[report] reply_addr` |
| K6b | reply → dispatch | dispatch `[reply_ingress] bind` (`127.0.0.1:9102`) | reply `[dispatch_link] addr` |
| K7 | account → system (ranges, control, and the `trading` view of the daily directory) | system `[system] bind` (`127.0.0.1:7777`) | account `[system] addr` |
| K8 | system → order heartbeat | order `[order] bind`, sharing the K5 port | system `[order_heartbeat] addr` |
| K9 | system readiness probes for child services | account 9101, dispatch 9102, reply 4880 | system `[launcher.*] probe_addr` |
| K10 | reply → system | system `[system] bind` (`127.0.0.1:7777`) | reply `[reply_seq] system_addr` |
| K11 | account, dispatch → data (log events and audit records) | data `[ingest] bind` (`127.0.0.1:9110`; template `0.0.0.0:9110`) | account and dispatch `[data_log] addr` |
| K12 | Data queries (`0x11`) on the data listener: the gateway's bar, instrument master and fill history pages (K23) and kunlun-system's `system_*`, instrument master and fund days reads (on its K28 channel) | data `[ingest] bind`, sharing the K11 port | gateway `[bars]` and `[instruments]` `data_addr`, system `[store] data_addr` |
| K13 | system readiness probe for data | data `[ingest] bind` (9110) | system `[launcher.data] probe_addr` |
| K14 | reply → position (report copies) | position `[intake] bind` (`127.0.0.1:9120`) | reply `[position_link] addr` |
| K15 | dispatch → position (client position queries) | position `[intake] bind`, sharing the K14 port | dispatch `[position_link] addr` |
| K16 | system readiness probe for position | position `[intake] bind` (9120) | system `[launcher.position] probe_addr` |
| K17 | position → data (positions and PnL) | data `[ingest] bind`, sharing the K11 port | position `[data_export] addr` |
| K18 | position → quote (subscription; queries with `source = "service"`) | quote `[listener] bind` (`127.0.0.1:9130`; template `0.0.0.0:9130`) | position `[quote] addr` |
| K19 | order → quote (subscription of the symbols with resting orders) | quote `[listener] bind`, same port | order `[quote_link] addr` |
| K21 | quote → market data sources you configure (outbound; none with the templates, which read recorded files): the K-line chain, the exchange's bars of the after-close revision, the calendar sites, the instrument master's endpoints | — | quote `[markets.cna.source.tencent]`, `[markets.cna.source.eastmoney]`, `[markets.cna.source.sina]` and `[markets.cna.source.sse]` `base_url`; `[markets.cna.instruments.eastmoney]` and `[markets.cna.instruments.sina]`; `[calendar]` URLs |
| K22 | gateway → quote (subscription of the symbols the client connections want; the `instruments` feature with `[instruments]`) | quote `[listener] bind`, same port | gateway `[market] quote_addr` |
| K23 | gateway → data (bar, instrument master and fill history pages); position → data (bar pages, for the daily price ranges of the max drawdown) | data `[ingest] bind`, sharing the K11 port | gateway `[bars] data_addr`, `[instruments] data_addr`, `[fills] data_addr`; position `[bars] data_addr` (empty: its `[data_export] addr`) |
| K24 | gateway → system (manager-app connections, first frame `0x02`, relayed with the relay header) | system `[manager] bind` (`0.0.0.0:7778`) | gateway `[manager] system_addr` |
| K25 | dispatch → system (`auth` view of the daily directory; system announcements with `[announcements] enabled`) | system `[system] bind`, sharing the K7 port | dispatch `[directory] system_addr` |
| K26 | position → system (`funding` view of the daily directory) | system `[system] bind`, sharing the K7 port | position `[directory] system_addr` |
| K27 | system → position (PnL, lots, and cash queries, `0x17`) | position `[intake] bind`, sharing the K14 port | system `[position_query] addr` |
| K28 | system → data (system store write sets, `0x18`) | data `[ingest] bind`, sharing the K11 port | system `[store] data_addr` |
| K29 | gateway → system (trading-App update connections, first frame `0x03`, relayed with the relay header) | system `[client_update] bind` (`0.0.0.0:7780`) | gateway `[client_update] system_addr` |
| K30 | account → quote (the A-share trading calendar for the off-hours queue: no symbol, the `calendar` feature) | quote `[listener] bind`, same port as K18 | account `[calendar] quote_addr` |
| K31 | system → quote (the read-only trading calendar status of `calendar.status` and the fetch status of `quote.fetch_status`, admin queries `0x1A`) | quote `[listener] bind`, same port as K18 | system `[quote_admin] addr` |

quote's listener answers the admin queries (`0x1A`) of K31 from the clients of its `[admin_query] clients` (§14.16).

Other listeners are dispatch's `[http] bind` admin endpoint (`127.0.0.1:7700`), account's `[account] http_bind` admin endpoint (`127.0.0.1:9100`), data's `[admin] bind` admin endpoint (`127.0.0.1:9111`), position's `[admin] bind` admin endpoint (`127.0.0.1:9121`), quote's `[admin] bind` admin endpoint (`127.0.0.1:9131`), and system's `[admin_http] bind` administration interface (`127.0.0.1:7779`).

By default, the K4, K6b, K7, K10, K11, and K14/K15 listeners bind only to loopback. account, dispatch, reply, system, data, and position must therefore run on the same host under the default configuration; gateway and order may run on separate hosts (see §8.2). position also reads reply's FIX log, so it shares reply's host and working directory. quote runs on the order host (K19 stays on loopback); its template listener and data's template listener bind every interface so that position, account, system, and the gateway (K18, K30, K31, K22) and the gateway's bar pages (K23) reach them from other hosts, limited by their `allowed_peers`. kunlun-system's manager listener (K24) and client-update listener (K29) bind every interface by default: the gateway on another host relays manager-app and trading-App update connections to them, limited by `[manager] allowed_peers` and `[client_update] allowed_peers`; K25, K26, K27, and K28 stay on loopback.

### 1.7 Shared Sections

#### 1.7.1 `[logging]`

gateway, dispatch, account, order, reply, system, data, position, and quote all support this section.

| Key | Type | Default | Description |
|---|---|---|---|
| `utc_offset_hours` | Integer (-23..=23) | `0` | UTC offset in hours for log timestamps. Out-of-range values fall back to UTC with a stderr warning and do not fail startup |
| `level` | String | `"info"` | Default EnvFilter expression, such as `"debug"` or `"info,kunlun_order=debug"`. `RUST_LOG` takes precedence; if both are invalid, the service falls back to `info` |
| `ansi` | Optional Boolean | Omitted | Whether to emit ANSI color codes; when omitted, detect whether stdout is a terminal |
| `dir` | Path | `"logs"` | **gateway only**: log directory and destination for the development CA certificate, relative to the working directory |

Logs always go to stdout with microsecond timestamps. Output is nonblocking and may drop a small number of records during bursts to avoid blocking business processing. Third-party crates such as `hyper`, `h2`, `rustls`, `mio`, and `tokio_util` remain at `warn` unless `RUST_LOG` explicitly sets their levels.

`[logging]` rejects unknown keys. `dir` belongs only to gateway and causes startup failure in any other service.

#### 1.7.2 `[shutdown]`

gateway, dispatch, account, order, reply, data, position, and quote support this section. system uses `[shutdown_grace]` instead and rejects `[shutdown]`.

| Key | Type | Default | Description |
|---|---|---|---|
| `grace_ms` | Integer (milliseconds) | `5000` | Maximum time to finish critical work after receiving a shutdown signal |
| `drain_ms` | Integer (milliseconds) | `500` | Drain delay between stopping intake and final shutdown |

This section rejects unknown keys.

Actual use by service:

| Service | `grace_ms` | `drain_ms` |
|---|---|---|
| gateway | Maximum time for existing connections to close after accept stops; internal background cleanup uses whole seconds with a one-second minimum | Unused |
| dispatch | Background-task cleanup limit in whole seconds, minimum one second | Delay after notifying sessions of shutdown and before closing them |
| account | Admin-endpoint cleanup limit in whole seconds, minimum one second | Maximum time to drain shard and forwarding queues, minimum 100 ms |
| order | Unused | Time to drain the engine and report pipeline after stopping intake |
| reply | Deadline for dispatch to acknowledge already-forwarded reports after intake stops | Allow the final FIX-log flush at least `max(drain_ms, 500)` milliseconds or remaining `grace_ms`, whichever is greater |
| data | Time the writer gets to store and acknowledge what it holds after intake stops; what is still unstored then goes to the spool and is acknowledged, within at most `max(drain_ms, 2000)` more milliseconds | Minimum wait for each later step: stopping the spool replayer and retention, the database supervisor, closing the pool, and the admin interface (§12.10) |
| quote | Budget of each step after the listener's worker stops (minimum 100 ms): the push queues drain after the `shutting_down` notice, the store writes what is queued, the admin interface finishes open requests (§14.14) | Unused |

Template difference: the order template sets `drain_ms = 300`.

#### 1.7.3 `[redundant_channel]`

account, dispatch, order, reply, system, data, position, quote, and gateway support this section; dispatch reads only the `data_log`, `position_query`, and `system` labels, and gateway only `gateway_quote` and `gateway_data`. It configures inter-service `RedundantChannel` parameters. `[redundant_channel.defaults]` supplies defaults, while `[redundant_channel.overrides.<label>]` overrides them by channel label. Omitted keys inherit the defaults. Every subtable rejects unknown keys; only override label names are unchecked, so a misspelled label is silently unused.

`[redundant_channel.defaults]`：

| Key | Type | Default | Description |
|---|---|---|---|
| `slot_count` | Integer | `2` | Connection slots: one active plus `slot_count - 1` standby slots |
| `heartbeat_interval_ms` | Integer (milliseconds) | `500` | Heartbeat interval |
| `heartbeat_timeout_ms` | Integer (milliseconds) | `1500` | Per-heartbeat timeout |
| `heartbeat_miss_threshold` | Integer | `3` | Consecutive missed heartbeats before declaring the connection down |
| `reconnect_backoff_initial_us` | Integer (**microseconds**) | `100000` | Initial reconnect backoff |
| `reconnect_backoff_max_us` | Integer (**microseconds**) | `10000000` | Maximum reconnect backoff. Templates: order `5000000`, reply `2000000` |
| `writer_mpsc_capacity` | Integer | `512` | Per-connection writer queue capacity in records |
| `outbox_high_water_bytes` | Integer (bytes) | `67108864` (64 MiB) | Outbox byte limit; applies backpressure when reached |
| `outbox_deadline_ms` | Integer (milliseconds) | `30000` | HTTP failover threshold. No service currently installs HTTP failover, so this key has no effect |
| `ack_batch_size` | Integer | `16` | Server-side cumulative-ack batch size; read only by servers |
| `ack_batch_interval_ms` | Integer (milliseconds) | `5` | Server-side cumulative-ack batching interval; read only by servers |
| `keep_sending_on_seq_desync` | Boolean | `true` | Rebase the sequence and continue after peer desynchronization. If `false`, rebuild the connection and enter degraded reject-all mode after exhausting the reset budget |
| `seq_rebase_resend_sent_frames` | Boolean | `false` | Whether rebasing **unconditionally** renumbers and retransmits frames already written to the wire. Enable only when the downstream is strictly idempotent by order ID, or duplicate orders may result |
| `seq_rebase_resend_same_link_frames` | Boolean | `true` | On rebase, renumber and retransmit frames written on the same connection that can be proven unprocessed by the peer, instead of dropping them |
| `seq_rebase_min_interval_ms` | Integer (milliseconds) | `500` | Minimum interval between rebases |
| `seq_rebase_max_per_min` | Integer | `12` | Soft rolling one-minute rebase limit. Exceeding it raises logging to ERROR and increases the interval but does not stop transmission |

`[redundant_channel.overrides.<label>]` accepts every key above, including `ack_batch_*`, and also supports:

| Key | Type | Default | Description |
|---|---|---|---|
| `ack_model` | String | `"cumulative"` | `cumulative`, `resend`, or `fire_and_forget`; `fire-and-forget` is also accepted, case-insensitively. **Unrecognized values silently become `cumulative`** |
| `resend_retention_ms` | Integer (milliseconds) | `30000` | Outbox retention under `ack_model = "resend"`; expired frames are treated as processed by the peer |
| `shards` | Integer | `0` | Sharded topology. No service currently constructs sharded channels from this value; K5 takes its shard count from `routes.toml`. Do not set `shards > 0` on unsharded channels because it switches the connection-slot source to `slots_per_shard` |
| `slots_per_shard` | Integer | Same as `slot_count` | Connection slots per shard |

Labels actually read by each service:

| Label | Link | Consumer (role) | Keys actually used |
|---|---|---|---|
| `order_forward` | K5 | account (client) | Heartbeats, reconnect backoff, `writer_mpsc_capacity`, `outbox_deadline_ms`, and sequence-desynchronization keys. The model is fixed to resend: `resend_retention_ms` is read only when `ack_model = "resend"`; otherwise retention is 30000. Slots, shards, and `outbox_high_water_bytes` always come from the endpoint in `routes.toml` |
| `order_forward` | K5 | order (server) | Only `ack_batch_size` and `ack_batch_interval_ms` |
| `reply_intake` | K6a | order (client) | All client keys, including `slot_count`, `ack_model`, heartbeat, reconnect, and desynchronization handling |
| `reply_intake` | K6a | reply (server) | Only `ack_batch_size` and `ack_batch_interval_ms` |
| `reply_dispatch` | K6b | reply (client) | All client keys |
| `system` | K7 | account (client) | All client keys |
| `system` | K10 | reply (client) | All client keys |
| `system` | K7, K10 | system (server) | Only `ack_batch_size` and `ack_batch_interval_ms` |
| `data_log` | K11 | account, dispatch (client) | All client keys, except that the ack model is always cumulative (another value logs a warning and is replaced) and `slot_count` defaults to `1` instead of the section default (§1.7.5) |
| `data_log` | K11 | data (server) | Only `ack_batch_size` and `ack_batch_interval_ms`; template `64` and `20`. The same listener also serves K17 and K23 |
| `order_quote` | K19 | order (client) | All client keys; the ack model is always cumulative. `slot_count` follows the section default; template `1` (quote runs on the same host) |
| `position_quote` | K18 | position (client) | All client keys; always cumulative; `slot_count` `1` unless configured; template `2` (quote runs on the order host) |
| `gateway_quote` | K22 | gateway (client) | All client keys; always cumulative; `slot_count` `1` unless configured; template `1` with quote on the same host, `2` across hosts |
| `gateway_data` | K23 | gateway (client) | All client keys; always cumulative; `slot_count` `2` unless configured |
| `position_bars` | K23 | position (client, with `[bars] enabled`) | All client keys; always cumulative; `slot_count` `1` unless configured (kunlun-data runs on position's host) |
| `account_quote` | K30 | account (client, with `[calendar] source = "quote"`) | All client keys; always cumulative; `slot_count` follows the section default (`0` is refused); template `2` (quote runs on the order host) |
| `quote_intake` | K18, K19, K22, K30, and the admin queries (`0x1A`) | quote (server) | Only `ack_batch_size` and `ack_batch_interval_ms`; template `16` and `5` |
| `system` | K25, K26 | dispatch, position (client, with `[directory] enabled`) | All client keys; the templates set no override, so `[redundant_channel.defaults]` applies |
| `system_store` | K28 and its `system_*` reads | system (client) | All client keys except `slot_count` and `ack_model`, which are always `1` and cumulative: at most one write set is in flight |
| `position_admin` | K27 | system (client) | All client keys except `slot_count` and `ack_model`, which are always `1` and cumulative |

K4 does not use `[redundant_channel]`: dispatch-side parameters live in `[account_link]` in `dispatch.toml` with a fixed cumulative model, while account-side acknowledgment batching lives in `[account_link]` in `account.toml`. K6b server-side acknowledgment batching lives in `[reply_ingress]` in `dispatch.toml`.

K6a, K6b, K7, K10, and K11 all depend on cumulative acknowledgment. Keep `ack_model = "cumulative"` or omit it. K17, K18, K19, K22, K23, K27, K28, and K30 replace any other value with cumulative: their servers acknowledge every request with its answer (`commit_with_reply`).

#### 1.7.4 `[markets.fx]` and `[markets.cna]` (Market Parameters)

account and order use the same `MarketParams` structure. system also has `[markets.*]`, but with a different structure (see §7.7); gateway, dispatch, and reply reject this section. Table keys and every entry in `sessions` reject unknown keys.

When the entire table is **omitted**, the built-in `fx_default` or `cna_default` applies. Once the table is **present**, `market`, `timezone`, `day_cutoff`, and `price_scale` are required; other omitted keys use the field defaults below and **do not** fall back to `fx_default` or `cna_default`. For example, `[markets.cna]` without `sessions` makes the A-share market continuously open throughout each trading day, while `[markets.fx]` without `quote_ccy_scales` gives JPY quotes five decimal places.

| Key | Type | Field Default | `fx_default` | `cna_default` | Description |
|---|---|---|---|---|---|
| `market` | `"fx"` or `"cna"` | Required | `fx` | `cna` | Must match the table name or startup fails |
| `timezone` | IANA time-zone string | Required | `America/New_York` | `Asia/Shanghai` | Invalid time zones fail startup |
| `day_cutoff` | `"HH:MM"` or `"HH:MM:SS"` | Required | `17:00` | `00:00` | Local-time trading-day rollover. `00:00` uses the calendar day; any other value starts the next trading day at that time |
| `price_scale` | Integer 0..=18 | Required | `5` | `2` | Default price precision; minimum tick = 10^-scale |
| `quote_ccy_scales` | Map: currency → integer | `{}` | `{ JPY = 3 }` | `{}` | Override FX price precision by quote currency |
| `symbol_scales` | Map: symbol → integer | `{}` | `{}` | `{}` | Override price precision by instrument symbol; takes precedence over `quote_ccy_scales` |
| `buy_lot_size` | Integer ≥ 1 | `1` | `1` | `100` | Buy quantity must be a multiple of this board-lot size |
| `sell_lot_size` | Integer ≥ 1 | `1` | `1` | `1` | Sell quantity must be a multiple of this trading unit |
| `max_order_qty` | Optional integer | Unchecked | Unchecked | Unchecked | Per-order quantity limit |
| `trading_weekdays` | Integer array (1 = Monday ... 7 = Sunday) | `[1, 2, 3, 4, 5]` | `[1, 2, 3, 4, 5]` | `[1, 2, 3, 4, 5]` | Trading weekdays, evaluated by trading day; after 17:00 Sunday, FX belongs to Monday |
| `sessions` | Session array | `[]` | `[]` | See below | Trading sessions; an empty array means continuous trading throughout each trading day |
| `replace_supported` | Boolean | `true` | `true` | `false` | Whether order replacement is supported; when `false`, every replace is rejected with 35=9 |

Session syntax is `{ start = "HH:MM", end = "HH:MM", kind = "<type>" }`. The local-time interval is `[start, end)`, and `start` must precede `end`; sessions cannot cross midnight. `kind` is `opening_auction`, `continuous`, or `closing_auction`. All three accept orders; times outside every session are closed. `cna_default` uses the following SSE/SZSE session schedule:

```toml
sessions = [
  { start = "09:15", end = "09:25", kind = "opening_auction" },
  { start = "09:30", end = "11:30", kind = "continuous" },
  { start = "13:00", end = "14:57", kind = "continuous" },
  { start = "14:57", end = "15:00", kind = "closing_auction" },
]
```

Usage:

| Service | Purpose |
|---|---|
| account | The selected `[account] trading_day_market` supplies `timezone` and `day_cutoff` for WAL rollover; also calculates the trading day during report ingestion and enforces `max_order_qty` at intake |
| order | Engine checks for tick size, board-lot/trading-unit rules, `max_order_qty`, weekdays and sessions when `session_check` is enabled, and `replace_supported`; journal rotation by trading day; local time for `[heartbeat.stop_times]`; with `[engine.cna] fill_mode = "quote_bar"` also the trading day of every order and the local times of `[engine.cna.quote_bar]` |
| position | Trading days and rollovers (§13.12) |

Keep account and order `[markets.*]` consistent, especially `timezone` and `day_cutoff`, or the two services will calculate different trading days. Both development templates match the built-in defaults. quote has its own `[markets.cna]` table (§14.8) with the same `timezone`, `day_cutoff`, `trading_weekdays`, and `sessions` keys; keep them identical to order's, because quote's fetch windows, bar ends, and session-close notices decide when order's A-share orders fill and expire.

#### 1.7.5 `[data_log]` (K11 Reporter)

account and dispatch support this section. It starts a `DataLogReporter` that sends business log events and audit records to kunlun-data over K11 (protocol in [internal protocols](protocols/internal.md)). The section rejects unknown keys and every error message starts with `[data_log]`.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates: `true` | `false`: no connection is opened, no task is started, and nothing is recorded |
| `addr` | `host:port` | `"127.0.0.1:9110"` | kunlun-data `[ingest] bind`; must not be empty |
| `queue_capacity` | Integer ≥ 1 | `100000` | Items waiting between `record()` and the background task. When full, further items are dropped and counted; `record()` never blocks |
| `buffer_size` | Integer ≥ 1 | `10000` | Buffered items that arm the short delay before a batch is sent. While a payload waits for the channel, the buffer stops at twice this value |
| `delay_timer_ms` | Integer (milliseconds) | `50` | Delay after `buffer_size` items so that more items join the batch |
| `flush_interval_ms` | Integer (milliseconds) ≥ 1 | `1000` | Whatever is buffered is sent at least this often |
| `max_send_bytes` | Integer (bytes), 4096..=16777216 | `8388608` | Upper bound of one payload; larger batches are split. An item that does not fit on its own is dropped and counted |
| `estimated_event_size_bytes` | Integer (bytes) ≥ 1 | `1500` | First split of a batch: `max_send_bytes / estimated_event_size_bytes` items per payload, halved until each payload fits |
| `flush_timeout_ms` | Integer (milliseconds) ≥ 1 | `3000` | Upper bound of a flush: how long it waits for kunlun-data to acknowledge (store) everything recorded before it |
| `stats_interval_ms` | Integer (milliseconds) | `10000` | Interval of the reporter health check (queue depth at 50 % warns and at 90 % errors, items lost since the previous check, stalled delivery); `0` disables it |
| `warning_delay_ms` | Integer (milliseconds) | `5000` | How long delivery must stay stalled before the first warning |
| `warning_repeat_ms` | Integer (milliseconds) | `30000` | Interval of repeated warnings while delivery stays stalled |

The `data_log` channel takes its parameters from the service's `[redundant_channel]` section (§1.7.3). The templates set:

```toml
[redundant_channel.overrides.data_log]
ack_model = "cumulative"   # always cumulative: kunlun-data acknowledges after the rows are stored
slot_count = 1             # default 1 (single instance on the same host); 2 for a sender on another host
```

Behavior:

- **kunlun-data absent or slow**: the service stays healthy. Payloads that the channel does not take stay first in line with their sequence numbers and are offered again when the connection comes up (or after a backoff of 100 ms up to 1 s); delivery failures log throttled warnings. Once the buffer and queue are full, new items are dropped and counted; nothing blocks the business path.
- **Delivery guarantee**: kunlun-data stores each `(boot_id, seq)` once, so a resend after a reconnect or a kunlun-data restart never duplicates a row. Items are lost only when the queue is full, when one item exceeds `max_send_bytes`, or when the service stops with items still unacknowledged.
- **Shutdown**: account flushes its WAL and its audit sink, then stops the reporter; dispatch closes every session (recording `session_closed`), waits 200 ms, then stops the reporter. Stopping flushes for at most `flush_timeout_ms` and counts what is left as abandoned in the `reporter.stopped` log line.
- **Counters**: submitted, sent, dropped (queue full, after stop), oversized, abandoned, invalid, and send failures appear in the reporter's own log lines (`common.data_log: reporter.started`, `reporter.stopped`, and the periodic health check); they are not part of `/metrics` or `/admin/query`.

### 1.8 Environment variables and `.env`

Config files may reference environment variables, which keeps host addresses and secrets out of the repository. Every file in §1.1 (the service configs, `routes.toml`, `clients.toml` and `instruments.toml`) is read through `kunlun_common::config::read_config_file`, which expands the references before the TOML is parsed.

#### 1.8.1 Reference syntax

| Syntax | Result |
|---|---|
| `${NAME}` | Value of `NAME`. Required: startup fails when it is unset or empty. |
| `${NAME:-default}` | Value of `NAME`, or `default` when it is unset or empty. |
| `$${` | A literal `${`. |

- Names match `[A-Za-z_][A-Za-z0-9_]*`. A `$` that is not followed by `{` stays as is, so argon2 hashes and other text containing `$` need no escaping.
- The value is inserted verbatim before parsing; references normally sit inside a TOML string, e.g. `addr = "${KUNLUN_ORDER_HOST:-127.0.0.1}:9999"`.
- Comments are expanded too: write `$${` when a comment needs a literal `${`.
- All missing variables of one file are reported in one error, and the service exits with the same code as for any other config error:

```text
configs/dev/data/data.toml: missing environment variables: KUNLUN_DB_PASSWORD; set them in .env (see .env.example)
```

#### 1.8.2 Where values come from

1. **The process environment** always wins: `export` in a shell, systemd `EnvironmentFile=`, docker compose `env_file`, CI variables.
2. **The dotenv file**: `$KUNLUN_ENV_FILE` when set, otherwise `./.env` in the working directory (the repository root in development, `/opt/kunlun` on deployed hosts). A missing file is not an error.

Each service loads the dotenv file once at startup, before reading any config file, and logs which file it used and how many keys it holds (`env.file path=... loaded=true keys=N`), never the values. The values stay inside the process; they are not written into the process environment. Children started by the system launcher inherit the environment of system and receive `KUNLUN_ENV_FILE` pointing at the file system loaded, so all five services read the same values.

#### 1.8.3 Dotenv syntax

- One `KEY=VALUE` per line. Blank lines and lines starting with `#` are ignored; an optional leading `export ` is accepted. A key assigned twice keeps its last value.
- Unquoted values are trimmed; whitespace followed by `#` starts an inline comment.
- Single-quoted values are literal, without escapes. **Wrap argon2 hashes in single quotes**, because they contain `$`.
- Double-quoted values support `\n`, `\r`, `\t`, `\"`, `\\` and `\$`; there is no variable interpolation.
- An invalid line stops startup with `<file>:<line>: <reason>`.

The same file is also read by `scripts/lib/devctl.sh` and `scripts/dev/start-all.sh` (`set -a; . ./.env`), by `scripts/dev/start-all.ps1`, by docker compose (`env_file`) and by systemd (`EnvironmentFile=`). These loaders also keep variables that are already set. To make all of them read identical values: put comments on their own lines (systemd has no inline comments), do not use `export` in a file that systemd reads, and prefer single quotes over double-quoted escapes.

#### 1.8.4 Variables used by `configs/dev`

| Variable | Default | Referenced by | Set on | Meaning |
|---|---|---|---|---|
| `KUNLUN_GATEWAY_HOST` | `127.0.0.1` | gateway `[tls] dev_subject_alt_names`; dispatch `[relay] allowed_peers`; data `[ingest] allowed_peers`; system `[manager] allowed_peers` and `[client_update] allowed_peers`; quote `[listener] allowed_peers` | gateway host, proxy host, order host | IP of the gateway host as seen from the host that sets it |
| `KUNLUN_PROXY_HOST` | `127.0.0.1` | gateway `[dispatch] addr`, `[bars] data_addr`, `[manager] system_addr`, and `[client_update] system_addr`; order `[report] reply_addr` and `[order] allowed_peers`; quote `[listener] allowed_peers` | gateway host, order host | IP of the proxy host (system, data, position, account, dispatch, reply) |
| `KUNLUN_ORDER_HOST` | `127.0.0.1` | account `routes.toml` `[[endpoint]] addr` and `[calendar] quote_addr`; system `[order_heartbeat] addr` and `[quote_admin] addr`; reply `[intake] allowed_peers`; position `[quote] addr`; gateway `[market] quote_addr` | proxy host, gateway host | IP of the order host (order, quote) as seen from the host that sets it |
| `KUNLUN_TLS_CERT` | empty | gateway `[tls] cert_path` | gateway host | Path of the gateway's server certificate chain (`server.pem`); set together with `KUNLUN_TLS_KEY` (§2.2) |
| `KUNLUN_TLS_KEY` | empty | gateway `[tls] key_path` | gateway host | Path of the gateway's server private key (`server.key`) |
| `KUNLUN_CLORDID_KEY` | none (required) | account `[clordid] key` | proxy host | Master key of the server-assigned ClOrdIDs: exactly 64 hex characters (32 bytes). `kunlun-secret clordid-key` prints a fresh one. The same value on every account instance that serves the same accounts; change it only between trading days (§4.12) |
| `KUNLUN_DB_BACKEND` | `sqlite` | data `[database] backend` | proxy host | `sqlite` or `mysql` |
| `KUNLUN_DB_HOST` | `127.0.0.1` | data `[database] host` | proxy host | MySQL host name or IP |
| `KUNLUN_DB_PORT` | `3306` | data `[database] port` (a TOML integer, not quoted) | proxy host | MySQL port |
| `KUNLUN_DB_NAME` | `kunlun` | data `[database] name` | proxy host | MySQL database |
| `KUNLUN_DB_USER` | `kunlun` | data `[database] user` | proxy host | MySQL user |
| `KUNLUN_DB_PASSWORD` | none (required) | data `[database] password` | proxy host | MySQL password; only `A-Z a-z 0-9 . _ ~ -` (the value is inserted into TOML verbatim). Required even with the SQLite backend, which ignores its value. `kunlun-secret db-password` prints a 64-character hex value |
| `KUNLUN_DB_SSL_MODE` | `required` | data `[database] ssl_mode` | proxy host | `disabled`, `preferred`, `required`, `verify_ca`, or `verify_identity`; ignored by SQLite |
| `KUNLUN_DB_SQLITE_PATH` | `./data/data/kunlun.sqlite3` | data `[database] sqlite_path` | proxy host | SQLite file, relative to the working directory |
| `KUNLUN_SYSTEM_DB_BACKEND` | `sqlite` | data `[system_store.database] backend` | proxy host | `sqlite` (a local primary file) or `mysql` (the database `kunlun_system` on the remote MySQL primary, with a local SQLite buffer while it is unreachable) |
| `KUNLUN_SYSTEM_DB_HOST` | `127.0.0.1` | data `[system_store.database] host` | proxy host | MySQL host name or IP |
| `KUNLUN_SYSTEM_DB_PORT` | `3306` | data `[system_store.database] port` (a TOML integer, not quoted) | proxy host | MySQL port |
| `KUNLUN_SYSTEM_DB_NAME` | `kunlun_system` | data `[system_store.database] name` | proxy host | MySQL database of kunlun-system's domain |
| `KUNLUN_SYSTEM_DB_USER` | `kunlun_sys` | data `[system_store.database] user` | proxy host | MySQL user with rights on `kunlun_system` only |
| `KUNLUN_SYSTEM_DB_PASSWORD` | empty | data `[system_store.database] password` | proxy host | MySQL password, same character rules as `KUNLUN_DB_PASSWORD`; required only with `KUNLUN_SYSTEM_DB_BACKEND=mysql`. Only kunlun-data reads it: kunlun-system holds no database account |
| `KUNLUN_SYSTEM_DB_SSL_MODE` | `required` | data `[system_store.database] ssl_mode` | proxy host | As `KUNLUN_DB_SSL_MODE` |
| `KUNLUN_SYSTEM_DB_SQLITE_PATH` | `./data/data/system.sqlite3` | data `[system_store.database] sqlite_path` | proxy host | SQLite primary of the `sqlite` backend, relative to the working directory |
| `KUNLUN_SYSTEM_DB_BUFFER_PATH` | `./data/data/system-buffer.sqlite3` | data `[system_store] buffer_path` | proxy host | Local buffer of the `mysql` backend while the remote primary is unreachable |
| `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` | empty | system `[bootstrap] admin_password_hash` | proxy host | argon2id hash of the first manager-app admin's password (`kunlun-secret hash-password`, in single quotes); empty creates no admin (§7.12) |
| `KUNLUN_QUOTE_DB_BACKEND` | `sqlite` | quote `[database] backend` | order host | `sqlite` (local file) or `mysql` (database `kunlun_quote`) |
| `KUNLUN_QUOTE_DB_HOST` | `127.0.0.1` | quote `[database] host` | order host | MySQL host name or IP |
| `KUNLUN_QUOTE_DB_PORT` | `3306` | quote `[database] port` (a TOML integer, not quoted) | order host | MySQL port |
| `KUNLUN_QUOTE_DB_NAME` | `kunlun_quote` | quote `[database] name`; data `[bars] database` | order host, proxy host | MySQL database of kunlun-quote; data reads its bars there with `[bars] source = "mysql_cross_db"` |
| `KUNLUN_QUOTE_DB_USER` | `kunlun_quote` | quote `[database] user` | order host | MySQL user with rights on `kunlun_quote` only |
| `KUNLUN_QUOTE_DB_PASSWORD` | empty | quote `[database] password` | order host | MySQL password, same character rules as `KUNLUN_DB_PASSWORD`; required only with `KUNLUN_QUOTE_DB_BACKEND=mysql` (otherwise unread, so it may stay empty) |
| `KUNLUN_QUOTE_DB_SSL_MODE` | `required` | quote `[database] ssl_mode` | order host | As `KUNLUN_DB_SSL_MODE` |
| `KUNLUN_QUOTE_DB_SQLITE_PATH` | `./data/quote/quote.sqlite3` | quote `[database] sqlite_path`; data `[bars] sqlite_path` | order host (proxy host only when data reads the file, single-host development) | SQLite store of the `sqlite` backend, relative to the working directory |
| `KUNLUN_QUOTE_DB_BUFFER_PATH` | `./data/quote/quote-buffer.sqlite3` | quote `[database.buffer] path` | order host | Local buffer of the `mysql` backend while MySQL is unreachable |

Host roles: the gateway host runs gateway (the Gateway host); the proxy host runs system, which launches data, position, account, dispatch and reply (the Middle Office host); the order host runs quote and order (the Trading Platform host, which is the same machine as the gateway host in the two-host development layout of `scripts/dev/start-gateway-host.sh` and `start-proxy-host.sh`). `KUNLUN_GATEWAY_HOST` and `KUNLUN_ORDER_HOST` are the addresses as seen from the host that sets them, so the gateway host and the order host set them as well.

The host defaults keep a single-machine setup working without any `.env`: gateway, order, quote, reply and system start (system without a first manager-app admin until `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` is set), while account and dispatch stop at startup until the password hashes are provided, account also until `KUNLUN_CLORDID_KEY` is set, and data until `KUNLUN_DB_PASSWORD` is set. Lists that contain the same entry twice once the defaults apply (for example `["127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]`) are accepted.

`.env.example` in the repository root lists every variable with a comment. A config file can introduce new variables the same way; add them to `.env.example` too. A unit test of `kunlun-secret` checks that `.env.example` and the variables referenced under `configs/` and `deploy/` match, that secrets have no default (`KUNLUN_QUOTE_DB_PASSWORD` and `KUNLUN_SYSTEM_DB_PASSWORD` default to empty, because only their MySQL backends read them, and so does `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH`, which only decides whether a first admin is created), that host variables default to `127.0.0.1`, that the TLS certificate variables default to empty, and that the database variables default to the values in the table above.

---

## 2. gateway (`gateway.toml`)

External TLS termination and dispatch relay (K1 → K2). With `[market]` and `[bars]` the gateway also answers the
market-data messages of the client protocol itself: subscriptions with values from kunlun-quote (K22) and bar pages
from kunlun-data (K23). With `[manager]` it relays manager-app connections to kunlun-system (K24, §2.11), with
`[client_update]` the trading App's update connections (K29, §2.12). Every section rejects unknown keys.

### 2.1 `[gateway]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `ip:port` | `"0.0.0.0:8888"` | External K1 listener (the primary listener) |
| `backup_ports` | Port array | `[]`; templates: `[8889, 8890]` | Backup K1 listeners, one per port, on the host of `bind` (everything before its last `:`, so `[::]:8888` with `8889` listens on `[::]:8889`), in this order. At most 8; none may equal the port of `bind` or appear twice, except `0` (a port the system picks, for tests); a non-empty list needs `bind` as `host:port`. Otherwise startup fails |
| `handshake_timeout_ms` | Integer (milliseconds) | `10000` | Deadline from accept through receipt of the complete first Login frame, including the TLS handshake; minimum 1 |
| `max_frame_bytes` | Integer | `65536` | Maximum client-frame length (msg_type + payload); must be 1..=65536 or startup fails |

Every listener serves exactly as `bind` does: trading, manager (`[manager]`) and update (`[client_update]`) connections,
with one TLS certificate, one set of connection limits and one blocklist for all of them (a client blocked or at its
limit on one port is so on every port), one market-data hub, and the same `handshake_timeout_ms`, `max_frame_bytes` and
`[market] client_keepalive`. The gateway binds every listener before it starts anything else; when one address cannot
be bound (a port in use), startup fails with `gateway could not bind <addr>: …` for `bind` and
`gateway could not bind backup <addr>: …` for a backup port. While running, an accept failure of one listener
(`gateway.accept: failed listener="<addr>" …`) affects only that listener. With backup ports the boot line
`gateway.boot: listen addr="…"` adds `backups="<addr>,<addr>"`, and the periodic `gateway.stats` line ends with
`listeners=<addr>:<n>/<addr>:<n>/…`, the sockets each listener accepted since startup (admitted or not); without them
neither line has these fields. Clients try the backup ports when the primary port cannot be reached (see the SDK
README, `sdk/client/rust/README.md`).

### 2.2 `[tls]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | When `false`, use plaintext for local debugging only |
| `cert_path` | Path | `""`; template: `'${KUNLUN_TLS_CERT:-}'` | Server certificate-chain PEM, server certificate first (`server.pem` from `kunlun-secret tls-cert issue-server`) |
| `key_path` | Path | `""`; template: `'${KUNLUN_TLS_KEY:-}'` | Server private-key PEM (PKCS#8, PKCS#1, or SEC1; `server.key`); never commit private keys to version control |
| `dev_self_signed` | Boolean | `false` (template: `true`) | Development mode, used only when neither `cert_path` nor `key_path` is set: generate a self-signed CA and server certificate at every start, keep the private keys in memory, and write the CA certificate to `{[logging] dir}/{dev_ca_file}` for `kunlun-cli --ca`. The CA changes on every restart; the gateway logs a warning saying so |
| `dev_subject_alt_names` | String array | `["localhost", "127.0.0.1"]`; template: `["localhost", "127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Subject alternative names for the development certificate; duplicates are encoded once |
| `dev_ca_file` | Filename | `"gateway-dev-ca.pem"` | Development CA certificate filename relative to `[logging] dir` |

Certificate selection when `enabled = true` (an empty or whitespace-only path counts as unset):

| `cert_path` and `key_path` | `dev_self_signed` | Result |
|---|---|---|
| Both set | any | Fixed certificate files, loaded at every start; `dev_self_signed` is ignored |
| Neither set | `true` | Development mode |
| Neither set | `false` | Startup fails |
| Exactly one set | any | Startup fails |

The templates write both paths as TOML literal strings (single quotes) so that Windows paths with backslashes
need no escaping. Leaving `KUNLUN_TLS_CERT` and `KUNLUN_TLS_KEY` empty keeps development mode; setting both
switches to the fixed certificate without editing the file. Production sets `dev_self_signed = false` as well,
so that missing variables stop the gateway. Creating the CA and server certificate, rotation, and CA
replacement: [deployment.md §7](deployment.md#7-tls).

### 2.3 `[dispatch]`

| Key | Type | Default | Description |
|---|---|---|---|
| `addr` | `host:port` | `"127.0.0.1:8080"`; template: `"${KUNLUN_PROXY_HOST:-127.0.0.1}:8080"` | K2 dispatch-relay address. It must match dispatch `[relay] bind`, and the gateway host IP must appear in dispatch `[relay] allowed_peers` |
| `connect_timeout_ms` | Integer (milliseconds) | `3000` | Connection timeout; minimum 1 |

### 2.4 `[guard]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_connections` | Integer | `1000` | Global concurrent-connection limit; 0 = unlimited |
| `per_ip_max_concurrent` | Integer | `20` | Concurrent connections per IP; 0 = unlimited |
| `per_ip_new_per_sec` | Integer | `10` | New connections per second per IP; 0 = unlimited |
| `trusted_ips` | IP array | `[]` | Sources exempt from per-IP limits but still subject to the global limit and blocklist; accepts individual IPs, not CIDRs |
| `ban_after_failures` | Integer | `5` | Failures within the window before blocking the IP: protocol failures (invalid first frames, TLS failures, handshake timeouts, protocol violations during a relay) and manager logins that kunlun-system refused for their credentials (E2200 `invalid_credentials` or `locked`; other refusals do not count); minimum 1 |
| `ban_secs` | Integer (seconds) | `300` | Block duration; minimum 1 |
| `failure_window_secs` | Integer (seconds) | `60` | Failure-counting window; minimum 1 |

### 2.5 `[logging]`

gateway-specific structure that rejects unknown keys; see §1.7.1, including `dir` with default `"logs"`.

### 2.6 `[shutdown]`

See §1.7.2; gateway uses only `grace_ms`.

### 2.7 `[market]` (Market-Data Subscriptions, K22)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Answer `MarketSubscribe` (`0x20`) and `MarketUnsubscribe` (`0x21`) in the gateway. Off: these messages are relayed to dispatch like any other, which rejects them with `4004`, and no other key of the section is used |
| `quote_addr` | `host:port` | `"127.0.0.1:9130"`; template `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"` | kunlun-quote `[listener] bind`; the gateway host must be in quote's `[listener] allowed_peers` |
| `subscriber` | String, 1–32 characters without spaces | `"gateway"` | Subscriber name on quote's `[registry.subscribers]` allowlist |
| `resync_ms` | Integer (milliseconds) > 0 | `60000` | Interval of the reconciling `sync` of the whole set at quote (also repairs lost pushes) |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `3000` | Timeout of one control request to quote |
| `client_keepalive` | `{ idle_s, interval_s, retries }`, each > 0 | `{ idle_s = 30, interval_s = 10, retries = 3 }` | TCP keepalive of client sockets: first probe after `idle_s` without traffic, then every `interval_s`; the connection (and its subscriptions) ends after `retries` unanswered probes (where the platform lets the count be set; elsewhere the system default applies). Set only while `[market]` is enabled |
| `max_symbols_per_connection` | Integer 1..=500 | `20` | Symbols one connection may subscribe; more are refused per item (`connection_limit`) |
| `max_requests_per_sec` | Integer > 0 | `5` | Market-data requests per second and connection (also the burst); more are rejected with `6001` |
| `require_market_permission` | Boolean | `false` | Reserved: `true` stops the gateway at startup, because the gateway cannot see the account list |

- Subscriptions belong to the **connection**: the gateway counts, per symbol, the connections that subscribe it. The
  first one makes the gateway `add` the symbol at quote under its one subscriber name, the last unsubscribe or
  connection close (logout, network error, keepalive failure, dispatch ending the session) makes it `remove` it.
  Nothing is stored: at startup the gateway declares an empty set (`sync`), which removes whatever it left at quote.
- A request is checked in this order: rate (`6001`), format (`4005`), login answer received (`2205`), account of the
  connection (`2206`). Only six-digit A-share symbols are accepted; other markets are refused per item.
- While quote is unreachable, subscriptions are still answered and counted locally; subscribing connections get a
  `MarketNotice` (`source_degraded`, "quote unavailable"), and the union is declared again when quote answers.
- The gateway's 60-second stats line (`gateway.stats:`) adds `market_connections`, `market_connection_subscriptions`,
  `market_symbols`, `market_refs_add_total`, `market_refs_remove_total`, `market_quote_link_up`,
  `market_push_frames`, `market_conflated`, `market_requests`, and `market_rejects`.

### 2.8 `[bars]` (Bar Pages, K23)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Answer `BarsRequest` (`0x22`) in the gateway with pages it asks kunlun-data for. Off (with `[market]` also off): the message is relayed to dispatch, which rejects it with `4004` |
| `data_addr` | `host:port` | `"127.0.0.1:9110"`; template `"${KUNLUN_PROXY_HOST:-127.0.0.1}:9110"` | kunlun-data `[ingest] bind`; the gateway host must be in data's `[ingest] allowed_peers` |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time kunlun-data may take for one page; a page without an answer in time is `unavailable` |
| `default_limit` | Integer 1..=`max_limit` | `500` | Bars per page when the request leaves `limit` at 0 |
| `max_limit` | Integer 1..=1000 | `1000` | Most bars per page |
| `max_page_bytes` | Integer (bytes), 53..=49152 | `49152` | Byte budget of a page (53 bytes per bar), so that a page always fits one client frame; with the defaults a page holds at most 927 bars |
| `max_inflight_per_session` | Integer > 0 | `1` | Bar requests one connection may have open at once |
| `max_pages_per_sec` | Integer > 0 | `2` | Bar requests per second and connection (also the burst) |

- Requests over `max_inflight_per_session` or `max_pages_per_sec` are answered with the result `rate_limited`, not a
  `Reject`. Requests whose period, range, or cursor are invalid are answered by the gateway without asking kunlun-data.
- The client drives the paging with the cursor of the last page; neither the gateway nor kunlun-data keeps state
  between pages. Protocol: [client protocol](protocols/client-v1.md).
- The stats line adds `bars_requests_<result>` (`ok`, `unknown_symbol`, `unsupported_period`, `invalid_range`,
  `unavailable`, `rate_limited`), `bars_inflight`, `bars_latency_ms_avg`, and `bars_latency_ms_max`.

### 2.9 `[redundant_channel]`

See §1.7.3. The gateway reads two client labels: `gateway_quote` (K22; one slot unless configured; template `1`
with quote on the same host, `2` across hosts) and `gateway_data` (K23 of `[bars]`, `[instruments]` and `[fills]`, one
channel when they name the same `data_addr`; two slots unless configured). Both are always cumulative.

### 2.10 Which Messages the Gateway Serves

| `[market]` | `[bars]` | `0x20`, `0x21` | `0x22` | Downstream |
|---|---|---|---|---|
| off | off | Relayed to dispatch (`4004`) | Relayed to dispatch (`4004`) | dispatch's bytes copied unchanged |
| on | off | Answered by the gateway | Rejected by the gateway with `4004` | Whole dispatch frames, merged with the gateway's own; dispatch frames first |
| off | on | Relayed to dispatch (`4004`) | Answered by the gateway | Same as above |
| on | on | Answered by the gateway | Answered by the gateway | Same as above |

`0x23 InstrumentsRequest` follows `[instruments]` (§2.13) and `0x24 FillsRequest` follows `[fills]` (§2.14) the way
`0x22` follows `[bars]`: answered by the gateway with it on; with it off, rejected by the gateway with `4004` when
`[market]` is on, otherwise relayed to dispatch (`4004`).

Values pushed to a connection are conflated per symbol: a slow reader skips intermediate values but never loses a
dispatch frame or an answer. The gateway does not unsubscribe at quote when it stops; its next start declares the
empty set.

### 2.11 `[manager]` (Manager-App Relay, K24)

A connection whose first frame is a manager login (`0x02`) instead of a trading login (`0x01`) is relayed to
kunlun-system's manager listener: the gateway connects to `system_addr`, writes the same 32-byte relay header as
toward dispatch (client address, accept time), forwards the login frame, and then copies the bytes both ways. The
connection passes the same TLS, blocklist, connection limits, and handshake deadline as a trading connection; a second
`0x02` on it is a protocol violation. Protocol: [client protocol](protocols/client-v1.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Relay manager-app connections. Off: a manager login is answered with `0x82` status `6003` (`reason = "not_served"`) and the connection is closed; no other key is used |
| `system_addr` | `host:port` | `"127.0.0.1:7778"`; template `"${KUNLUN_PROXY_HOST:-127.0.0.1}:7778"` | kunlun-system `[manager] bind` (§7.11); the gateway host must be in system's `[manager] allowed_peers`. Must not be empty when enabled |
| `connect_timeout_ms` | Integer (milliseconds) > 0 | `3000` | Connection timeout to kunlun-system |

- While kunlun-system cannot be reached, a manager login is answered with `0x82` status `6003` (`reason =
  "system_unavailable"`, retriable) and the connection is closed. Neither refusal counts as a failure of the client
  address.
- Manager relays count in `relays_active` (shutdown waits for them); the stats line adds `manager_relays_total`,
  `manager_refused`, and `system_unavailable`.

### 2.12 `[client_update]` (Trading-App Update Relay, K29)

A connection whose first frame is an update hello (`0x03`) is relayed to kunlun-system's client-update listener the
way a manager connection is relayed (§2.11): relay header, the hello frame, then the bytes both ways. No login is
involved. The client's frames are checked for length and a second `0x03` (a protocol violation); kunlun-system's
bytes, file data included, are copied unchanged. Protocol: [update protocol](protocols/update-v1.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` (`deploy/compose` template `false`) | Relay update connections. Off: a hello is answered with `0x83` status `4004` (`reason = "not_served"`) and the connection is closed; no other key is used |
| `system_addr` | `host:port` | `"127.0.0.1:7780"`; template `"${KUNLUN_PROXY_HOST:-127.0.0.1}:7780"` | kunlun-system `[client_update] bind` (§7.16); the gateway host must be in system's `[client_update] allowed_peers`. Must not be empty when enabled |
| `connect_timeout_ms` | Integer (milliseconds) > 0 | `3000` | Connection timeout to kunlun-system |

- While kunlun-system cannot be reached (or does not run its client-update listener), a hello is answered with
  `0x83` status `6003` (`reason = "system_unavailable"`, retriable) and the connection is closed. Neither refusal
  counts as a failure of the client address.
- Switch it on only after kunlun-system serves `[client_update]`, and release an App with updates only after the
  gateway runs this version: an older gateway counts the hello as a bad first frame
  ([update protocol §8](protocols/update-v1.md#8-compatibility-and-deployment-order)).
- Update relays count in `relays_active`; the stats line adds `update_relays_total` and `update_refused` (an
  unreachable kunlun-system counts in `system_unavailable`).

### 2.13 `[instruments]` (Instrument Master Pages and Notices, K23 and K22)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` (`deploy/compose` template `false`) | Answer `InstrumentsRequest` (`0x23`) in the gateway with pages it asks kunlun-data for (`cna_instruments`), and, with `[market]` on, tell every logged-in connection of each published version. Off: `0x23` is rejected with `4004` (by the gateway when `[market]` is on, else by dispatch), and no other key is used |
| `data_addr` | `host:port` | `"127.0.0.1:9110"`; template `"${KUNLUN_PROXY_HOST:-127.0.0.1}:9110"` | kunlun-data `[ingest] bind`; the `[bars]` channel is shared when the address is the same. Must not be empty when enabled |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time kunlun-data may take for one page; a page without an answer in time is `unavailable` |
| `max_page_bytes` | Integer (bytes), 1024..=49152 | `49152` | Byte budget of the rows of a page (about 70–100 bytes a row), passed to kunlun-data as `max_bytes`; a page also stops at kunlun-data's `[instruments] max_rows` and holds at least one row |
| `max_inflight_per_session` | Integer > 0 | `1` | Instrument requests one connection may have open at once |
| `max_pages_per_sec` | Integer > 0 | `2` | Instrument requests per second and connection (also the burst) |

- Requests over either limit are answered `rate_limited`, not a `Reject`; a market other than `cna` or a malformed day
  is answered `invalid` without asking kunlun-data. A request without an answer from kunlun-data is `unavailable`;
  kunlun-data's `not_found`, `changed` and `unavailable` reach the client with the head they carry.
- Notices: with `[instruments]` and `[market]` on, the K22 link declares the `instruments` feature, and every version
  kunlun-quote publishes reaches **every logged-in connection** as `MarketNotice` kind 6, subscribed or not
  (`gateway.market: instruments.published`). Without `[market]` there is no K22 link: pages still work, notices do not.
- Turn it on after kunlun-data reads the instrument master (its `[instruments] source`, §12.15) and kunlun-quote fetches
  it (§14.17). Off, the trading App shows codes alone and `服务器未提供商品档`.
- The stats line adds `instruments_requests_<result>` (`ok`, `unavailable`, `not_found`, `changed`, `invalid`,
  `rate_limited`), `instruments_inflight`, `instruments_latency_ms_avg`, and `instruments_latency_ms_max`.
  Protocol: [client protocol §7.12](protocols/client-v1.md#712-instrument-master).

### 2.14 `[fills]` (Fill History Pages, K23)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` (`deploy/compose` template `false`) | Answer `FillsRequest` (`0x24`) in the gateway with pages of the logged-in account's fills it asks kunlun-data for (`cna_fills`, from `position_fill`). Off: `0x24` is rejected with `4004` (by the gateway with `[market]` on, else by dispatch) |
| `data_addr` | `host:port` | `"127.0.0.1:9110"`; template `"${KUNLUN_PROXY_HOST:-127.0.0.1}:9110"` | kunlun-data `[ingest] bind`; the `[bars]` (or else `[instruments]`) channel is shared when the address is the same. Must not be empty when enabled |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time kunlun-data may take for one page; a page without an answer in time is `unavailable` |
| `max_page_bytes` | Integer (bytes), 1024..=49152 | `49152` | Byte budget of the fills of a page (about 55 bytes a fill), passed to kunlun-data as `max_bytes`; a page holds at least one fill |
| `max_inflight_per_session` | Integer > 0 | `1` | Fill requests one connection may have open at once |
| `max_pages_per_sec` | Integer > 0 | `5` | Fill requests per second and connection (also the burst) |

- Only the logged-in account's fills: a request naming another account is rejected with `2206` without asking
  kunlun-data. Requests over either limit are answered `rate_limited`, not a `Reject`; a market other than `cna`, a
  symbol that is not a six-digit code, a malformed range or cursor are answered `invalid` without asking kunlun-data.
  A request without an answer from kunlun-data is `unavailable`.
- The fills are kunlun-position's (K17), so they cover what kunlun-position booked since kunlun-data first received its
  records. kunlun-data needs no setting of its own: it reads its own database (`[query]` turns and time limit).
- Off, the trading App draws the fills of the execution reports and of the day's reports only.
- The stats line adds `fills_requests_<result>` (`ok`, `unavailable`, `invalid`, `rate_limited`), `fills_inflight`,
  `fills_latency_ms_avg`, and `fills_latency_ms_max`. Protocol: [client protocol §7.14](protocols/client-v1.md#714-fill-history).

---

## 3. dispatch (`dispatch.toml`)

Client-session management, K2 ingress, K4 account connection, and K6b report ingress. Every service section rejects unknown keys; all template values match program defaults.

### 3.1 `[relay]` (K2)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"0.0.0.0:8080"` | Listener that accepts only gateway connections |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template: `["127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Permitted gateway IPs; **an empty array rejects all peers** |
| `max_connections` | Integer | `1024` | Concurrent-connection limit; 0 = unlimited |
| `handshake_timeout_ms` | Integer (milliseconds) | `10000` | Deadline from accept through completed login, including RelayHeader receipt; minimum 1 |

### 3.2 `[reply_ingress]` (K6b)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9102"` | reply → dispatch report ingress; bind to loopback where possible |
| `lanes` | Integer ≥ 1 | `8` | Parallel processing lanes. Each account stays on one FIFO lane; different accounts run in parallel |
| `lane_queue` | Integer ≥ 1 | `1024` | Queue length per lane |
| `ack_batch_size` | Integer | `16` | Cumulative-ack batch size toward reply |
| `ack_batch_interval_ms` | Integer (milliseconds) | `5` | Cumulative-ack batching interval toward reply |
| `allowed_peers` | IP array | `[]` | Permitted source IPs; **an empty array disables peer checks** |
| `forward_retry_max_ms` | Integer (milliseconds) | `2000` | Maximum retry interval after forwarding to account fails |

### 3.3 `[http]` (Admin Endpoint)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether to enable the endpoint |
| `bind` | `host:port` | `"127.0.0.1:7700"` | Should bind only to loopback. Paths: `/health`, `/ready`, `/metrics`, `/admin/sessions`, and `/admin/ban` (GET lists, POST blocks, DELETE unblocks) |

### 3.4 `[account_link]` (K4)

Reliable dispatch → account channel, labeled `account_link`, with a fixed cumulative acknowledgment model.

| Key | Type | Default | Description |
|---|---|---|---|
| `addr` | `host:port` | `"127.0.0.1:9101"` | account `[account_link] bind` |
| `slot_count` | Integer ≥ 1 | `1` | Connection slots: one active plus N-1 standby; use 1 for same-host deployments |
| `connect_timeout_ms` | Integer (milliseconds) | `2000` | TCP connection timeout; minimum 1 |
| `send_timeout_ms` | Integer (milliseconds) | `1000` | Maximum time an upstream message waits for outbox capacity; timeout marks account temporarily unavailable; minimum 1 |
| `hello_retry_ms` | Integer (milliseconds) | `2000` | Interval for resending Hello until HelloAck arrives; minimum 100 |
| `heartbeat_interval_ms` | Integer (milliseconds) | `500` | Heartbeat interval |
| `heartbeat_timeout_ms` | Integer (milliseconds) | `1500` | Per-heartbeat timeout |
| `heartbeat_miss_threshold` | Integer | `3` | Consecutive heartbeat timeouts before declaring the connection down |
| `reconnect_backoff_initial_ms` | Integer (**milliseconds**) | `100` | Initial reconnect backoff |
| `reconnect_backoff_max_ms` | Integer (**milliseconds**) | `2000` | Maximum reconnect backoff |
| `outbox_high_water_bytes` | Integer (bytes) | `67108864` | Outbox byte limit |

Reconnect backoff here is measured in milliseconds, unlike the microseconds used by `[redundant_channel]`.

### 3.5 `[limits]`

| Key | Type | Default | Description |
|---|---|---|---|
| `session_queue_capacity` | Integer ≥ 1 | `4096` | Downstream queue capacity per session |
| `slow_consumer_grace_ms` | Integer (milliseconds) | `1500` | Maximum wait after the downstream queue fills; disconnect as a slow consumer if it remains full; minimum 1 |
| `idle_timeout_ms` | Integer (milliseconds) | `0` | Disconnect after no upstream frame for this duration following login; 0 disables the check |
| `max_protocol_errors` | Integer | `32` | Disconnect after this many consecutive protocol errors |

### 3.6 `[rate_limit]`

Per-account token bucket. New, cancel, and replace orders count, and so do target changes (`TargetSet`, §3.10) in the same bucket; queries and heartbeats do not. A refused target change gets `Reject 6001` with its `request_id`, like a refused order.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether rate limiting is enabled |
| `default_per_sec` | Integer | `50` | Requests per second; 0 = unlimited |
| `burst` | Integer | `0` | Bucket capacity; 0 uses the per-second rate |

### 3.7 `[customer]`

| Key | Type | Default | Description |
|---|---|---|---|
| `clients_path` | Optional path | Omitted | Path to `clients.toml`, relative to the working directory. Defaults to `{configuration directory}/clients.toml`, meaning `$KUNLUN_CONFIG_DIR/clients.toml` or `./configs/dev/clients.toml` |

Its contents must match the `clients.toml` read by account. A missing file is treated as an empty account set and does not fail startup.

### 3.8 `[logging]` and `[shutdown]`

See §1.7.1 and §1.7.2.

### 3.9 `[data_log]` and `[redundant_channel]` (K11 Audit)

See §1.7.5. dispatch's audit sink follows `[data_log] enabled` alone: kunlun-data when enabled, otherwise nowhere (dispatch writes no audit files). `[redundant_channel]` is read only for the `data_log` and `position_query` labels; K4 keeps its parameters in `[account_link]`.

| Event | `kind` | Account | Session | `detail` |
|---|---|---|---|---|
| Login accepted | `login` | yes | yes | `origin`, `peer`, `user_id` (DMA only) |
| Login rejected | `login_failed` | when the Login frame names one | — | `origin`, `peer`, `code`, `code_name`, `reason` |
| Session closed | `session_closed` | yes | yes | `origin`, `peer`, `reason`, `duration_ms` |

`origin` is `relay` (Internet clients through gateway) or `dma`; `peer` is the client address (for relay, the original address forwarded by gateway). `reason` of `session_closed` is the first close reason set on the session: `client_closed`, `timeout`, `slow_consumer`, `protocol_error`, `shutdown`, or `other`. Credentials never appear in an event. Every event has `service = "dispatch"`.

### 3.10 `[position_link]` (K15)

Client queries of kinds 5 (positions), 6 (account PnL), 7 (order PnL), 8 (targets), and 9 (account cash), and target changes (`TargetSet`, `0x14`, sent on as `[0x19][u64 session_id][TargetSet]`), go to kunlun-position over the reliable dispatch → position channel labeled `position_query` (parameters from `[redundant_channel.overrides.position_query]`; always cumulative, one slot unless configured). Every other query and every order keeps going to account. dispatch's readiness does not depend on this link, and target changes do not depend on account: dispatch checks the account of the session (`Reject 2206`) and the rate limit (§3.6, `Reject 6001`), then hands the change to position on its own task.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Route position queries and target changes to kunlun-position; disabled: they are answered with status `4004` and no connection is opened |
| `addr` | `host:port` | `"127.0.0.1:9120"` | position `[intake] bind`; must not be empty when enabled |
| `request_timeout_ms` | Integer (milliseconds) ≥ 1 | `6000` | Longest wait for position's answer; afterwards the client gets status `6003`. Keep it above position's 5-second engine limit |
| `max_in_flight` | Integer ≥ 1 | `256` | Position queries and target changes waiting for an answer at once (one shared limit); beyond it the client gets status `6001` |

While position is down (no connection) a position query or target change is answered with `6003` at once. A target change is answered by exactly one `QueryResponse` with its `request_id`: position's answer whatever its status, or dispatch's own `4004`, `6001`, or `6003` (an answer that is not one target part is `6003`). Counters: `position_queries_total`, `position_query_answered_total`, `position_query_failed_total`, `target_requests_total` (target changes past the account and rate checks), `target_answered_total` (answered by position, any status), `target_failed_total` (answered by dispatch with an error status); gauges `position_link_up`, `position_link_sent`, and `position_queries_in_flight` (the last two count target changes too); `/ready` shows `position_link_enabled` and `position_link_up`.

### 3.11 `[directory]` (Daily Directory, K25)

The `auth` view of kunlun-system's daily directory (§7.13): every account with its status, password hash, and DMA settings. Enabled, dispatch subscribes at kunlun-system (`subscribe_directory`, again after every reconnect), checks each publication pushed to it (`0x06`), swaps its client data while running, refreshes the DMA IP rules, closes the sessions of accounts that are no longer active (`ForceLogout`), writes the publication to `last_applied`, and acknowledges it (`0x07`). At start it restores `last_applied`, so a restart without kunlun-system serves the last publication; `clients.toml` (§3.7) is used only until the first publication, and without either file logins are answered as not ready until one arrives. Disabled, `clients.toml` is read once at start. Protocol: [kunlun-system protocol](../services/system/PROTOCOL.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Use the directory |
| `system_addr` | `host:port` | `"127.0.0.1:7777"` | kunlun-system `[system] bind`; must not be empty when enabled |
| `last_applied` | Path | `"./data/dispatch/directory-auth.json"` | The newest applied publication, relative to the working directory; written to a temporary file, synced, and renamed. It holds password hashes and DMA secrets: protect it like the rest of `data/`. Must not be empty when enabled |
| `request_timeout_ms` | Integer (milliseconds) ≥ 1 | `3000` | Time to wait for the answer to a subscription |
| `retry_interval_ms` | Integer (milliseconds) | `1000` | First wait after a failed subscription; it doubles up to 30 s |

Channel parameters come from `[redundant_channel.overrides.system]` (§1.7.3).

### 3.12 `[announcements]` (System Announcements, K25)

kunlun-system's system announcements (§7.20) on the connection of `[directory]`, which must be enabled. Enabled,
dispatch subscribes (`subscribe_announcements`, again after every reconnect), sends every announcement to every client
session, DMA included, as `Notification` kind 8 (new ones, revisions and early ends as they come; nothing when a window
simply closes), sends what still lasts (tombstones of ended ones included) to every session right after its login
response, and acknowledges every push (`0x09`). It keeps the announcements in memory only. Disabled, nothing is
subscribed. Protocol: [internal protocols §18.4](protocols/internal.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `true` | Take announcements; needs `[directory] enabled` |
| `resubscribe_refused_ms` | Integer (milliseconds) ≥ 1000 | `300000` | Wait after kunlun-system refused the subscription (announcements off there, or a kunlun-system without them) before asking again; a reconnect asks at once. A subscription without an answer is asked again after `[directory] retry_interval_ms`, doubling up to 30 s |

`/ready` shows `announcements` (`subscribed`, `boot`, `set_rev`, `held`); `/metrics` has
`kunlun_dispatch_announce_frames_total{kind="set"|"ended"|"flash"|"replay"}` and the gauges
`kunlun_dispatch_announce_subscribed`, `kunlun_dispatch_announce_held`.

### 3.13 `[dma]` and `[dma.tls]` (Direct Market Access, K3)

The listener of DMA clients, which log in directly to dispatch with an account's DMA credential (HMAC with a
timestamp) instead of going through the gateway. Off unless enabled: nothing listens on `bind`. The link is plain TCP
unless `[dma.tls]` is enabled; switch it on only for DMA clients on a trusted network.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false` | Off: no DMA listener |
| `bind` | `host:port` | `"0.0.0.0:8081"` | Listener address |
| `max_connections` | Integer | `1024` | Concurrent-connection limit |
| `per_ip_max_concurrent` | Integer | `32` | Concurrent connections per source IP; 0 = unlimited |
| `per_ip_new_per_sec` | Integer | `20` | New connections per second per source IP; 0 = unlimited |
| `handshake_timeout_ms` | Integer (milliseconds) | `10000` | Deadline from accept through completed login, the TLS handshake included |
| `ban_after_failures` | Integer | `10` | Login or protocol failures of one source IP within the window before it is blocked |
| `ban_secs` | Integer (seconds) | `300` | Block duration |
| `failure_window_secs` | Integer (seconds) | `60` | Failure-counting window |
| `[dma.tls] enabled` | Boolean | `false` | TLS on the DMA listener |
| `[dma.tls] cert_path`, `key_path` | Path | `""` | Certificate chain and private key (PEM); required when TLS is enabled. Never commit private keys |

### 3.14 `[login_backoff]` (Account-Level Login Backoff)

Repeated failed password logins of an account delay its next logins, never lock it. After `free_failures` consecutive
failed password logins of one account, from any source, each further password login of that account waits before its
password is checked: `initial_delay_ms`, doubled by each further failure, at most `max_delay_ms`. The wait comes
before the check whatever its outcome, so its length tells nothing about the password; the right password still logs
in after the wait, and a success clears the count. Only wrong credentials count (not a disabled account with the right
password, nor an unready service). Counts are kept per account number in memory, also for numbers that do not exist,
so the waits do not tell whether an account exists. Source addresses are limited separately by the gateway's and
dispatch's blocklists of failed logins.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Repeated failed password logins of an account delay its next logins, never lock it |
| `free_failures` | Integer | `3` | Consecutive failed password logins of one account answered without a wait |
| `initial_delay_ms` | Integer (milliseconds) ≥ 1 | `500` | Wait of the first login after them |
| `max_delay_ms` | Integer (milliseconds), `initial_delay_ms` to 60000 | `5000` | Longest wait; keep it well under the clients' login timeout (10 s by default) |
| `reset_after_ms` | Integer (milliseconds) ≥ 1 | `900000` | A failure count without a new failure for this long starts again |

The limits are checked only while `enabled = true`.

---

## 4. account (`account.toml`, `routes.toml`)

Account processing, order-entry gate, ClOrdID assignment, WALs, and K5 forwarding. Every service section rejects unknown keys; `[clordid] key` is required (§4.12).

### 4.1 `[account]`

| Key | Type | Default | Description |
|---|---|---|---|
| `data_dir` | Path | `"data/account"` | Root for WALs and audit files, relative to the working directory. WALs: `{data_dir}/{trading day YYYYMMDD}/order_cache.wal` and `reply_cache.wal`; audit: `{data_dir}/audit/`; off-hours queue store: `{data_dir}/queue/offhours.wal` (§4.13); cached trading calendar: `{data_dir}/calendar/` (`[calendar] cache_dir`, §4.15); risk engines: `{data_dir}/risk/` (§4.16) |
| `http_bind` | `ip:port` | `"127.0.0.1:9100"` | Admin endpoint (`/healthz`, `/ready`, `/admin/query`); must be a valid `ip:port` and should bind only to loopback |
| `routes` | Path | `"routes.toml"` | Routing table relative to the configuration directory; missing or invalid files fail startup |
| `clients` | Path | `"../clients.toml"` | Client records relative to the configuration directory; a missing file means no accounts |
| `instruments` | Path | `"../instruments.toml"` | Instrument master relative to the configuration directory; a missing file means an empty instrument master |
| `trading_day_market` | `"fx"` or `"cna"` | `"fx"` | Market that determines the service trading day and WAL rollover; FX rollover at 17:00 New York time spans the entire A-share trading session |
| `audit` | Boolean | `true` | Whether to write audit files (JSON Lines under `{data_dir}/audit/`), independently of `[data_log] enabled` (§4.11). Creation failures log a warning and disable the file destination without failing startup |

### 4.2 `[account_link]` (K4 Listener)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9101"` | K4 listener; must match dispatch `[account_link] addr` and system `[launcher.account] probe_addr` |
| `allowed_peers` | IP array | `["127.0.0.1"]` | Permitted source IPs; **an empty array permits all peers** |
| `ack_batch_size` | Integer | `16` | Cumulative-ack batch size toward dispatch |
| `ack_batch_interval_ms` | Integer (milliseconds) | `5` | Cumulative-ack batching interval toward dispatch |
| `downlink_queue` | Integer | `65536` | Downstream queue capacity in records for dispatch-bound traffic |

### 4.3 `[order_link]` (K5 Monitoring)

| Key | Type | Default | Description |
|---|---|---|---|
| `poll_interval_ms` | Integer (milliseconds) | `500` | K5 connection-state polling interval |
| `down_threshold` | Integer | `2` | Consecutive failed observations before declaring an endpoint down |
| `forward_queue` | Integer | `65536` | Forwarding queue capacity in records |

### 4.4 `[shards]`

| Key | Type | Default | Description |
|---|---|---|---|
| `count` | Integer > 0 | `2` | Shard count; each full_account is consistently hashed to one shard |
| `channel_capacity` | Integer > 0 | `10000` | Queue capacity per shard |
| `checkpoint_interval_ms` | Integer (milliseconds) | `1000` | Interval of the shard timer that asks the risk engine to checkpoint (the risk engine checkpoints by `[risk] snapshot_interval_ms` and `snapshot_every_records`, and flushes here with `fsync_before_forward = false`); minimum 10 |

### 4.5 `[wal]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | When disabled, retain only in-memory caches and do not recover them after restart |
| `fsync_interval_ms` | Integer (milliseconds) | `1000` | fsync interval; the same thread also handles trading-day rollover |

### 4.6 `[limits]`

| Key | Type | Default | Description |
|---|---|---|---|
| `max_order_qty` | Integer | `100000000` | Per-order quantity limit; 0 disables the check |
| `max_order_notional` | Integer | `0` | Per-order notional limit (price × quantity in native price units); 0 disables the check |
| `query_batch_items` | Integer > 0 | `200` | Maximum records per query-response chunk |
| `query_batch_bytes` | Integer | `49152` | Byte budget per query-response chunk; must be 1024..=64512, which is the 65536 client-frame limit minus 1024 |
| `id_wait_ms` | Integer (milliseconds) | `2000` | Maximum time a new order waits for another order-ID range after the current range is exhausted |

### 4.7 `[system]` (K7)

| Key | Type | Default | Description |
|---|---|---|---|
| `addr` | `host:port` | `"127.0.0.1:7777"` | system `[system] bind` |
| `boot_wait_ms` | Integer (milliseconds) | `30000` | Total startup wait for the first order-ID range. Startup continues after timeout and retries in the background; new orders are rejected as service-not-ready in the meantime |
| `request_timeout_ms` | Integer (milliseconds) | `3000` | Timeout for one range request |
| `retry_interval_ms` | Integer (milliseconds) | `1000` | Retry interval after a failed request; minimum 10 |
| `prefetch_ratio` | Decimal, 0 ≤ value < 1 | `0.1` | Prefetch the next range when the remaining proportion of the active range falls below this value |
| `control_poll_ms` | Integer (milliseconds) | `200` | Accepted but unused: each new system connection triggers resubscription to the order-halt control channel through a connection event |
| `drain_timeout_ms` | Integer (milliseconds) | `2500` | Maximum time to drain shards and forwarding queues before reporting ready after an order-halt broadcast |

K7 channel parameters come from `[redundant_channel.overrides.system]` (template `slot_count = 1`; program default 2).

### 4.8 `[markets.fx]` and `[markets.cna]`

See §1.7.4. Only `fx` and `cna` subtable names are accepted, and each table's `market` must match its name.

### 4.9 `[logging]`, `[shutdown]`, and `[redundant_channel]`

See §1.7. account reads the `order_forward` (K5), `system` (K7), and `data_log` (K11) labels, and `account_quote` (K30) with `[calendar] source = "quote"` (§4.15).

Template differences: `[redundant_channel.overrides.system] slot_count = 1` instead of default 2. The template sets `ack_model = "resend"` and `resend_retention_ms = 30000` under `[redundant_channel.overrides.order_forward]`, matching K5's behavior when omitted, and `ack_model = "cumulative"`, `slot_count = 2` under `[redundant_channel.overrides.account_quote]` (kunlun-quote runs on the order host).

### 4.10 `routes.toml` (K5 Routing Table)

Selected by account `[account] routes`, relative to the directory containing `account.toml`. The loader performs complete validation and rejects startup on any failure. Every table rejects unknown keys.

#### `[order_routing]`

| Key | Type | Default | Description |
|---|---|---|---|
| `on_no_match` | `"reject"` or `"default"` | `"reject"` | If no rule matches, reject the order or send it to `default_endpoint` |
| `on_unknown_market` | `"reject"`, `"fx"`, or `"cna"` | `"reject"` (template: `"fx"`) | If the market cannot be inferred from the client request, instrument master, or symbol pattern, reject or use the specified market for rule matching. The order itself is still sent to order with automatic market resolution |
| `default_endpoint` | Optional endpoint name | Omitted | Required when `on_no_match = "default"` and must name a defined endpoint |
| `max_endpoints` | Integer | `64` | Endpoint-count limit |
| `outbox_total_budget_bytes` | Integer (bytes) | `1073741824` (1 GiB) | Maximum sum of `outbox_high_water_bytes` across all connection groups |
| `enabled` | Optional Boolean | Omitted | Routing is always active. `false` rejects startup; `true` loads but logs a warning to remove the obsolete key |

#### `[endpoint_defaults]`

Channel parameters omitted from `[[endpoint]]` come from this section, then from built-in defaults.

| Key | Type | Built-in Default | Template | Description |
|---|---|---|---|---|
| `shards` | Integer | `2` | `1` | Channel shards for the endpoint. Each account hashes consistently to one shard, preserving per-account order; minimum 1 |
| `slots_per_shard` | Integer | `2` | `2` | Connection slots per shard; minimum 1 |
| `outbox_high_water_bytes` | Integer (bytes) | `33554432` (32 MiB) | `33554432` | Outbox byte limit |
| `outbox_wait_ms` | Integer (milliseconds) | `10000` | `1000` | Maximum time an order waits when the outbox is full; reject on timeout |

#### `[[endpoint]]` (Repeatable; At Least One)

| Key | Type | Required | Description |
|---|---|---|---|
| `name` | String | Yes | Unique endpoint name. Its hash is stored in the order cache for route affinity; **never rename it after production launch** |
| `kind` | `"default"` or `"vendor"` | Yes | `default` is the kunlun order service; `vendor` is a third-party endpoint implementing the same order-entry interface |
| `addr` | `host:port` | Yes | Endpoint address; for kunlun order, a reachable form of order `[order] bind` (template: `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9999"`) |
| `shards`, `slots_per_shard`, `outbox_high_water_bytes`, `outbox_wait_ms` | As above | No | Override `[endpoint_defaults]` |

Endpoints sharing one `addr` use one connection group and must have identical values for all four channel parameters or startup is rejected.

#### `[[route]]` (Repeatable)

| Key | Type | Required | Description |
|---|---|---|---|
| `id` | String | Yes | Unique rule identifier |
| `account` | String | Yes | `"*"` for all accounts, a prefix such as `"A001*"` with fewer than 11 prefix characters, or a complete 11-character account |
| `order` | String | Yes | Order class: `"0"` for regular orders, another class-code string, `"special"` for all nonregular orders, or `"*"`. **Quotes are required**; a bare integer rejects startup. All current orders use class 0 |
| `market` | String | Yes | `"fx"`, `"cna"`, or `"*"` |
| `endpoint` | String | Yes | Name of a defined endpoint |
| `fallback` | Boolean | No (default `false`) | Whether an unavailable endpoint may fall through to the next less-specific matching rule. Must be a bare Boolean; `"true"` rejects startup |

Among all matches, the most specific rule wins by lexicographic comparison of (account specificity, class specificity, market specificity), independent of file order. Account specificity is 11 for a full account, prefix length for a prefix, and 0 for `*`; class specificity is 2 for an explicit class code, 1 for `special`, and 0 for `*`; market specificity is 1 for `fx` or `cna` and 0 for `*`.

Load-time validation; any failure rejects startup:

- At least one `[[endpoint]]`, no more than `max_endpoints`, with unique names.
- The sum of outbox limits across distinct addresses does not exceed `outbox_total_budget_bytes`.
- Unique rule `id` values; every `endpoint` exists; no duplicate `(account, order, market)` tuple, even if only `fallback` differs.
- Regular orders for any account must match a rule in both `fx` and `cna`. Validation probes account `00000000000`, so prefix-only rules are insufficient; at least one rule must match every account.
- Every rule with `fallback = true` must have a less-specific fallback target, or the ineffective flag is rejected.
- `default_endpoint` is required when `on_no_match = "default"`.

K5 parameter sources: `slots_per_shard`, `shards`, `outbox_high_water_bytes`, and `outbox_wait_ms` come from this file; the acknowledgment model is fixed to resend; all other parameters come from `[redundant_channel.overrides.order_forward]` in `account.toml` (see §1.7.3).

Template with one endpoint and one catch-all rule:

```toml
[order_routing]
on_no_match = "reject"
on_unknown_market = "fx"

[endpoint_defaults]
shards = 1
slots_per_shard = 2
outbox_high_water_bytes = 33554432
outbox_wait_ms = 1000

[[endpoint]]
name = "order_1"
kind = "default"
addr = "127.0.0.1:9999"

[[route]]
id = "all"
account = "*"
order = "*"
market = "*"
endpoint = "order_1"
fallback = false
```

### 4.11 `[data_log]` (K11) and Audit Destinations

See §1.7.5. account sends its audit records (`order_accepted`, `order_rejected`, `market_halt`) to kunlun-data when `[data_log] enabled = true`. The audit destination combines that switch with `[account] audit`:

| `[account] audit` | `[data_log] enabled` | Audit goes to | `account.boot: audit.targets` log |
|---|---|---|---|
| `true` | `true` | JSON Lines files **and** kunlun-data (tee) | `targets=file+data` |
| `true` | `false` | JSON Lines files | Not logged |
| `false` | `true` | kunlun-data | `targets=data` |
| `false` | `false` | Nowhere | Not logged |

The templates set both to `true`. To store audit only in kunlun-data, set `[account] audit = false` while `[data_log] enabled` stays `true`; turning `audit` off with `[data_log]` disabled records nothing. A file destination that cannot be created logs the existing `account.boot: audit.disabled` warning and leaves only kunlun-data.

### 4.12 `[clordid]` (ClOrdID Master Key)

account assigns the ClOrdID (FIX Tag 11) of every new order, cancel request, and replace request: a prefix (`N`, `C`, `R`) plus a Feistel format-preserving permutation of the order or request ID, whose round keys derive from this master key salted with the service trading day (`[account] trading_day_market`). See [client-v1 §3.2](protocols/client-v1.md#32-server-assigned-clordid).

| Key | Type | Default | Description |
|---|---|---|---|
| `key` | String | None (required); template: `"${KUNLUN_CLORDID_KEY}"` | Exactly 64 hex characters (32 bytes, either case). Keep the value in `.env` (§1.8.4) and only the reference in the file |

```toml
[clordid]
key = "${KUNLUN_CLORDID_KEY}"
```

- **Validation**: a missing key (`KUNLUN_CLORDID_KEY` unset or empty), a value that is not exactly 64 characters, or one with a non-hex character is a configuration error; account exits with code 2 before it opens any listener. The message names the variable and never contains key material: an unset or empty variable is reported by the `${...}` expansion like any other missing variable (§1.8.1), and a bad value as, for example, `[clordid] key (KUNLUN_CLORDID_KEY in .env) must be exactly 64 hex characters, got 8`. The placeholder of `.env.example` (`replace-with-output-of-kunlun-secret-clordid-key`) is such a bad value, so a template copied without filling it in stops account the same way.
- **Secrecy**: the key is never logged, and the configuration's `Debug` output shows `"***"`. Without it a ClOrdID can be neither predicted nor decoded.
- **Generating**: `kunlun-secret clordid-key` prints a fresh key (64 lowercase hex characters from the operating system's CSPRNG); `kunlun-secret env-example --fill` writes one into the generated `.env`.
- **Stability**: the key must not change within a trading day: two keys on the same day are two permutations whose outputs could collide. Rotate it only between trading days: stop account before its service trading day rolls over and start it with the new key after the rollover, so that every ClOrdID of a trading day comes from one key. Every account instance serving the same accounts uses the same key.
- **Restarts**: assigned ClOrdIDs are stored in the order cache WAL (`order_cache.wal`, §4.5) and restored, never regenerated, so a restart with the same key on the same trading day continues without collisions. The startup log shows `account.boot: clordid.ready day=<YYYYMMDD>`.
- Under the system launcher, an account that stops on this error is logged like any other child failure; dispatch still starts and answers orders with `6003` until account runs (§7.3).

### 4.13 `[offhours_queue]` (Off-Hours Order Queue)

The off-hours queue holds the orders of a market that arrive outside its direct windows and releases them, in arrival order, shortly before the window opens ([architecture §4.1](architecture.md#41-new-order)). account loads the schedule of every market whose `[offhours_queue.markets.<market>]` table is enabled, whatever the master switch, and reports it in the `offhours_queue` part of `/admin/query?type=summary`. With `enabled = true` it keeps the store, queues the orders of those markets outside their direct intervals, and runs the release task; with `enabled = false` every order takes the direct path at any time.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false` | Master switch. Off: no store file, nothing queued, and no release task |
| `store_dir` | Path | `"queue"` | Store directory relative to `[account] data_dir`; the file is `{data_dir}/{store_dir}/offhours.wal`. Must not be empty |
| `fsync_on_append` | Boolean | `true` | Sync the queue, cancel, and amend records before the client is answered; the fsync thread (`[wal] fsync_interval_ms`) flushes the others |
| `max_per_account` | Integer > 0 | `200` | Queued orders per account; one more is rejected with `6001` |
| `max_total` | Integer > 0 | `20000` | Queued orders in total; one more is rejected with `6001` |
| `release_rate_per_sec` | Integer > 0 | `500` | Release throttle: one order every `1 / release_rate_per_sec` seconds (2 ms); 60 seconds of lead release 30,000 orders |
| `tick_ms` | Integer (milliseconds) ≥ 10 | `1000` | Longest sleep of the release task between passes (it wakes earlier for a queued release) and interval of blocked-release retries |
| `compact_bytes` | Integer (bytes) | `8388608` | Compact the store once its records pass this size |

#### `[offhours_queue.markets.<market>]`

`<market>` is `fx` or `cna` (lowercase). The defaults are the A-share schedule.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether the market uses the queue. A table that is present but disabled is still validated |
| `holidays_file` | Path | `""` (none) | Holiday file (§11) relative to the configuration directory. The templates use the file shared with order and quote. With `[calendar] source = "quote"` (A shares) it supplies only the years kunlun-quote's trading calendar does not cover (§4.15). Read again by `POST /admin/queue/reload` and, on Unix, `SIGHUP` |
| `release_lead_s` | Integer (seconds) | `60` | A window releases `release_lead_s` before its `open` (A shares: 09:29) |
| `windows` | Array of `{ open, until }` (`HH:MM` or `HH:MM:SS`, market local time) | `[{ open = "09:30", until = "14:55" }]` | Direct windows. On a trading day the direct interval of a window is `[open - release_lead_s, until)`; outside every direct interval orders queue for the next one. Two windows (for example `09:30-11:30` and `13:00-14:55`) queue the lunch break as well and release again at 12:59 |
| `accept_market_orders` | Boolean | `false` | Whether day market orders may be queued; IOC and FOK orders never are |
| `replace` | `"follow_market"`, `"allow"`, or `"reject"` | `"follow_market"` | Replace requests for queued orders: amended in place when `[markets.<market>] replace_supported` is true and refused with `5008` otherwise (`follow_market`), always amended in place (`allow`), or always refused with `5008` (`reject`) |
| `max_wait_days` | Integer > 0 (calendar days) | `15` | Farthest release from the order's arrival; the schedule looks no further ahead |

```toml
[offhours_queue]
enabled = true
store_dir = "queue"

[offhours_queue.markets.cna]
enabled = true
holidays_file = "../quote/cna_holidays.txt"
release_lead_s = 60
windows = [{ open = "09:30", until = "14:55" }]
```

- **Trading day**: a weekday of `[markets.<market>] trading_weekdays` that is not a holiday. The holidays are the dates of the holiday file; with `[calendar] source = "quote"` the A-share holidays are kunlun-quote's trading calendar for every year it covers (`years`, provisional days included) and the holiday file's dates for the other years (§4.15). The queue takes only markets whose trading day is the calendar day (`[markets.<market>] day_cutoff = "00:00"`), so windows never cross midnight; the built-in FX parameters (`day_cutoff = "17:00"`) cannot enable it.
- **A-share schedule** (Shanghai time): on trading days `[09:29, 14:55)` is direct, the lunch break included; 00:00–09:29 (the opening auction included) queues for 09:29 the same day; from 14:55 and on non-trading days orders queue for 09:29 of the next trading day. For example, 2026-09-30 15:10 releases on 2026-10-08 at 09:29 (National Day 10-01 to 10-07).
- **Time zone**: windows are local times of `[markets.<market>] timezone`. An ambiguous local time (clocks set back) is its earlier instant; a skipped one (clocks set forward) moves forward by the length of the gap.
- **Validation** (exit code 2): every window must open before it ends; sorted by `open`, each release must fall on the same day and strictly after the `until` of the window before it, so windows may neither overlap nor touch and `release_lead_s` must be less than the gap between them; an enabled table needs at least one window; `max_wait_days`, `max_per_account`, `max_total`, and `release_rate_per_sec` must be greater than 0. A malformed holiday file of an enabled market is a configuration error; a missing one means no holidays and logs `account.queue: holidays.missing`.
- **Holiday coverage**: at startup, at every reload, and at every new calendar, a market whose holidays do not cover the year of the day 30 days ahead logs `account.queue: holidays.coverage`. From the holiday file alone, the file must list a date of that year or later (`last=…`, `hint="add the coming year's holidays to the holiday file"`; the shipped A-share file ends with `2026-10-07`, [deployment §2.7](deployment.md#27-off-hours-order-queue-kunlun-account)). With the trading calendar, the year must be in the calendar's `years`; provisional days and the holiday file's dates do not count (`source=quote version=… years=[…] hint="kunlun-quote has not applied <year> yet"`): the warning ends once kunlun-quote applies that year (§14.15).
- **Store**: `offhours.wal` has the layout of the order cache WAL (header with magic, version, and epoch, then CRC-framed records) with magic `ACCQUE01` and a fixed epoch; it belongs to no trading day and does not rotate. At startup, after the order cache WAL is restored, account replays the store, puts the live entries missing from the order cache (another trading day's WAL) into the current day's WAL, settles entries the order cache shows forwarded or closed, and compacts the store to the live entries. A store that cannot be opened or compacted stops startup. With `enabled = true` and nothing queued, the file holds only its 18-byte header. The startup log shows `account.queue: store.restored` and, per market, `account.queue: schedule.next mkt=<market> at=<release>`.
- **Halts**: with `enabled = true` the queue owns the session schedule of its markets. A `stop_sending` from system whose only cause is `schedule` leaves such a market open (`account.ctrl: schedule.halt.ignored`); an operational halt (`order_stop`, any other cause, or a push that names none, such as the `state_sync` of an earlier system) refuses its new orders with `5009` and holds its release. The summary shows `halted` (the halt orders meet) and `halt_causes` per market ([internal protocol §7.3](protocols/internal.md#73-control-channel)).
- **Intake**: an order of a queue market takes the direct path inside a direct interval of a trading day while no order of the market waits; otherwise it is queued for the next direct interval, or for the current one, at its tail, while orders still wait. A queued order passes the static gate checks, the market's operational halt (`5009`), the order type (day limit orders; day market orders only with `accept_market_orders`; `5009`), the lot size and price tick of `[markets.<market>]` (`5004`, `5005`), the limits above (`6001`), and the risk pre-check of its account's shard (`check_queued`, given the account's other queued orders; the engine's code, `5010` by default, and `6000` when the shard does not answer within 2 seconds); a release more than `max_wait_days` away is rejected with `5009`. It needs no order link. The client gets `OrderStatus 'A'` with `text = "queued release_at=<RFC 3339> day=<YYYYMMDD>"` once the `QUEUED` record is synced ([error codes §3.3](error-codes.md#33-account), [client protocol §7.2](protocols/client-v1.md#72-orderstatus)). The queue freezes no funds or positions; the default risk engine passes every pre-check.
- **Release**: at `open - release_lead_s` the release task sends the due orders in arrival order, paced by `release_rate_per_sec`, through the static gate checks again, the account's risk shard, and K5. An operational halt, a disconnected order link, or a risk engine that is not ready makes the release wait (`release.blocked`), retried every `tick_ms`; orders still waiting when the direct interval ends expire (`OrderStatus 'C'`). An account that starts inside the interval releases at once (`release.late`); one that starts after it expires what it missed. The `RELEASING` record precedes each send, so a restart sends an interrupted release again with the same order ID and ClOrdID.
- **Cancel and replace**: a cancel of a queued order ends it in the queue (`OrderStatus '4'`, nothing sent to order). A replace follows `replace`: refused with `5008` (A shares under `follow_market`, as after the open), or amended in place after the operational halt, the replace-content checks, the trading units, and the risk pre-check; the `AMENDED` record is synced and every session of the account gets `OrderStatus 'A'` with `text` ending in ` replaced`. A new price or a larger quantity moves the order to the tail of its release; a smaller quantity keeps its place. During its release both requests get `6000`.
- **Holiday reload**: `POST /admin/queue/reload` (and `SIGHUP` on Unix) reads every queue market's holiday file again; with the trading calendar in use, the file is merged with that calendar, which still decides the years it covers. Queued orders whose day stopped being a trading day move to the next direct interval (`order.retargeted`, `OrderStatus 'A'` with the new release; their ClOrdID is assigned again at the release when the service trading day differs); orders never move to an earlier release. A malformed file leaves the schedule in force and answers 500. A new trading calendar from kunlun-quote moves queued orders the same way, at once (§4.15).
- **Operations**: `POST /admin/queue/release?market=<market>` starts or retries the market's release at once inside its direct interval (409 elsewhere); `POST /admin/queue/expire?order_id=<id>` expires one waiting order (`OrderStatus 'C'`, `expired in queue: operator`; 404 when the order is not in the queue, 409 during its release). Both listen on `[account] http_bind` and are audited (`admin`).
- **Logs** (`account.queue:`): `order.queued`, `order.risk.refused`, `order.canceled.in.queue`, `order.amended.in.queue`, `order.expired.in.queue`, `order.retargeted`, `release.start`, `release.requested`, `release.blocked`, `release.unblocked`, `release.late`, `release.overrun`, `release.resend`, `clordid.reassigned`, `release.done`, `schedule.next`, `holidays.reloaded`. Audit kinds `order_queued`, `order_queue_canceled`, `order_queue_amended`, `order_queue_expired`, and `queue_release` (one per release); a release's acceptance and rejection are `order_accepted` and `order_rejected` with `"stage": "release"`.
- **Summary**: `offhours_queue` has `enabled`, `store`, `clock` (`system`, or `file:<path>` with `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE`, §1.5), `now`, `depth`, and per market `state` (`disabled` with the master switch off; otherwise `blocked` while due orders wait for a halt, the order link, or the risk engine, `draining` inside a direct interval while orders wait, `direct` inside one with nothing waiting, or `queueing` outside), `depth`, `waiting` (orders already due), `blocked` (`halted`, `order_link_down`, `risk_not_ready`, or null), `next_release` (RFC 3339 in market local time, for example `2026-11-05T09:29:00+08:00`), `next_release_day` (`YYYYMMDD`), `last_release` (`due`, `day`, `at`, `sent`, `resent`, `released`, `rejected`, `elapsed_ms`, `last_at`, `late`, `overrun`; null before the first release), `windows`, `release_lead_s`, `max_wait_days`, and `holidays` (`source` `none`/`missing`/`loaded`, or `quote` while a trading calendar is in use; `path` of the holiday file, `count` and `last` of the holidays in force; with `[calendar] source = "quote"` also `calendar`, §4.15). Counters: `queue_accepted`, `queue_canceled`, `queue_expired`, `queue_released`, `queue_release_rejected`, `queue_release_late`, `queue_release_blocked_ms`, `queue_release_overrun`, `queue_full_rejected`, `queue_type_rejected`, `queue_clordid_reassigned`, `queue_amended`, and the trading calendar's `calendar_version` (0 = none) and `calendar_link_up` (0 or 1).
- **Queued orders**: `/admin/query?type=queue[&market=cna][&account=<full_account>]` lists the waiting orders in release order with `state` (`queued` or `releasing`), `seq`, `arrival_us`, `release_at`, `target_day`, and the order fields.
- **Consistency**: a queue market's system schedule should stay open all day (a schedule halt is ignored, but logs a warning at every close) and order must accept orders at the release (§8.1, rows 40–42).

The templates enable the queue (`enabled = true`) with the A-share table at its defaults.

### 4.14 `[directory]` (Daily Directory, K7)

The `trading` view of kunlun-system's daily directory (§7.13) over the `[system]` connection (§4.7): every account
with its status, markets, name, risk settings, and tasks. Enabled, account subscribes next to the control channel, swaps the
client data of the order gate while running, routes accounts it did not know to their shard by hash, hands every
publication to the shards' risk engines (the first `scheduled` or `catch_up` publication of a day starts the risk day,
and each entry's `risk` holds the account's settings, §4.16), keeps each entry's `tasks` for query kind 11 and sends
Notification kind 7 to the sessions of an account whose tasks changed (§7.19), writes it to `last_applied`, and
acknowledges it. The file is restored before
the shards start, so a restart without kunlun-system keeps the last publication; `clients.toml` (`[account] clients`)
is used only until the first publication. Query kind 11 is answered `4004` while the directory is disabled or before
the first publication is applied. The subscription uses `[system] request_timeout_ms` and
`retry_interval_ms`. Disabled, `clients.toml` is read once at start.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Use the directory |
| `last_applied` | Path | `""` = `{data_dir}/directory-trading.json` | The newest applied publication, relative to the working directory |

### 4.15 `[calendar]` (Trading Calendar of the Off-Hours Queue, K30)

Where the A-share holidays of the off-hours queue (§4.13) come from. With `source = "quote"`, while
`[offhours_queue] enabled = true` and `[offhours_queue.markets.cna]` is enabled, account subscribes at kunlun-quote as
`subscriber` with no symbol and the `calendar` feature (K30, [internal protocols §22](protocols/internal.md)):
kunlun-quote answers with its trading calendar (§14.15) and pushes every change, the queue takes each one at once, and
the calendar is cached for the next start. With `source = "file"` nothing connects to kunlun-quote and the holiday file
alone is used, as before.

| Key | Type | Default | Description |
|---|---|---|---|
| `source` | `"file"` or `"quote"` | `"file"`; template `"quote"` | `file`: `[offhours_queue.markets.cna] holidays_file` alone. `quote`: kunlun-quote's trading calendar, the holiday file only for the years it does not cover |
| `quote_addr` | `host:port` | `"127.0.0.1:9130"`; template `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"` | kunlun-quote `[listener] bind`; must not be empty with `quote` |
| `subscriber` | String, 1–32 characters without spaces | `"account"` | Subscriber name on quote's `[registry.subscribers]` allowlist (the templates list `account` with `max_symbols = 1`) |
| `resync_ms` | Integer (milliseconds) > 0 | `60000` | Interval of the reconciling `sync`; also the longest retry delay |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `3000` | Timeout of one control request; also exposes half-open connections |
| `cache_dir` | Path, not empty | `"calendar"` | Directory of the cached calendar, relative to `[account] data_dir`: `cna.json` (the snapshot) and `cna_holidays.generated.txt` (the same dates in the holiday-file format) |

The link keys are checked only with `source = "quote"`. The channel is `account_quote`
(`[redundant_channel.overrides.account_quote]`, always cumulative, two slots by default; `slot_count = 0` is refused;
§1.7.3).

```toml
[calendar]
source = "quote"
quote_addr = "${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"
subscriber = "account"
resync_ms = 60000
request_timeout_ms = 3000
cache_dir = "calendar"

[redundant_channel.overrides.account_quote]
ack_model = "cumulative"
slot_count = 2
```

| Situation | A-share holidays of the queue | `holidays.source` / `calendar.origin` |
|---|---|---|
| kunlun-quote sent a calendar | That calendar for the years it covers (`years`; provisional days are holidays), the holiday file for the others | `quote` / `quote` |
| No calendar from kunlun-quote yet, a valid cache | The cached calendar, merged the same way | `quote` / `cache` |
| Neither | The holiday file alone | `loaded` (or `missing`, `none`) / `file` |

- **Start**: account reads the cache when it opens the queue (`account.calendar: loaded origin=cache version=…`); an
  unreadable or invalid cache counts as none. K30 starts with the service's links (`account.calendar: link.start
  addr=… subscriber=…`); without a cache it logs `account.calendar: waiting rsn="no cache; the holiday file is used
  until kunlun-quote answers"`.
- **Changes**: every calendar kunlun-quote sends (right after an answer, or pushed on a change) is checked and applied
  whatever its version; a version below the one in use logs `account.calendar: version.regressed from=… from.origin=…
  to=…` and is applied anyway, since kunlun-quote's calendar is authoritative once it answers. The queue swaps its
  schedule under the lock it shares with `POST /admin/queue/reload` and wakes the release task: a queued order whose
  day stopped being a trading day moves to the next direct interval with `OrderStatus 'A'` and its new release, as
  after a reload. The calendar is then written to the cache (a failure only logs `cache.write.failed`).
- **kunlun-quote without a calendar** (its `[calendar]` off, or no version yet) answers without one: the queue keeps
  its cache or the holiday file. While kunlun-quote is unreachable the calendar in use stays.
- **Not followed**: with `source = "quote"` but the queue off or no enabled `[offhours_queue.markets.cna]`, K30 does not
  start and account logs `account.calendar: no.link rsn="[offhours_queue] enabled = false"` (or `rsn="[offhours_queue.markets.cna]
  is not enabled"`) `hint="the holiday files are used; kunlun-quote's calendar is not followed"`.
- **Summary** (`/admin/query?type=summary`): `offhours_queue.markets.cna.holidays.calendar` = `{ version, sha256, years,
  origin, link_up, as_of_us }` (`origin` is `quote`, `cache`, or `file`; before any calendar `version`, `sha256`, and
  `as_of_us` are null, `years` is empty, and `origin` is `file`); `link_up` is true while kunlun-quote answers and
  accepts the subscription. Counters `calendar_version` and `calendar_link_up`. The key is absent with
  `source = "file"`.
- **Logs** (`account.calendar:`): `loaded`, `waiting`, `link.start`, `link.up`, `link.down`, `request.refused
  subscriber=… code=…` (for example `2207` when `account` is not on kunlun-quote's allowlist; logged once per code until
  the next accepted answer; the link counts as down), `applied version=… sha256=… years=[…] holidays=N provisional=N
  in.use=N origin=…`, `version.regressed`, `invalid` (a calendar that fails its checks; the one in use stays),
  `cache.write.failed`, `no.link`, `link.stopped`.
- **Rollback**: `source = "file"` and a restart of account return the queue to the holiday file alone.

### 4.16 `[risk]` (Risk Engine)

The risk engine of every shard (`libs/kunlun-risk`, [architecture §4.12](architecture.md#412-risk-control-kunlun-account-libskunlun-risk)):
per account a daily trading limit per currency and inventory levels per symbol, set by managers in kunlun-system and
carried in the `trading` view (§4.14). **Without `[risk]`** every order passes untracked, as with
`engine = "passthrough"`, and query kind 10 is answered `4004`; the same holds when every market is `off`. With a
`shadow` or `enforce` market, `[directory] enabled = true` is required (exit code 2 otherwise): the risk day starts
with the directory's daily publication. Unknown keys, and keys of another market (for example `margin_bp` under
`cna`), are refused (exit code 2).

| Key | Type | Default | Description |
|---|---|---|---|
| `engine` | `"plan"` or `"passthrough"` | `"plan"` | `plan`: the risk engine. `passthrough`: every market is `off` (the emergency switch) |
| `fsync_before_forward` | Boolean | `true` | Flush the risk log once per shard batch before any order of the batch is forwarded or refused. `false`: the shard timer (`[shards] checkpoint_interval_ms`) flushes, and a crash of the host can lose the holds of orders already sent |
| `snapshot_interval_ms` | Integer (milliseconds) ≥ 1 | `60000` | Checkpoint (snapshot and a new log generation) at least this often while records are written |
| `snapshot_every_records` | Integer ≥ 1 | `5000` | Checkpoint after this many records |
| `wal_prealloc_mb` | Integer 1–4096 | `16` | Preallocated size of a log file in MiB; it doubles when full |
| `retain_days` | Integer | `10` | Days old log generations stay in `archive/` (0: removed at the next checkpoint) |
| `baseline_retry_ms` | Integer (milliseconds) ≥ 1 | `5000` | Wait between baseline requests (K7 `risk_baseline`) that were refused, answered `not_ready` or `unavailable`, or not answered within 60 s |

`[risk.markets.<market>]`, `<market>` `cna` or `fx`; a market without a table is `off`. Keys left out take the
default:

| Key | Markets | Type | Default | Description |
|---|---|---|---|---|
| `mode` | both | `"off"`, `"shadow"`, `"enforce"` | `"off"` | `off`: orders pass untracked. `shadow`: orders are checked, held in the limit pool, recorded, and shown in query kind 10, but a refusal passes (`account.risk: shadow.would_reject`). `enforce`: refusals are answered (5015–5019) |
| `unlisted_symbol` | both | `"block"`, `"allow"` | `"block"` | A symbol neither held at the baseline nor set by a manager: `block` gives it the levels `[0, 0]` (nothing can be opened); `allow` does not check its levels |
| `sellable_check` | `cna` | Boolean | `true` | T+1: a sell above the position at the open less the day's sells and the working sells is refused (5018) |
| `market_order` | both | `"reject_buy"`, `"reject"` | `cna` `"reject_buy"`, `fx` `"reject"` | Market orders refused with 5019: `reject_buy` refuses buys and checks a sell's quantity only; `reject` refuses both (the only value FX accepts) |
| `fee_reserve_bp` | `cna` | Integer 0–10000 | `0` | Basis points added to a buy's amount for fees (10 = 0.1 %), so a limit used up in full leaves the fees covered |
| `margin_bp` | `fx` | Integer 1–10000 | `500` | Margin of the part of an order that opens a position, in basis points of its notional (500 = 5 %, 20 times leverage) |
| `margin_overrides` | `fx` | Table of pair = Integer 1–10000 | `{}` | Margin per currency pair (six capital letters), overriding `margin_bp`; `[risk.markets.fx.margin_overrides]` |
| `deduct_unrealized_loss` | `fx` | Boolean | `true` | The baseline cash of a quote currency less the unrealized loss of the FX positions in it (`margin` of the position service's cash row); `false`: the cash alone |

```toml
[risk]
engine = "plan"
fsync_before_forward = true
snapshot_interval_ms = 60000
snapshot_every_records = 5000
wal_prealloc_mb = 16
retain_days = 10
baseline_retry_ms = 5000

[risk.markets.cna]
mode = "shadow"
unlisted_symbol = "block"
sellable_check = true
market_order = "reject_buy"
fee_reserve_bp = 0

[risk.markets.fx]
mode = "off"
unlisted_symbol = "block"
margin_bp = 500
market_order = "reject"
deduct_unrealized_loss = true

[risk.markets.fx.margin_overrides]
# USDJPY = 300
```

The templates (`configs/dev`, `deploy/compose`) have the values above: A-shares in `shadow`, FX `off`.

- **Files**: every shard keeps `{data_dir}/risk/shard-{n}/` (`n` from 1): `risk-{generation}.wal`, `snapshot.bin`,
  `archive/`; the due risk day is `{data_dir}/risk/day.json`. Inspect them with `risk-wal`
  ([deployment §2.11](deployment.md#211-risk-control-kunlun-account)). With every market `off` no file is written.
- **Changing a mode** needs a restart. A market made `shadow` or `enforce` during the day asks kunlun-system for its
  positions then (the day's cash stays the morning's); a market made `off` is no longer checked.
- **Margin**: `margin_bp` here is what the checks use; kunlun-system's `[risk.estimate.fx]` (§7.18) only feeds the
  manager-app's estimate and should hold the same values.
- **Summary and readiness**: `/admin/query?type=summary` has `risk` (`engine`, `modes`, `markets`, and per shard `day`,
  `ready`, `synced_us`, `accounts`, the baseline still needed, `failure`); `/admin/query?type=risk&account=<full_account>`
  gives the account's plan (amounts as decimal strings, with `effective_base`, `buyable`, `can_sell`; `null` without a
  tracked market) and its shard; `/ready` shows `risk_markets` (each market ready or not). Counters
  `risk_baseline_requests`, `risk_baseline_retries`, `risk_baseline_received`, `risk_shadow_would_reject`,
  `risk_engine_errors`, `risk_reconcile_mismatches`.
- **Logs** (`account.risk:`): `engine.on`, `engine.off`, `engine.open`, `engine.open.failed`, `day.restored`, `day.due`,
  `day.unconfirmed`, `day.pending`, `day.started`, `baseline.request`, `baseline.received`, `baseline.retry`,
  `baseline.refused`, `baseline.applied`, `baseline.market_added`, `settings.applied`, `settings.invalid`,
  `shadow.would_reject`, `engine.error`, `engine.failed`, `checkpoint`, `checkpoint.failed`, `wal.torn_tail`,
  `wal.write.failed`, `reconcile.mismatch`, `reconcile.done`.

---

## 5. order (`order.toml`)

Order intake, market resolution, simulated matching, FIX execution reports, and journaling. Every service section, including `[engine.*]`, `[engine.*.quote_bar]`, `[quote_link]`, and `[calendar]`, rejects unknown keys. Relative paths in `[engine.cna.quote_bar]` are resolved against the directory of `order.toml`.

### 5.1 `[order]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `ip:port` | `"0.0.0.0:9999"` | Listener shared by K5 account orders and K8 system heartbeats, dispatched by the first frame format. Must be a valid `ip:port`; hostnames are not accepted |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template `["127.0.0.1", "${KUNLUN_PROXY_HOST:-127.0.0.1}"]` | Sources allowed to connect: the hosts of account and kunlun-system; a connection from any other address is closed before a byte is read. Empty means any. Individual IPs only, no host names or CIDRs |
| `data_dir` | Path | `"./data/order"` | Journal root: `{data_dir}/{fx or cna}/{trading day YYYYMMDD}.journal`; also holds the cached trading calendar (`{data_dir}/calendar/`, `[calendar] cache_dir`, §5.11) |
| `fault_reject_every_n` | Integer | `0` | Fault injection: reject one business packet with an envelope Reject every N packets; 0 disables it. `KUNLUN_ORDER_FAULT_REJECT_EVERY_N` takes precedence when greater than zero |
| `first_frame_timeout_ms` | Integer (milliseconds) | `30000` | Deadline for a new connection to send its first frame; minimum 1 |

### 5.2 `[heartbeat]` and `[heartbeat.stop_times]`

| Key | Type | Default | Description |
|---|---|---|---|
| `reply_alive` | Boolean | `true` | Whether Start or Alive receives order's current state: Stop during an order halt, otherwise Alive; `false` sends no response |
| `stop_times.<market>` | `"HH:MM"` or `"HH:MM:SS"` | Empty table | Per-market order-halt time in the local time zone from `[markets.<market>]`. At that time, send Stop to every heartbeat connection and remain halted until the local date rolls over; all heartbeats receive Stop during the halt. Keys may only be `fx` or `cna`; omitted markets never send Stop |

```toml
[heartbeat.stop_times]
fx = "16:59"
cna = "15:00"
```

### 5.3 `[router.symbol_overrides]`

Instrument-symbol → market override table. order resolves an order's market in this sequence: this table, then symbol pattern. Six-digit A-share symbols beginning with `60` or `68` map to SSE, while `00` or `30` map to SZSE. Prefixes `90` and `20` identify B-shares and are not inferred as A-shares. Six uppercase letters indicate FX when each three-letter half is a recognized, distinct ISO 4217 currency. If neither resolves the market, reject the order; there is no fallback market. order does not read `instruments.toml`.

| Value | Meaning |
|---|---|
| `"fx"` | FX; exchange must be absent |
| `"cna"` | China A-shares; infer the exchange from the symbol prefix and fail startup if inference fails |
| `"cna.sse"`, `"cna.xshg"` | SSE-listed China A-share instrument |
| `"cna.szse"`, `"cna.xshe"` | SZSE-listed China A-share instrument |

Values are case-insensitive. The template includes `XAUUSD = "fx"` (already inferred as FX because `XAU` is recognized), `"510300" = "cna.sse"`, and `"159915" = "cna.szse"`; prefixes `51` and `15` are not in the built-in symbol map and require overrides.

### 5.4 `[engine.fx]` and `[engine.cna]`

One simulation engine per market; both markets use the same keys.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Must be Boolean; `false` rejects all orders for the market with an envelope Reject |
| `fill_mode` | `"instant"` or `"quote_bar"` | `"instant"`; templates `"instant"` (Compose cna `"quote_bar"`) | `instant`: the rules of this table. `quote_bar`: orders fill on complete 5-minute bars of kunlun-quote (`[engine.cna.quote_bar]` below); A-shares only, `[engine.fx] fill_mode = "quote_bar"` stops startup |
| `fill_delay_ms` | Integer (milliseconds) | `0` | Delay from order acknowledgment to first fill; 0 fills immediately after acknowledgment |
| `partial_fill_pct` | Integer 1..=100 | `100` | Percentage of order quantity filled initially, rounded down to the trading unit; 100 fills the entire order |
| `complete_partial` | Boolean | `true` | Whether remaining quantity fills after another delay. If `false`, it rests until canceled or expired. IOC remainder expires immediately; FOK expires entirely without a fill when `partial_fill_pct < 100` |
| `session_check` | Boolean | `false` | Whether to enforce `[markets.<market>]` trading weekdays and sessions, excluding holidays; reject as market-halted when closed |
| `queue_capacity` | Integer > 0 | `4096` | Engine command-queue capacity |
| `day_check_interval_ms` | Integer (milliseconds) | `1000` | Rollover check interval, minimum 10; DAY orders expire at rollover. Under `quote_bar` also the pace of the `expire_deadline` check |

`[engine.<market>.reference_prices]` maps instrument symbols to decimal strings greater than zero; invalid values fail startup. The default is empty.

- With a reference price, buy limits fill at or above it and sell limits at or below it, at the reference price. Nonmarketable DAY orders rest; IOC/FOK expire immediately. Market orders fill at the reference price.
- Without a reference price, limit orders fill at their limit price and market orders are rejected.

`[engine.<market>.chaos]` selects each new-order result randomly by weight:

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false` | When disabled, every new order follows normal matching rules |
| `seed` | Integer | `0` (template: `42`) | Random seed; the same seed and command sequence produce the same result sequence |
| `reject_weight` | Integer | `30` | Weight for rejecting the new order |
| `new_only_weight` | Integer | `30` | Weight for acknowledgment without a fill, resting until cancellation or expiry |
| `new_and_filled_weight` | Integer | `40` | Weight for acknowledgment followed by normal fill rules |

Weights need not total 100; each probability is its weight divided by the sum. All-zero weights disable chaos behavior.

The A-share engine additionally enforces market parameters: buy quantity must be a multiple of `buy_lot_size`, exchange is inferred from the symbol prefix, and replacements always return 35=9 when `replace_supported = false`.

#### `[engine.cna.quote_bar]` (Bar-Driven Matching)

Used only with `[engine.cna] fill_mode = "quote_bar"`. The instant-mode keys `fill_delay_ms`, `partial_fill_pct`,
`complete_partial`, and `reference_prices` then have no effect; values other than their defaults are named in a
startup warning. Fills are simulated: a touched 5-minute bar fills a limit order at its limit, or at the bar's open
when the bar opened better than the limit, and the quantity is capped by the bar's volume.

| Key | Type | Default | Description |
|---|---|---|---|
| `rule` | `"touch"` or `"conservative"` | `"touch"` | `touch`: a buy fills when `limit >= low`, a sell when `limit <= high`. `conservative`: the whole range must be inside the limit (buy `limit >= high`, sell `limit <= low`). Under both rules a limit order never fills worse than its limit (see the matching rules below) |
| `final_only` | Boolean | `true` | Only complete bars fill orders; `false` lets forming bars fill (tests only) |
| `ioc_max_bar_age_ms` | Integer (milliseconds) > 0 | `600000` | IOC and FOK orders decide at once on the latest complete bar if it is at most this old; otherwise they are canceled with "no recent market data" |
| `volume_limit` | Boolean | `true` | Fills are bounded by the bar's volume; `false` fills every touched order in full |
| `max_participation_pct` | Integer 1..=100 | `100` | Share of a bar's volume the simulator may take, in whole percent |
| `market_order` | `"bar_reference"` or `"reject"` | `"bar_reference"` | `bar_reference`: a Day market order fills on each eligible bar at its least favourable price (buy `high`, sell `low`); IOC/FOK market orders at the latest complete bar's close. `reject`: market orders are rejected |
| `entry_window` | `["HH:MM", "HH:MM"]` (seconds optional), local time | `["09:15", "14:55"]` | New orders are accepted on trading days from the first time up to, not including, the second. Before it or on a non-trading day: 150=8 "market is closed"; from the second time on: "order entry closed for the day" |
| `expire_deadline` | `"HH:MM"`, local time | `"15:30"` | Day orders of the trading day expire at this time at the latest, when the quote service has not announced the session close |
| `cancel_mode` | `"immediate"` | `"immediate"` | A cancel takes effect in processing order: one that reaches the engine before a bar removes the order |
| `holidays_file` | Path | `""`; template `"../quote/cna_holidays.txt"` | Exchange holidays (§11), relative to `order.toml`; shared with kunlun-quote. With `[calendar] source = "quote"` it supplies only the years kunlun-quote's trading calendar does not cover (§5.11). A missing file logs a warning (only weekends are closed); a malformed one stops startup |

Matching rules:

- A limit order **never fills worse than its limit**: at the bar's open when the bar started at or after the
  acceptance and opened better than the limit (buy `open < limit`, sell `open > limit`: the order was marketable
  when the bar opened), otherwise at the limit (the price came to the limit during the bar, or, under
  `conservative`, the bar the order arrived in opened before it). A buy at 42.85 released at 09:29 fills on the
  first bar at that bar's open, say 42.45; a buy at 42.30 on the same bar, which traded down to 42.24, fills at
  42.30. Eligible bars are complete and, under `touch`, start at or after the order's acceptance (the bar the order
  arrived in does not count); under `conservative` they end after it. A Day order fills only on bars of its own
  trading day. Each bar is processed once per symbol; a later revision of a processed bar is ignored.
- **Volume**: each complete bar has one pool per side, `floor(volume × max_participation_pct / 100)`, shared by every
  order of the simulator. Within a side, market orders come first, then the better limit, the earlier acceptance, and
  the lower order ID. Each fill is `min(leaves, available)` rounded down to the lot (buy 100 shares, sell 1); a bar
  with volume 0 fills nothing. A Day order that is not filled completely waits for the next touching bar.
- **IOC and FOK** decide at once on the latest complete bar (`limit >= close` for a buy, `limit <= close` for a
  sell) and fill at its close. IOC fills what the pool still holds and cancels the rest; FOK fills only when the pool
  covers the whole quantity, otherwise it is canceled with "FOK order cannot be fully filled".
- **Expiry**: the quote service's `session_closed` (after the day's last bar) expires the Day orders of that day and
  earlier, and so does `expire_deadline`; both report 150=C "DAY order expired at market close".
- Every bar fill carries the bar's end as TransactTime, so a restarted order rebuilds from its journal which bars and
  how much of each pool its orders used, and the same bars fill nothing twice.
- The engine receives bars only through `[quote_link]` (§5.10). Without it, resting A-share orders never fill and only
  expire.

### 5.5 `[report]`

| Key | Type | Default | Description |
|---|---|---|---|
| `reply_addr` | `host:port` | `"127.0.0.1:4880"`; template: `"${KUNLUN_PROXY_HOST:-127.0.0.1}:4880"` | K6a reply `[intake] bind`; must not be empty |
| `sender_comp_id_fx` | String | `"KUNLUN-FX"` | Tag 49 for FX execution reports |
| `sender_comp_id_cna` | String | `"KUNLUN-CNA"` | Tag 49 for A-share execution reports; must differ from FX |
| `target_comp_id` | String | `"KUNLUN-ORD"` | Tag 56 |
| `client_role` | String | `"order"` | K6a handshake role marker: eight ASCII bytes, truncated or space-padded |
| `shutdown_flush_ms` | Integer (milliseconds) | `3000` | Shutdown deadline for sending every report and receiving reply acknowledgments; unfinished reports replay with 43=Y at next startup |

All three CompIDs must be nonempty printable ASCII without `=`. Downstream parsing resolves the market from Tag 49 values `KUNLUN-FX` and `KUNLUN-CNA`; other values fall back to Tag 207 or symbol pattern. A report is invalid if none resolves the market. Retain the defaults where possible.

### 5.6 `[journal]`

| Key | Type | Default | Description |
|---|---|---|---|
| `group_commit_ms` | Integer 0..=1000 (milliseconds) | `50` | Minimum interval between fsync calls; inbound-only records also persist on this cycle, minimum 10 |
| `fsync` | Boolean | `true` | When `false`, write only to the OS cache: process crashes retain data, but power loss may lose the final segment |

### 5.7 `[redundant_channel]`

See §1.7.3. order reads `order_forward` only for acknowledgment batching, `reply_intake` for all K6a client keys, and `order_quote` for the K19 client keys (always cumulative; template `slot_count = 1`).

Template difference: `[redundant_channel.defaults] reconnect_backoff_max_us = 5000000` instead of 10000000. The template sets `ack_model`, `resend_retention_ms`, and `slot_count` under `[redundant_channel.overrides.order_forward]`, but order reads only `ack_batch_size` and `ack_batch_interval_ms`; the other three have no order-side effect because account controls those K5 parameters.

### 5.8 `[markets.fx]` and `[markets.cna]`

See §1.7.4.

### 5.9 `[logging]` and `[shutdown]`

See §1.7.1 and §1.7.2. order uses only `[shutdown] drain_ms` (template 300; default 500).

### 5.10 `[quote_link]` (K19)

The A-share engine's subscription at kunlun-quote, used with `[engine.cna] fill_mode = "quote_bar"`. The subscribed
set is exactly the symbols with orders resting for bars, each with the earliest acceptance time as the start of its
catch-up; it is declared once the journal is replayed and on every change, so a symbol without resting orders is
removed.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Connect to kunlun-quote. With `quote_bar` and the link off, order logs a warning at startup and resting orders only expire |
| `addr` | `host:port` | `"127.0.0.1:9130"` | kunlun-quote `[listener] bind`; quote runs on the order host |
| `subscriber` | String, 1–32 characters | `"order-cna"` | Subscriber name on quote's `[registry.subscribers]` allowlist |
| `resync_ms` | Integer (milliseconds) > 0 | `60000` | Interval of the reconciling `sync` of the whole set (also repairs lost pushes) |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `3000` | Timeout of one control request; also exposes half-open connections |

The section is validated only when enabled. Pushed bars become fills as described in §5.4; the quote service's
`session_closed` notice, or the closed day its answers report, expires the day's orders. While the link is down,
resting orders stay as they are and are matched against the catch-up bars after it comes back. With
`[calendar] source = "quote"` every control request also declares the `calendar` feature, so the link carries the
trading calendar as well (§5.11).

### 5.11 `[calendar]` (Trading Calendar of the A-Share Engine)

Where the A-share engine's holidays come from, with `[engine.cna] fill_mode = "quote_bar"` (only that mode checks
exchange holidays). With `source = "quote"`, K19 (§5.10) declares the `calendar` feature: kunlun-quote answers with its
trading calendar (§14.15) and pushes every change, the engine's holidays are replaced at once, and the calendar is
cached for the next start. With `source = "file"` the engine uses `[engine.cna.quote_bar] holidays_file` alone, as
before.

| Key | Type | Default | Description |
|---|---|---|---|
| `source` | `"file"` or `"quote"` | `"file"`; template `"quote"` | `file`: the holiday file alone. `quote`: kunlun-quote's trading calendar over K19, the holiday file only for the years it does not cover |
| `cache_dir` | Path, not empty | `"calendar"` | Directory of the cached calendar, relative to `[order] data_dir`: `cna.json` (the snapshot) and `cna_holidays.generated.txt` (the same dates in the holiday-file format) |

```toml
[calendar]
source = "quote"
cache_dir = "calendar"
```

| Situation | Holidays of the engine | Origin |
|---|---|---|
| kunlun-quote sent a calendar | That calendar for the years it covers (`years`; provisional days are holidays), the holiday file for the others | `quote` |
| No calendar from kunlun-quote yet, a valid cache | The cached calendar, merged the same way | `cache` |
| Neither | The holiday file alone | `file` |

- **Start**: order reads the holiday file, then the cache: `order.calendar: loaded origin=cache version=… sha256=…
  years=[…] holidays=N dir="…"`, or `loaded origin=file version=- holidays=N dir="…" rsn="…"` without a usable cache.
  `order.main: order.boot.holidays … calendar.source=file|quote` and `order.quote: link.start … calendar=true|false`
  show the choice.
- **Changes**: every calendar kunlun-quote sends is checked and used whatever its version (a version below the one in
  use logs `order.calendar: version.regressed from=… from.origin=… to=…`; kunlun-quote's calendar is authoritative once
  it answers). It applies from the next entry check on: new orders on a day that became a holiday are rejected (150=8
  "market is closed"), orders already resting are not affected. Each one logs `order.calendar: applied version=…
  sha256=… years=[…] holidays=N provisional=N in.use=N origin=quote` and is written to the cache (a failure only logs
  `order.calendar: cache.write.failed`). order has no `/metrics`: this log line and `{data_dir}/calendar/cna.json`
  show which calendar it uses.
- **kunlun-quote without a calendar** (its `[calendar]` off, or no version yet) answers without one: the engine keeps
  the cache or the holiday file.
- **Not followed**: `source = "quote"` is not a configuration error without the link. With `[quote_link]
  enabled = false` order logs `order.calendar: no.link rsn="[quote_link] enabled = false" hint="the holiday file and
  the cache are used"`; with `fill_mode = "instant"` it logs `order.calendar: no.link rsn="[engine.cna] fill_mode is
  not quote_bar" hint="only quote_bar checks the exchange holidays; the calendar is not followed"`.
- Other logs: `order.calendar: invalid` (a calendar that fails its checks; the one in use stays).
- **Rollback**: `source = "file"` and a restart of order return the engine to the holiday file alone.

---

## 6. reply (`reply.toml`)

K6a report ingress, reply_seq ranges, K6b forwarding, and persistence. Every service section rejects unknown keys.

### 6.1 `[reply]`

| Key | Type | Default | Description |
|---|---|---|---|
| `logs_dir` | Path | `"./logs"` | Log root; FIX log, dead-letter file, and range records default to `{logs_dir}/{UTC YYYYMMDD}/` |
| `metrics_interval_ms` | Integer (milliseconds) | `10000` | Interval for writing counters to logs; 0 disables output |

### 6.2 `[intake]` (K6a)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"0.0.0.0:4880"` | K6a listener; must not be empty |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template: `["127.0.0.1", "${KUNLUN_ORDER_HOST:-127.0.0.1}"]` | Permitted source IPs. An empty array permits all and logs a startup warning. Reports from unlisted sources are **not forwarded** but are acknowledged, so order will not replay them; original bytes go to dead letter with reason `peer_not_allowed`, plus a warning and counter. Cross-host deployments must include the order host IP |
| `queue_capacity` | Integer > 0 | `4096` | Queue capacity in records between the listener and processing worker |

### 6.3 `[reply_seq]` (K10)

| Key | Type | Default | Description |
|---|---|---|---|
| `system_addr` | `host:port` | `"127.0.0.1:7777"` | system `[system] bind`; must not be empty |
| `increment_max` | Integer 1..=281474976710655 | `1` | Maximum increment per allocation. 1 produces contiguous values; larger values choose each increment randomly from `1..=increment_max` |
| `refill_threshold_pct` | Decimal, 0 < value < 100 | `10.0` | Prefetch the next range when the remaining percentage falls below this value |
| `request_timeout_ms` | Integer (milliseconds) | `6000` | Timeout for one range request; minimum 1 |
| `retry_backoff_ms` | Integer (milliseconds) | `2000` | Retry interval after a failed request; minimum 1 |

### 6.4 `[dispatch_link]` (K6b)

| Key | Type | Default | Description |
|---|---|---|---|
| `addr` | `host:port` | `"127.0.0.1:9102"` | dispatch `[reply_ingress] bind`; must not be empty |
| `max_inflight` | Integer > 0 | `65536` | Maximum forwarded reports awaiting dispatch acknowledgment; when full, pause intake and apply backpressure to order |
| `ack_poll_interval_ms` | Integer (milliseconds) | `2` | Accepted but unused: K6a commits are driven by per-record K6b acknowledgment tickets (`AckTicket`) |
| `send_retry_backoff_ms` | Integer (milliseconds) | `200` | Resend interval while dispatch is unavailable; minimum 1 |

### 6.5 `[fix_log]`

Raw FIX persistence: `{dir}/{UTC YYYYMMDD}/reply-fix.log`.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether to persist raw FIX |
| `dir` | Optional path | Omitted | Root directory; inherits `[reply] logs_dir` when omitted |
| `channel_capacity` | Integer > 0 | `65536` | Writer-queue capacity in records; a full queue applies processing backpressure |
| `batch_max` | Integer > 0 | `1024` | Maximum records per write batch |
| `fsync_interval_ms` | Integer (milliseconds) | `1000` | fsync interval |
| `slow_fsync_warn_ms` | Integer (milliseconds) | `200` | Log a warning when one fsync exceeds this duration |

### 6.6 `[dead_letter]`

Invalid-report persistence: `{dir}/{UTC YYYYMMDD}/reply-deadletter.bin`.

| Key | Type | Default | Description |
|---|---|---|---|
| `dir` | Optional path | Omitted | Root directory; inherits `[reply] logs_dir` when omitted |
| `fsync` | Boolean | `true` | Whether to fsync after every record |

### 6.7 `[redundant_channel]`

See §1.7.3. reply reads `reply_intake` for K6a server acknowledgment batching, `reply_dispatch` for the K6b client, and `system` for the K10 client.

Template differences:

| Key | Default | Template |
|---|---|---|
| `defaults.reconnect_backoff_max_us` | `10000000` | `2000000` |
| `overrides.reply_dispatch.slot_count` | `2` | `1` |
| `overrides.reply_dispatch.seq_rebase_resend_sent_frames` | `false` | `true` (downstream deduplicates by tags 49, 56, and 34) |
| `overrides.system.slot_count` | `2` | `1` |

The template sets `ack_model` and `slot_count` under `overrides.reply_intake`, but neither affects reply; order's corresponding label controls the K6a connection count.

### 6.8 `[logging]` and `[shutdown]`

See §1.7.1 and §1.7.2.

### 6.9 `[position_link]` (K14)

Copies every report reply forwards to dispatch to kunlun-position over the channel labeled `reply_position` ([internal protocols §13](protocols/internal.md)). The copy never delays reply: it is bounded in time, skipped behind a circuit breaker while position does not answer, and not part of the K6a commit. Copies that are skipped or lost are read back by position from the FIX log (`[fix_log]` must stay enabled).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Send the copies; disabled, reply behaves exactly as without position |
| `addr` | `host:port` | `"127.0.0.1:9120"` | position `[intake] bind` |
| `send_deadline_ms` | Integer (milliseconds) ≥ 1 | `5` | Longest time one copy may take to be accepted by the channel |
| `breaker_failures` | Integer ≥ 1 | `3` | Consecutive failed or timed-out copies that open the breaker |
| `breaker_cooldown_ms` | Integer (milliseconds) ≥ 1 | `1000` | Time the breaker stays open before one copy probes position again |

Template channel override `[redundant_channel.overrides.reply_position]`: `ack_model = "cumulative"`, `slot_count = 1`, `outbox_high_water_bytes = 268435456`, `seq_rebase_resend_sent_frames = true`. With the link enabled, reply's `reply.metrics:` log line adds `pos.sent`, `pos.fail`, `pos.tmo`, `pos.skip`, `pos.brk.open`, `pos.brk.close`, `pos.acked`, and `pos.dropped`.

---

## 7. system (`system.toml`)

Sequence-range allocation (K7, K10), order-halt control, order heartbeat (K8), session schedules, and local child-service launcher (K9, K13), and the manager back end: users, funds, managers, accounts, fund banks with their ledger, and directory publications kept in memory and persisted through kunlun-data (K28, K12), the manager listener (K24), the daily directory (K25, K7, K26), the emergency suspension channel, the PnL link to kunlun-position (K27), a loopback administration interface, the trading App's update releases (K29), the trading calendar status from kunlun-quote (K31), the accounts' risk settings, and the funds' tasks (§7.9–§7.19). Every service section rejects unknown keys; `[shutdown]` is unsupported. The template matches the program defaults except `[launcher.data] restart`, the manager sections (`[store]`, `[store.emergency]`, `[manager]`, `[directory]`, `[position_query]`, `[quote_admin]`, `[admin_http]`), and `[client_update]`, which are off in the program and on in the template (`[client_update]` stays off in the `deploy/compose` template); `[tasks]` is off in the program and in both templates.

### 7.1 `[system]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:7777"` | Listener shared by K7 and K10; should bind only to loopback. It must not be empty, and bind failure terminates the service |
| `data_dir` | Path | `"./data/system"` | Range-allocation records under `{data_dir}/ranges/`; open or recovery failure terminates the service to prevent ID reuse |
| `max_clock_offset_ms` | Integer (milliseconds) | `500` | Log a warning when time-synchronization offset exceeds this value; checked only on Linux and never blocks startup |
| `schedule_check_interval_ms` | Integer (milliseconds) | `1000` | Session-schedule check interval; minimum 50 |

### 7.2 `[launcher]`

Local child-service launcher: starts data → position → account → dispatch → reply in order and probes each `probe_addr` with a TCP connection; shuts them down in reverse order (reply → dispatch → account → position → data), so data stops last and receives the final audit records and positions. system does not launch gateway or order.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | When `false`, launch no child services and leave process management external |
| `probe_timeout_ms` | Integer (milliseconds) | `15000` | Readiness-probe limit per child. Timeout logs a warning and continues to the next child |
| `probe_interval_ms` | Integer (milliseconds) | `200` | Probe retry interval; minimum 10 |
| `monitor_interval_ms` | Integer (milliseconds) | `1000` | Interval of the exit checks of the children (§7.3); minimum 10 |

### 7.3 `[launcher.data]`, `[launcher.position]`, `[launcher.account]`, `[launcher.dispatch]`, and `[launcher.reply]`

Empty or whitespace-only strings use the child service's default.

| Key | Type | Default (data / position / account / dispatch / reply) | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether to launch this child |
| `binary` | String | `"kunlun-data"` / `"kunlun-position"` / `"kunlun-account"` / `"kunlun-dispatch"` / `"kunlun-reply"` | Executable name or path. Values containing path separators are used directly; otherwise search directories in §1.4 order. If not found, log an error and skip it without terminating system |
| `config` | Path | `"configs/dev/data/data.toml"` / `"configs/dev/position/position.toml"` / `"configs/dev/account/account.toml"` / `"configs/dev/dispatch/dispatch.toml"` / `"configs/dev/reply/reply.toml"` | Configuration path passed through `--config`; unaffected by `KUNLUN_CONFIG_DIR` |
| `probe_addr` | `host:port` | `"127.0.0.1:9110"` / `"127.0.0.1:9120"` / `"127.0.0.1:9101"` / `"127.0.0.1:9102"` / `"127.0.0.1:4880"` | Readiness probe (K13 for data, K16 for position, K9 for the others); a successful TCP connection means ready. Maps respectively to data `[ingest] bind`, position `[intake] bind`, account `[account_link] bind`, dispatch `[reply_ingress] bind`, and reply `[intake] bind` |
| `restart` | `"never"` or `"on-failure"` | `"never"`; template `"on-failure"` for data | Whether an exited child is started again (rules below) |
| `restart_prevent_exit` | Integer array | `[0, 2, 6]` | Exit codes that are never restarted because they need an operator: `0` normal stop, `2` configuration error, `6` migration failed or schema mismatch (kunlun-data's codes) |
| `restart_initial_ms` | Integer (milliseconds) > 0 | `2000` | Wait before the first restart; each further restart waits twice as long |
| `restart_max_ms` | Integer (milliseconds) | `60000` | Longest wait before a restart; raised to `restart_initial_ms` when lower |
| `restart_burst` | Integer ≥ 1 | `5` | Failures allowed inside `restart_window_ms`; the next exit gives up |
| `restart_window_ms` | Integer (milliseconds) > 0 | `600000` | Window of the failure count |

The `restart_*` values are checked only for a child with `restart = "on-failure"`. Children inherit system's working directory, environment, stdout, and stderr. A monitor checks every child each `[launcher] monitor_interval_ms`. A child with `restart = "never"` is only logged when it exits unexpectedly (`system.launcher: child.exited.unexpectedly`). A child with `restart = "on-failure"` (kunlun-data in the templates) is started again with the same binary, `--config`, and environment:

- An exit code in `restart_prevent_exit` stays down (`child.restart.prevented`, logged as an error).
- Any other exit code, or a termination by a signal, is restarted after `restart_initial_ms`, then twice, four times as long, and so on up to `restart_max_ms` (`child.restart name=… attempt=… status=… next_ms=…`, an error). On Windows a crash, a panic (`101`), or `taskkill /F` (`1`) ends with a code that is none of 0, 2, and 6, so the child restarts as on Unix.
- After a restart the readiness probe runs again in the background (`child.respawned`, then `child.ready` or `child.probe.timeout`); a probe timeout counts as a failure, but a process that still runs is not restarted for it. A start that fails counts as an exit.
- With `restart_burst` failures inside `restart_window_ms`, the next exit gives up (`child.restart.gave_up`): the child stays down until an operator starts it. Failures older than the window no longer count, and a child that runs a whole window without a failure starts from zero, with the first wait again (`child.restart.reset`).
- kunlun-data's exits reach the store (§7.9) at once: writes answer E6100 `data_unavailable` until kunlun-data is back, and the manager-app shows the restarts (`store.mode` with `data_restarts` and `launcher_gave_up`). `/admin/launcher` (§7.15) shows each child's state, process ID, restarts inside the window, and last exit code; `/metrics` has `system_launcher_restarts_total{child}` and `system_launcher_gave_up{child}`.

With `[launcher] enabled = false`, systemd restarts kunlun-data; `kunlun-data.service` applies the same rule with `RestartPreventExitStatus=2 6` ([deployment](deployment.md)).

data binds its admin and K11 listeners before it connects to the database, so its probe succeeds while the database is still unreachable and the launcher never waits for the database. position binds its K14/K15 listener only after recovering its state (snapshot, WAL, FIX-log read-back), so account, dispatch, and reply start once it can take reports; a long recovery can exceed `probe_timeout_ms`, which only logs a warning. A data child that stops at startup (for example exit code 2 because `KUNLUN_DB_PASSWORD` is missing) is logged like any other child failure; account and dispatch still start, keep running, and only log throttled `[data_log]` warnings.

### 7.4 `[ranges.order_id]` and `[ranges.reply_seq]`

Inclusive sequence-range allocation bounds. Omitted keys use the corresponding type's defaults.

| Key | Type | Default | Description |
|---|---|---|---|
| `start` | Integer ≥ 1 | `1` | Global starting value |
| `end` | Integer ≥ `start` | `order_id`: `9223372036854775807`; `reply_seq`: `281474976710655` (u48 maximum) | Global ending value; `reply_seq` cannot exceed the u48 maximum |
| `block_size` | Integer ≥ 1 | `1000000` | Range size per allocation |

### 7.5 `[order_heartbeat]` (K8)

Send Start after connecting to order, then Alive every `interval_ms`. A Stop response halts order flow for all markets.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether heartbeat is enabled |
| `addr` | `host:port` | `"127.0.0.1:9999"`; template: `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9999"` | order `[order] bind`; must not be empty when enabled |
| `interval_ms` | Integer (milliseconds) | `25000` | Alive interval; must be greater than zero when enabled |
| `reconnect_backoff_ms` | Integer (milliseconds) | `2000` | Fixed reconnect interval after connection failure or disconnect |
| `connect_timeout_ms` | Integer (milliseconds) | `3000` | Per-connection timeout |
| `resume_on_alive` | Boolean | `true` | Whether Alive or Start clears a halt previously caused by Stop. order reports its current state on every heartbeat and continues sending Stop during a halt, so `true` resumes only after the halt clears at local market-day rollover and order returns Alive. With `false`, only a system restart clears an order-induced halt |

### 7.6 `[shutdown_grace]`

| Key | Type | Default | Description |
|---|---|---|---|
| `ready_timeout_ms` | Integer (milliseconds) | `5000` | Maximum wait for each subscriber to return ready after broadcasting stop_sending |
| `children_ms` | Integer (milliseconds) | `5000` | Shutdown wait for each child to exit before forced termination. Windows lacks an individual-child termination signal, so it terminates the child immediately. kunlun-data normally stops quickly, but with a stalled database its shutdown takes up to its `[shutdown] grace_ms` plus about 2 s (§1.7.2); a value below that terminates it before it spools what it holds, and its senders, already stopped, cannot resend |

### 7.7 `[markets.fx]` and `[markets.cna]` (Session Schedules)

system-specific structure, distinct from §1.7.4, rejecting unknown keys with every key optional. Pushes stop_sending outside trading sessions and resume_sending upon reentry; evaluates immediately at startup.

| Key | Type | Default | Description |
|---|---|---|---|
| `schedule_enabled` | Boolean | `true` | When `false`, do not evaluate this market's schedule |
| `timezone` | Optional IANA time-zone string | Omitted: FX `America/New_York`, A-shares `Asia/Shanghai` | Time zone; invalid values fail startup |
| `day_cutoff` | Optional `"HH:MM"` | Omitted: FX `17:00`, A-shares `00:00` | Rollover time affecting which weekday contains the trading day |
| `trading_weekdays` | Integer array (1..=7) | `[1, 2, 3, 4, 5, 6, 7]` | Trading weekdays; defaults to every day |
| `sessions` | Session array | `[]` | Trading sessions in the §1.7.4 format; empty means the entire trading day |

The all-week, all-day default is always open and triggers no pushes. To halt according to SSE/SZSE sessions:

```toml
[markets.cna]
trading_weekdays = [1, 2, 3, 4, 5]
sessions = [
  { start = "09:15", end = "09:25", kind = "opening_auction" },
  { start = "09:30", end = "11:30", kind = "continuous" },
  { start = "13:00", end = "14:57", kind = "continuous" },
  { start = "14:57", end = "15:00", kind = "closing_auction" },
]
```

Keep `timezone` and `day_cutoff` consistent with account and order `[markets.*]`.

Every `stop_sending` carries `causes`, the causes holding the market (`schedule` for this schedule, `order_stop` for a Stop from order), and system pushes again whenever the causes of a halted market change ([internal protocol §7.3](protocols/internal.md#73-control-channel)). A market whose schedule account's off-hours queue owns (§4.13) ignores the `schedule` cause, so session schedules here do not stop its queue or its release; they still log `account.ctrl: schedule.halt.ignored` at every close. Keep such a market open all day here (§8.1 row 40).

### 7.8 `[logging]` and `[redundant_channel]`

See §1.7. As a server, system reads only `ack_batch_size` and `ack_batch_interval_ms` under the `system` label. Template values for `ack_model` and `slot_count` have no system-side effect because the matching labels on account and reply determine K7 and K10 connection counts.

As a client, system reads `system_store` (K28 with its `system_*` reads, §7.9) and `position_admin` (K27, §7.14). Both always use one slot and cumulative acknowledgments, whatever the override says; their other keys (heartbeats, reconnect backoff) apply. The templates write both overrides with `ack_model = "cumulative"` and `slot_count = 1`. It also reads `quote_admin` (K31, §7.17): always cumulative acknowledgments, `slot_count` from the override (two by default and in the templates, since kunlun-quote runs on the order host; `0` is refused while `[quote_admin] enabled`).

### 7.9 `[store]` (System Store, K28 and K12)

kunlun-system keeps users, funds, managers, accounts, fund banks with their ledger, and directory publications in
memory and is their only writer; every change is one write set (all its rows in one transaction) sent over K28 to
kunlun-data, which holds the database `kunlun_system` (§12.13). kunlun-system has no database account. After every
(re)connection it `open`s kunlun-data's system store, which raises the writer epoch (a second kunlun-system makes the
first one's writes fail with 9201); at start it loads its state with K12 `system_state` pages and serves manager
logins only once the state is complete. A write is answered after kunlun-data committed it. Off in the program, on in
the template; `[manager]` and `[directory]` need it.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Run the store |
| `data_addr` | `host:port` | `"127.0.0.1:9110"` | kunlun-data `[ingest] bind`; this host must be in data's `[system_store] allowed_peers` |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time to wait for kunlun-data's answer. A write set without one is in doubt: it is resent with the same `write_set_uid` until kunlun-data answers `committed` or `duplicate`, and other writes meanwhile get E6100 `in_doubt` |
| `in_doubt_retry_ms` | Integer (milliseconds) > 0 | `2000` | Interval of those resends |
| `open_retry_ms` | Integer (milliseconds) > 0 | `1000` | Interval between `open` attempts while kunlun-data is unavailable or its system store is starting |
| `load_retry_ms` | Integer (milliseconds) > 0 | `5000` | Interval between load attempts while the complete state cannot be loaded; until then the store is degraded: manager logins and writes answer E6100 `degraded`, while ranges, halts, and the launcher work as usual |
| `status_poll_ms` | Integer (milliseconds) > 0 | `5000` | Interval of K28 `status` polls: kunlun-data's storage mode and storage check (a `mismatch` blocks the store, E9200) |
| `data_unavailable_alert_ms` | Integer (milliseconds) | `60000` | One error log (`system.store: data.unavailable.long`) after kunlun-data has been unavailable this long |
| `load_page_rows` | Integer 1..=5000 | `1000` | Rows per `system_state` page of the load |
| `retry_after_ms` | Integer (milliseconds) | `1000` | `retry_after_ms` of E6100 `data_unavailable` and `in_doubt` |
| `retry_after_starting_ms` | Integer (milliseconds) | `500` | `retry_after_ms` of E6100 `data_starting` |
| `idempotency_window_ms` | Integer (milliseconds) > 0 | `900000` | A write repeated with the same `request_id` by the same user within this window gets the first answer (`replayed: true`) instead of being applied again; the answers of the window are restored from the audit trail at start (one-time passwords excepted). Keep it above the manager-app's retry limit (`KUNLUN_MANAGER_RETRY_MAX_MS`, 10 minutes) |
| `reconcile_at` | `"HH:MM"` or `""` | `""`; template `"07:55"` | Local time (in `[directory] timezone`) of the daily business reconciliation: the bank and account balances, bank batches, and transaction states in memory are compared with the totals kunlun-data computes from the ledger tables (K12 `system_digest`); a difference blocks the store (E9200). It also runs after kunlun-data reports a finished replay of its buffer; a partial answer (remote primary unreadable) is skipped with a warning. Empty: no daily run |

- **Modes** (`store.status`, `/admin/store`, the manager-app's store page): `normal`; `in_doubt` (a write set without
  answer); `data_unavailable` (no K28 connection, or the launcher saw kunlun-data exit); `data_starting` (kunlun-data
  answers `not_ready`, or journaled emergency suspensions are being written); `degraded` (never loaded); `blocked`
  (9201 or 9202 from kunlun-data, a storage-check or reconciliation difference, a damaged emergency journal; writes
  answer E9200 until an admin's `store.unblock` reloads the state). Writes in the first four modes answer E6100 with
  the mode as `reason`; the manager-app retries them with the same `request_id`
  ([error codes](error-codes.md)).
- Reads (lists, banks, PnL) answer from memory or from kunlun-position and work while kunlun-data is down; `ledger.*`,
  `audit.list`, and `directory.history` read kunlun-data (K12) and answer E6100 then.
- Range allocation, order halts, the order heartbeat, and the launcher never depend on the store.

### 7.10 `[store.emergency]` (Emergency Suspension)

An admin may suspend an active account while kunlun-data is unavailable or starting, or a write set is in doubt:
`account.emergency_suspend` from the manager-app, or `kunlun-system emergency suspend` on this host (§7.15). The
suspension is appended to the journal and synced before anything is pushed or answered, published at once to dispatch
and account as an emergency publication (the newest publication with the account suspended, nothing else), and
written to kunlun-data as the first write set once it is back, before any other write; the journal is then archived.
While the store can write, the same operation is an ordinary suspension with a security publication. Off in the
program, on in the template; needs `[store] enabled` and `[directory] enabled`.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Serve the emergency channel; off, `account.emergency_suspend` answers E4004 `not_available` |
| `journal` | Path | `""` = `{[system] data_dir}/emergency.jsonl`; template `"./data/system/emergency.jsonl"` | The journal, relative to the working directory |
| `archive_keep_days` | Integer ≥ 1 | `30` | Days a written journal is kept next to it as `emergency-<UTC>.persisted.jsonl` |

- Each line is one JSON record with a CRC-32. The file is created with mode `0600` on Unix and **contains password
  hashes** (the `auth` view of every emergency publication): protect and back it up like `.env`
  ([deployment](deployment.md)). Never edit it by hand.
- A damaged last line (cut by a crash before its sync, so never pushed or answered) is dropped at start with a
  warning. A damaged line in the middle blocks the store (E9204) until an operator runs `kunlun-system emergency
  inspect` and `repair --drop <seq>`. A journal that cannot be written answers E9204 and nothing is pushed.
- A kunlun-system restarted before kunlun-data is back reads the journal first and serves its newest emergency
  publication to the consumers, so generations never go back.

### 7.11 `[manager]` (Manager Listener, K24)

The gateway relays manager-app connections here, each starting with its relay header (§2.11); a connection from a
loopback address may also speak the manager frames directly (`kunlun-cli manager --direct`, a manager-app whose
`connection.env` sets `KUNLUN_MANAGER_DIRECT_ADDR`, §15). Protocol: [client protocol](protocols/client-v1.md). Off in the program, on in the
template; needs `[store] enabled`.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Run the listener |
| `bind` | `host:port` | `"0.0.0.0:7778"` | Listener address; must not be empty when enabled |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template `["127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Addresses allowed to relay connections (the gateway hosts); a connection from another source is closed. A connection without the relay header must come from a loopback address |
| `max_connections` | Integer > 0 | `64` | Open connections at most |
| `handshake_timeout_ms` | Integer (milliseconds) > 0 | `10000` | Time for the relay header and the login frame (`0x02`); any other first frame is answered with `0x82` status `2205` and the connection closed |
| `idle_timeout_ms` | Integer (milliseconds) > 0 | `60000` | A connection without any frame (heartbeats `0x7F` included) for this long is closed |
| `max_failed_logins` | Integer > 0 | `5` | Failures of one username from one address lock that pair only (E2200 `locked`, even with the right password); the same username still logs in from other addresses |
| `lockout_ms` | Integer (milliseconds) > 0 | `900000` | How long a username stays locked for that address; also the longest wait of an address (`source_backoff_ms`) and how long a failure count without a new failure lasts. A password reset or change of the user lifts its locks and the waits of the addresses it failed from |
| `source_backoff_after` | Integer | `10` | Failures from one address, any usernames, after which it must wait before its next attempt is checked; 0 disables |
| `source_backoff_ms` | Integer (milliseconds) | `1000` | First wait, doubled per failure up to `lockout_ms`; must be above 0 while `source_backoff_after` is set |
| `resume_token_ttl_ms` | Integer (milliseconds) > 0 | `300000` | A session's resume token (single use) stays valid while its connection is open and this long after it closed, so the manager-app reconnects without the password |
| `max_inflight_per_session` | Integer > 0 | `16` | Requests of one connection handled at the same time |
| `password_hash_memory_kib` | Integer | `19456` | argon2id memory cost (KiB) of the hashes kunlun-system creates (manager and account passwords); verification reads the cost from each hash |
| `password_hash_iterations` | Integer > 0 | `2` | argon2id iterations of those hashes; together with the memory cost they must be valid argon2 parameters |

The source address of a relayed connection is the client address in the gateway's relay header; a direct connection's
is its loopback peer. A lock or a wait is checked before the password, so a locked or waiting address learns nothing
about it. The gateway also counts a relayed manager login refused for its credentials (`invalid_credentials`,
`locked`) as a failure of the client's address (§2.4 `ban_after_failures`), so repeated wrong passwords get the
address blocked at the gateway as well. Failure counts, locks, and resume tokens live in memory: a restart of
kunlun-system clears them, and the manager-apps sign in again with their passwords.

### 7.12 `[bootstrap]` (First Admin and `clients.toml` Import)

| Key | Type | Default | Description |
|---|---|---|---|
| `admin_username` | Username (3–32 of `A-Z a-z 0-9 . _ -`) | `"admin"` | Username of the first admin |
| `admin_password_hash` | argon2 PHC string | `""`; template `"${KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH:-}"` | Hash of the first admin's password from `kunlun-secret hash-password`; checked at start. Empty creates no admin |
| `import_clients` | Path | `""`; template `"configs/dev/clients.toml"` | `clients.toml` imported once, relative to the working directory; empty imports nothing |

- The admin is created once, when the loaded state holds no admin; later changes of the hash have no effect. Its
  password needs no change at the first sign-in (the passwords an admin sets for others do).
- The import runs when the loaded state holds no account: one fund per fund code (named after its code) and every
  account with its status, markets, name, password hash, and DMA settings, in write sets of at most 2,000 accounts with
  the audit operation `bootstrap.import_clients`. An import cut short continues at the next start. The accounts reach
  dispatch and account with the next publication.

### 7.13 `[directory]` (Daily Directory)

The daily publication of the accounts and the pending fund-bank transfers over the `[system] bind` listener, one
view per consumer: `auth` to dispatch (K25: status, password hash, DMA settings; §3.11), `trading` to account (K7:
status, markets, name, risk settings, tasks; §4.14), and `funding` to position (K26: pending allocations and recalls;
§13.15). Every publication has the next generation, is stored through kunlun-data before it is pushed (`0x06`), and
is acknowledged per view (`0x07`; position's acknowledgment carries its transfer results). No publication is made while
the store cannot write: the consumers keep their last-applied one, and a missed publish time is caught up once the
store is normal. Changes that must take effect at once (an account suspended or closed, a password reset, markets
narrowed) go out within a second as a security publication on top of the newest one; other changes wait for the next
full publication or an admin's `directory.publish`. Off in the program, on in the template; needs `[store] enabled`.
Protocol: [kunlun-system protocol](../services/system/PROTOCOL.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Make and serve publications; off, subscriptions are refused and `directory.*` answer E4004 `not_available` |
| `timezone` | IANA time zone | `"Asia/Shanghai"` | Zone of `publish_times`, `stock_transfer_cutoff`, and `[store] reconcile_at` |
| `publish_times` | `"HH:MM"` array | `["08:00"]` | Local publish times, every day; a publication within 60 s of its time is `scheduled`, a later one `catch_up` |
| `catchup_on_start` | Boolean | `true` | At start, publish once the store is normal when a time of the day passed without a publication |
| `shrink_guard_pct` | Integer 0..=100 | `20` | A full publication with more than this share fewer accounts than the newest one, or with none at all, needs an admin's confirmation (`directory.publish` with `confirm_shrink`, otherwise E4104); a scheduled one is retried every 60 s |
| `resend_unacked_ms` | Integer (milliseconds) > 0 | `30000` | Interval of the pushes to consumers that have not acknowledged the current publication |
| `stock_transfer_cutoff` | `"HH:MM"` | `"09:00"` | Local time after which a publication no longer carries share allocations and recalls (shares move only before the A-share market opens; they wait for the next publication before this time). Cash transfers go with every full publication |

`/admin/directory` (§7.15) and the manager-app's publication page show the newest publication, the changes waiting
for the next one, the next publish time, and each consumer's last acknowledgment.

### 7.14 `[position_query]` (PnL Link, K27)

The link to kunlun-position for `pnl.fund`, `pnl.accounts`, `pnl.account_detail`, `pnl.fund_board`, the check of the
derived cash of `pnl.fund_days` and `pnl.account_days`, the holdings check of `account.close`, the risk baselines (§7.18), and the day-open figures of the tasks' evaluation and of `task.get`
(§7.19) (label `position_admin`). Every query carries the funds the asking session may see, and
kunlun-position computes rows inside them only. The link opens with the manager listener. Off in the program (then
`pnl.*` answer E4004 `not_available`, except `pnl.fund_days` and `pnl.account_days`, which read kunlun-data and leave
the derived cash of their days `null`, and `account.close` checks the ledger only), on in the template.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Run the link |
| `addr` | `host:port` | `"127.0.0.1:9120"` | kunlun-position `[intake] bind` (K27 shares the K14 listener); must not be empty when enabled |
| `timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time to wait for an answer; without one the request fails with E6102 (`no_answer`) |
| `retry_after_ms` | Integer (milliseconds) | `1000` | `retry_after_ms` of E6102 |

While kunlun-position is unreachable, `pnl.*` and `account.close` answer E6102 (retriable) and nothing is written;
`/ready` shows `position_query.up`.

### 7.15 `[admin_http]` (Administration Interface)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Run the interface |
| `bind` | `host:port` | `"127.0.0.1:7779"` | Listener; keep it on loopback, because the emergency endpoints act without a sign-in. Must not be empty when enabled; a bind failure stops kunlun-system at start |

| Method | Path | Description |
|---|---|---|
| GET | `/health` | 200 while the process runs |
| GET | `/ready` | 200 once kunlun-system started (ranges, halts, and the launcher never depend on kunlun-data); the body reports `store` (mode, since, reason, epoch, head, write set in doubt, kunlun-data's mode), `manager` (address, sessions), `position_query` (address, link up), `quote_admin` (address, `connected`), and `client_update` (address, newest release per platform), which do not affect readiness |
| GET | `/metrics` | Prometheus text without prefix: `system_store_*`, `system_manager_*`, `system_directory_*`, `system_launcher_*`, `system_ledger_reconciliations_total`, `system_position_queries_total`, `system_quote_admin_queries_total`, `system_client_update_*`, `system_risk_*` (§7.18), `system_task_*` and `system_tasks_open` (§7.19), `system_announcement*` (§7.20) |
| GET | `/admin/store` | The store as `store.status` answers it: mode, head, epoch, write set in doubt, kunlun-data's last `status`, the launcher's children, pending emergency records |
| GET | `/admin/directory` | The directory as `directory.status` answers it |
| GET | `/admin/launcher` | Every child of the launcher: name, state, process ID, restarts in the window, burst, last exit code and time, next restart |
| GET | `/admin/emergency/status` | The journal, whether it is damaged, and the suspensions waiting for kunlun-data |
| GET | `/admin/emergency/inspect` | Every journal line with its check |
| POST | `/admin/emergency/suspend` | `{"full_account", "reason", "operator"?, "request_id"?}`: an emergency suspension audited as role `admin`, user `host:<operator>` |
| POST | `/admin/emergency/repair` | `{"drop": <seq>}`: drops a damaged journal line |
| GET | `/admin/client-update` | The release catalog (§7.16): per platform the offered versions and the newest, skipped version directories with their reasons, ignored names; the root's state, the last scan, the settings. 404 while `[client_update]` is off |
| POST | `/admin/client-update/rescan` | Scans the release root at once; answers like `GET /admin/client-update` |
| GET | `/admin/tasks` | The tasks (§7.19): the schedule (time zone, `evaluate_at`, the clock, today, the next evaluation), the day's groups waiting for a retry, the newest run, the last day given up, the open tasks. 404 while `[tasks]` is off |
| POST | `/admin/tasks/evaluate` | Evaluates a day now (`?day=YYYY-MM-DD`; today by the tasks' clock when absent; a later day is refused with 400): only the assignments that day has not judged, so a repeat writes nothing; answers the run's report. 404 while `[tasks]` is off |
| POST, GET | `/admin/announcements`, `/admin/announcements/{id}`, `/admin/announcements/{id}/end`, `/admin/announcements/catalog` | System announcements (§7.20): create, list (`?all=1` also the ended and expired ones), show, end early, the codes. A caller not on a loopback address gets 403; 404 (E4004) while `[announcements]` is off |

`kunlun-system emergency suspend <full_account> --reason <text> [--operator <name>] [--request-id <id>]`,
`kunlun-system emergency status|inspect`, and `kunlun-system emergency repair --drop <seq>` (each with
`[--admin <addr>]`, default `127.0.0.1:7779`) call these endpoints on the same host and print their JSON; exit code `0`
on HTTP 200, `1` when refused, `2` on usage or connection errors. `kunlun-system announce send|list|show|end|catalog`
does the same for the announcements (§7.20). Endpoint details:
[kunlun-system protocol](../services/system/PROTOCOL.md).

### 7.16 `[client_update]` (Client-Update Listener, K29)

The gateway relays the trading App's update connections here, each starting with its relay header (§2.12); a
connection from a loopback address may also speak the update frames directly. The listener offers the version
directories under `root` and streams the files of their manifests; it needs neither `[store]` nor kunlun-data.
Protocol, directory layout and catalog rules: [update protocol](protocols/update-v1.md). Off in the program, on in
the template (`configs/dev`), off in the `deploy/compose` template.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Run the listener; a bind failure stops kunlun-system at start |
| `bind` | `host:port` | `"0.0.0.0:7780"` | Listener address; must not be empty when enabled |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template `["127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Addresses allowed to relay connections (the gateway hosts); a connection from another source is closed. A connection without the relay header must come from a loopback address |
| `root` | Path | `"./updates/trading-app"` | Release root, `<root>/<platform>/<MAJOR.MINOR.PATCH>/`, relative to the working directory (§1.4). A missing root is not an error: nothing is offered (a warning is logged) until it exists; a root that cannot be read answers hellos with 6000 |
| `platforms` | String array | `["windows", "macos"]` | Platform directories served, each `[a-z0-9-]{1,32}`, no duplicates, at least one |
| `max_connections` | Integer > 0 | `32` | Open connections at most |
| `max_downloads` | Integer > 0 | `4` | Files streamed at the same time over all connections; a `file` request beyond it is answered 6001 `downloads_busy` with `retry_after_ms` 5000 |
| `max_bytes_per_sec` | Integer | `4194304` (4 MiB/s) | Bytes per second one connection streams; `0` is unlimited. Keeps the Middle Office host's uplink free for trading |
| `handshake_timeout_ms` | Integer (milliseconds) > 0 | `10000` | Time for the relay header and the hello (`0x03`); any other first frame is answered with `0x83` status `4004` and the connection closed |
| `idle_timeout_ms` | Integer (milliseconds) > 0 | `60000` | A connection without a request or heartbeat for this long is closed, unless a file is streaming to it |
| `rescan_ms` | Integer (milliseconds) | `10000` | A hello rescans the root when the last scan is older than this; `0` rescans on every hello. `POST /admin/client-update/rescan` rescans at once |
| `require_signature` | Boolean | `true` | Refuse version directories without `update-manifest.json.minisig`. kunlun-system holds no public key: it requires the signature to be present and to name the release (app, version, platform); the App verifies it |

- Checking a version hashes every listed file; the result is cached per version directory and reused while the
  size and modification time of its manifest, signature and files stay the same.
- Logs: `system.update: listen …` at start, `system.update: hello …` per hello, `system.update: file.done …` per
  file, `system.update: catalog.skip dir=… reason=…` once per newly skipped directory, `system.update:
  catalog.offered …` when the offered versions change, `system.update: catalog.root.missing …` once.
- Counters (`/metrics`): `system_client_update_connections_total{result}` (`accepted`, `rejected`),
  `system_client_update_hellos_total{result}` (`ok`, `invalid`, `unavailable`),
  `system_client_update_downloads_total{platform,result}` (`ok`, `aborted`, `busy`, `invalid`, `error`; a platform
  that is not configured counts as `other`), `system_client_update_bytes_total`, gauges
  `system_client_update_active_downloads` and `system_client_update_connections`.

### 7.17 `[quote_admin]` (Trading Calendar and Fetch Status, K31)

The link to kunlun-quote for `calendar.status`, the read-only status of its A-share trading calendar on the
manager-app's trading calendar page, and `quote.fetch_status`, how it fetches the A-share bars, on the quote
subscriptions page (label `quote_admin`,
[internal protocols §23](protocols/internal.md#23-k31-system--quote-trading-calendar-and-fetch-status)). Every user
may call `calendar.status`, only admins `quote.fetch_status`; nothing is cached, written, or audited. The link opens
with the manager listener and connects in the background. Off in the program (then both answer E4004
`not_available`), on in both templates.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `true` | Run the link |
| `addr` | `host:port` | `"127.0.0.1:9130"`; template `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"`, `deploy/compose` `"203.0.113.30:9130"` | kunlun-quote `[listener] bind` (K31 shares it with K18, K19, K22, and K30); must not be empty when enabled |
| `timeout_ms` | Integer (milliseconds) > 0 | `3000` | Time to wait for an answer; without one the request fails with E6103 (`no_answer`) |
| `retry_after_ms` | Integer (milliseconds) | `2000` | `retry_after_ms` of E6103 |

```toml
[quote_admin]
enabled = true
addr = "${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"
timeout_ms = 3000
retry_after_ms = 2000

[redundant_channel.overrides.quote_admin]
ack_model = "cumulative"
slot_count = 2
```

- kunlun-quote must answer admin queries (`[admin_query] enabled = true` with `system` in `clients`, §14.16, and
  `[calendar] enabled = true` for `calendar.status`) and admit this host (`[listener] allowed_peers`). Deploy
  kunlun-quote first: one without admin queries answers E6103 `unsupported`, one without the fetch status answers
  `quote.fetch_status` with E4004 `not_available`.
- While kunlun-quote does not answer, both operations fail with E6103 (`not_connected`, `no_answer`,
  `unsupported`, `bad_answer`; retriable, [error codes §10.2](error-codes.md#102-manager-codes)) and nothing else
  changes: the trading calendar and the bar fetching of kunlun-quote, order, and account never depend on K31.
- `/ready` shows `quote_admin` (`addr`, `connected`) without it deciding readiness; counter
  `system_quote_admin_queries_total{result}` (`ok`, `not_connected`, `no_answer`, `unsupported`, `not_available`,
  `bad_answer`). Logs: `system.quote: link.start addr=… slots=… timeout.ms=…` at start, `system.quote: query.failed
  kind=calendar_status|fetch_status request_id=… reason=… err="…"` per failure; the boot line has
  `quote_admin=<addr>|disabled`.

### 7.18 `[risk]` and `[risk.estimate.fx]` (Account Risk Control)

kunlun-system's part of the account risk control ([architecture §4.12](architecture.md#412-risk-control-kunlun-account-libskunlun-risk)):
the `risk.*` operations of the manager-app (the settings, stored in `risk_setting_event` and `sys_account.risk`), the
daily baseline the account service asks for over K7 (`risk_baseline`, [internal protocols
§7.5](protocols/internal.md#75-risk-baseline-0x01-risk_baseline)), the `risk` publications of the `trading` view, and
the intraday funding adjustments. The section has no switch and may be left out (every key has its default). It
works with `[store] enabled`; writes and the baseline also need `[directory] enabled` (writes answer E4004
`not_available` otherwise), and the baseline and the use estimates need `[position_query] enabled` (a baseline request
is refused otherwise, and `used_est` and `qty_now` are `null`). Protocol: [kunlun-system
protocol §14](../services/system/PROTOCOL.md#14-risk-control-k7-risk_baseline-risk-publications).

| Key | Type | Default | Description |
|---|---|---|---|
| `baseline_ack_timeout_ms` | Integer (milliseconds) > 0 | `30000` | A request for a new risk day waits this long for kunlun-position to acknowledge the `funding` view of the day's publication, then answers `not_ready` |
| `baseline_retry_after_ms` | Integer (milliseconds) > 0 | `5000` | `retry_after_ms` of a `not_ready` or `unavailable` answer |
| `baseline_write_rows` | Integer 1–5000 | `1000` | Accounts per write set of a baseline (a day's baseline is one write set up to this many accounts) |
| `publish_merge_ms` | Integer (milliseconds) > 0 | `1000` | Risk changes within this window go out in one `risk` publication |
| `funding_check_ms` | Integer (milliseconds) > 0 | `30000` | Interval of the check of intraday funding adjustments; transfers answered by kunlun-position start one at once |

`[risk.estimate.fx]`: kunlun-system's copy of the FX margin rate, used for the manager-app's estimated use of a
limit (`used_est`, 已用（估）); the account service's `[risk.markets.fx]` (§4.16) is
the one its checks use, so keep them equal.

| Key | Type | Default | Description |
|---|---|---|---|
| `margin_bp` | Integer 1–10000 | `500` | Margin in basis points of the notional |
| `margin_overrides` | Table of pair = Integer 1–10000 | `{}` | Margin per currency pair (six capital letters), `[risk.estimate.fx.margin_overrides]` |

```toml
[risk]
baseline_ack_timeout_ms = 30000
baseline_retry_after_ms = 5000
baseline_write_rows = 1000
publish_merge_ms = 1000
funding_check_ms = 30000

[risk.estimate.fx]
margin_bp = 500
[risk.estimate.fx.margin_overrides]
# USDJPY = 300
```

- **Schema**: the tables `risk_setting_event` (one row per change of a limit or a symbol, kept for good) and
  `risk_baseline` (one row per risk day and account: the position service's cash and position rows as read) belong to
  `kunlun_system` (migration `0002_risk`); kunlun-data must carry the schema version kunlun-system expects (§8.1 row 66).
- **Risk day**: the Asia/Shanghai date of the newest `scheduled` or `catch_up` publication; settings are written for it
  and carried into every later day (stamped with it, same version) until they are changed or reset; the funding
  adjustments of a day are not carried.
- **Counters** (`/metrics`): `system_risk_baselines_total{result}` (`stored`, `built`, `extended`, `not_ready`,
  `unavailable`, `refused`), `system_risk_funding_adjustments_total{result}` (`written`, `failed`), and
  `system_directory_publications_total{result="risk"}`. Logs: `system.risk: baseline.built|baseline.stored|
  baseline.extended|baseline.not_ready|baseline.unavailable|baseline.refused …`, `system.risk:
  funding_adj.written|funding_adj.failed …`.

### 7.19 `[tasks]` (Tasks of the Funds)

Tasks (任务, [architecture §4.13](architecture.md#413-tasks-kunlun-system)): what a manager asks some accounts of one
fund to reach in one symbol by a deadline (a quantity, a market value, an average cost), written with the `task.*`
operations of the manager-app ([client-v1 §11.5](protocols/client-v1.md#115-operations)), judged every day from the
positions at the open read from kunlun-position (K27), and carried to the account service in the `tasks` of the
`trading` view, where the trading App reads them (query kind 11, Notification kind 7;
[client-v1 §7.11](protocols/client-v1.md#711-tasks)). Off in the program and in both templates. **Off**, every
`task.*` operation answers E4004 `not_available`, nothing is evaluated, and no publication carries `tasks`; the
tables keep their rows. Closing an account or a fund still removes its assignments (a revision `op = system`), on or
off. **On**, `[store]`, `[directory]`, and `[position_query]` must be enabled (exit code 2 otherwise), and **every
account service must already run a release that knows the `tasks` of the `trading` view**: an earlier one cannot
match the digest of a view that carries tasks and keeps its last publication (§8.1 row 68;
[deployment §2.12](deployment.md#212-tasks-kunlun-system)). Unknown keys are refused. Protocol: [kunlun-system
protocol §15](../services/system/PROTOCOL.md#15-tasks).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false` | Serve the tasks: the `task.*` operations, the daily evaluation, and the `tasks` of the `trading` view |
| `evaluate_at` | `"HH:MM"` | `"08:00"` | Local time of the daily evaluation in `[directory] timezone`, every day (weekends and holidays included) |
| `catchup_on_start` | Boolean | `true` | At start, evaluate the day at once when its evaluation time has passed (only the assignments the day has not judged yet); `false` skips that day (`system.tasks: eval.skipped`) |
| `retry_ms` | Integer (milliseconds) > 0 | `60000` | Interval of the retries of the groups an evaluation could not read or write, until they succeed or the day ends; a group still not done at the day's end is given up (`system.tasks: eval.gave_up`) |
| `publish_merge_ms` | Integer (milliseconds) > 0 | `1000` | Task changes within this window go out in one `task` publication (the `trading` view alone) |
| `max_open_per_fund` | Integer > 0 | `500` | Most open tasks of one fund; one more is refused with E4106 `too_many` |
| `max_accounts_per_task` | Integer 1–64 | `64` | Most accounts of one task; more are refused with E4106 `too_many` |
| `max_per_account_view` | Integer > 0 | `50` | Most tasks of one account in its `trading` entry: open assignments first, then by deadline and task; the rest is left out (`system.tasks: view.truncated`) |
| `show_closed_days` | Integer (days) | `7` | Days an achieved or missed assignment stays in its account's `trading` entry after it ended (0: left out once final) |
| `keep_closed_days` | Integer (days) | `90` | Days a closed or removed task stays in `task.list` (any filter), and keeps its newest revision's details (operation, changed fields, previous goals) across a restart, read back from `task_revision`; `task.get` and `task.history` answer for older tasks too |
| `markets` | Array of `"cna"`, `"fx"` | `["cna"]` | Markets tasks may be created in, at least one, each once; another market is refused with E4106 `market_not_allowed` |

```toml
[tasks]
enabled = false
evaluate_at = "08:00"
catchup_on_start = true
retry_ms = 60000
publish_merge_ms = 1000
max_open_per_fund = 500
max_accounts_per_task = 64
max_per_account_view = 50
show_closed_days = 7
keep_closed_days = 90
markets = ["cna"]
```

- **Evaluation.** At `evaluate_at` of day E (the tasks' clock), every assignment that is not removed, still in
  progress, not judged on E, and whose `judged_from` is before E is judged against the goals and the deadline of its
  revision, from the figures at E's open: quantity `q_open`, market value `q_open × prev_close`, average cost
  `carry_cost ÷ carry_qty` of the cash-class `symbol` row (none: flat). Every goal met: `achieved`; otherwise E after
  the deadline: `missed`; otherwise still `in_progress`. The assignments are read in groups of (fund, market, symbol),
  one K27 query each, at most 16 at once, each within `[position_query] timeout_ms` + 1 s; a group fails alone and is
  tried again after `retry_ms`. Each group is written in write sets of up to 200 assignments (`task_eval` rows, the
  `task_account` rows, the `task` row of a task whose assignments are all final, an `audit_log` row `task.evaluate`).
  A run that starts more than 60 s after the evaluation time marks its rows `late`; `run_id` is `<YYYY-MM-DD>#<n>`.
  A run repeated (a restart, `POST /admin/tasks/evaluate`) judges only what the day has not; a day kunlun-system was
  down for all day is not judged afterwards (the figures of its open are gone).
- **Clock.** The tasks read the time through their own clock: the system clock, or with
  `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` (§1.5) a file for tests. It decides the evaluation day and time and every "today"
  of the operations; the times the rows record stay real.
- **Last trading day.** For A-shares a task shows the deadline, or the last weekday before it that is not a holiday
  of kunlun-quote's trading calendar (`calendar.status` over K31, read every hour while `[quote_admin]` is enabled;
  weekends only otherwise). FX tasks have none.
- **Schema.** The tables `task` and `task_account` (one row per task and per assignment, written whole), `task_revision`
  (one row per write: the full content after it, kept for good), and `task_eval` (one row per assignment and
  evaluation day, kept for good) come with `kunlun_system` schema version 3 (migration `0003_task`); kunlun-data must
  carry it (§8.1 row 66). `task` and `task_account` are loaded at start; the history is read through K12
  (`system_task_revisions`, `system_task_evals`).
- **Administration** (§7.15): `GET /admin/tasks` and `POST /admin/tasks/evaluate[?day=YYYY-MM-DD]`.
- **Metrics** (`/metrics`): counters `system_task_eval_runs_total{result}` (`ok`, `partial`, `failed`, `abandoned`),
  `system_task_eval_groups_total{result}` (`ok`, `failed`), `system_task_revisions_total{op}` (`create`, `update`,
  `remove`, `system`), and `system_directory_publications_total{result="task"}`; gauges `system_tasks_open`,
  `system_task_assignments{status}`, `system_task_eval_last_day` (`YYYYMMDD` of the newest run),
  `system_task_eval_last_ms`, `system_task_eval_failed_groups`. Logs: `system.tasks: start|eval.run|
  eval.group.failed|eval.gave_up|eval.skipped|view.truncated|stop …`, and `system.admin: tasks.evaluate day=…` for an
  evaluation asked through the administration interface.

### 7.20 `[announcements]` (System Announcements)

System announcements (系统公告): texts for every trading session (dispatch sends them as `Notification` kind 8) and
every manager-app session (`announcement` events, `announcement.list`), created and ended only on this host with
`kunlun-system announce …` through the administration interface (§7.15), which must be enabled on a loopback `bind`;
a caller not on a loopback address is refused. They are kept in a local journal (not in kunlun-data), pushed to
dispatch on its directory connection (K25, dispatch §3.12), and use `[directory] timezone` for their times also while
the directory is off. Disabled, the endpoints answer 404 (E4004), dispatch's subscription is refused, and
`announcement.list` answers E4004. Protocol: [kunlun-system protocol §16](../services/system/PROTOCOL.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `true` | Serve announcements; needs `[admin_http] enabled` with a loopback `bind` (an IP address such as `127.0.0.1:7779`, not a name), and a valid `[directory] timezone` |
| `journal` | Path | `""` (= `{[system] data_dir}/announcements.jsonl`); templates `"./data/system/announcements.jsonl"` | The journal, relative to the working directory; mode 0600 on Unix. A damaged line before its last one makes announcements unavailable (E9204 `journal`, `/ready` `announcements.state = "journal_corrupt"`) until the file is moved away and kunlun-system restarted; the rest of the service runs on |
| `max_active` | Integer 1–100 | `20` | Most announcements scheduled or active at once; one more is refused (E4005 `too_many_active`) |
| `max_per_hour` | Integer 1–600 | `30` | Most creations within an hour (E6001 `rate_limited`) |
| `max_flash_per_sec` | Integer 1–10 | `1` | Most instant creations within a second (E6001 `rate_limited`) |
| `keep_days` | Integer 1–366 | `30` | Days an ended or expired announcement stays in the journal, the lists and `announcement.list`; older ones are compacted away at start |
| `max_text_chars` | Integer 1–1000 | `300` | Most characters of the text of one language |
| `max_text_lines` | Integer 1–10 | `3` | Most lines of the text of one language |
| `default_audience` | `"clients"`, `"managers"`, `"all"` | `"all"` | Audience of a request that names none |
| `ack_wait_ms` | Integer (milliseconds) 0–10000 | `3000` | Longest wait of a request for dispatch's acknowledgment (`--wait` is capped at it), and the interval of the repushes of an unacknowledged set (at most three) |

- **Command line**: `kunlun-system announce send --code <slug|number> [--param k=v]… [--text-zh …] [--text-en …]
  [--severity …] [--audience …] [--minutes <n> | --until <RFC3339>] [--start <RFC3339|HH:MM>] [--daily HH:MM …]
  [--until-restart] [--operator …] [--request-id …] [--wait <s>]`, `announce list [--all]`, `announce show <id>`,
  `announce end <id> | --code <slug> | --category <category>`, `announce catalog` (each with `[--admin <addr>]`,
  default `127.0.0.1:7779`). Exit codes: `0` done, `1` refused (also a kunlun-system without the endpoints), `2` usage
  or connection error, `3` created but no dispatch acknowledged it within `--wait`.
- **Metrics** (`/metrics`): counters `system_announcements_total{result}` (`created`, `ended`, `restart_ended`,
  `replayed`, `refused`, `failed`) and `system_announcement_pushes_total{kind,result}` (`set`, `flash`; `sent`,
  `failed`, `repushed`, `acked`); gauges `system_announcements_active`, `system_announcement_subscribers`,
  `system_announcements_available`. `/ready` shows `announcements` (state, `boot`, `set_rev`, counts, subscribers).
  Logs: `system.announce: …` (creations and ends at `warn`).

---

## 8. Cross-Service Consistency

### 8.1 Checklist

"Matches" means the configured client address must reach the listener. When a listener binds `0.0.0.0`, the client must use the host's reachable IP. "Contains" means the client host IP must appear in the list.

| # | Link | Client/setting | Relationship | Listener/setting | Notes |
|---|---|---|---|---|---|
| 1 | K2 | gateway `[dispatch] addr` | Matches | dispatch `[relay] bind` | |
| 2 | K2 | gateway host IP | Contained in | dispatch `[relay] allowed_peers` | Empty array rejects all |
| 3 | K4 | dispatch `[account_link] addr` | Matches | account `[account_link] bind` | |
| 4 | K4 | dispatch host IP | Contained in | account `[account_link] allowed_peers` | Empty array permits all |
| 5 | K5 | account `routes.toml` `[[endpoint]] addr` | Matches | order `[order] bind` | |
| 6 | K6a | order `[report] reply_addr` | Matches | reply `[intake] bind` | |
| 7 | K6a | order host IP | Contained in | reply `[intake] allowed_peers` | Reports from unlisted hosts are acknowledged but not forwarded; original bytes go to dead letter with `peer_not_allowed` |
| 8 | K6b | reply `[dispatch_link] addr` | Matches | dispatch `[reply_ingress] bind` | |
| 9 | K6b | reply host IP | Contained in | dispatch `[reply_ingress] allowed_peers` | Empty array disables checks |
| 10 | K7 | account `[system] addr` | Matches | system `[system] bind` | |
| 11 | K10 | reply `[reply_seq] system_addr` | Matches | system `[system] bind` | |
| 12 | K8 | system `[order_heartbeat] addr` | Matches | order `[order] bind` | Shares the K5 port |
| 13 | K9 | system `[launcher.account] probe_addr` | Matches | account `[account_link] bind` | |
| 14 | K9 | system `[launcher.dispatch] probe_addr` | Matches | dispatch `[reply_ingress] bind` | |
| 15 | K9 | system `[launcher.reply] probe_addr` | Matches | reply `[intake] bind` | |
| 16 | K11 | account `[data_log] addr` | Matches | data `[ingest] bind` | |
| 17 | K11 | dispatch `[data_log] addr` | Matches | data `[ingest] bind` | |
| 18 | K11 | Sender host IP | Contained in | data `[ingest] allowed_peers` | Empty array permits all; payloads from unlisted sources are acknowledged and go to the dead-letter file with `peer_not_allowed` |
| 19 | K13 | system `[launcher.data] probe_addr` | Matches | data `[ingest] bind` | |
| 19a | K14 | reply `[position_link] addr` | Matches | position `[intake] bind` | |
| 19b | K15 | dispatch `[position_link] addr` | Matches | position `[intake] bind` | |
| 19c | K14/K15 | reply and dispatch host IP | Contained in | position `[intake] allowed_peers` | Copies from unlisted sources are dead-lettered (`peer_not_allowed`), queries refused |
| 19d | K16 | system `[launcher.position] probe_addr` | Matches | position `[intake] bind` | |
| 19e | K17 | position `[data_export] addr` | Matches | data `[ingest] bind` | |
| 19f | K23 | position `[bars] data_addr` (empty: its `[data_export] addr`) | Matches | data `[ingest] bind` | position's host IP must be in data `[ingest] allowed_peers` (the templates list `127.0.0.1`) |
| 19f | — | position `[reconcile] fix_log_dir` | Same directory | reply `[fix_log] dir` (default `[reply] logs_dir`) | Same host; relative paths need the same working directory |
| 19g | — | position `[markets.*] timezone`, `day_cutoff` | Same values | account and order `[markets.*]` | ExecIDs carry order's trading date |
| 20 | — | system `[launcher.*] config` | Points to | Actual child-service configuration | Defaults point to `configs/dev/` |
| 21 | — | `clients.toml` read by dispatch | Same file | account `[account] clients` | dispatch resolves from the working directory or `KUNLUN_CONFIG_DIR`; account resolves from its configuration directory, so changing configuration roots can easily cause divergence |
| 22 | — | account `[markets.*]` | Same values | order `[markets.*]` | Especially `timezone` and `day_cutoff` |
| 23 | — | system `[markets.*] timezone`, `day_cutoff` | Same values | account and order `[markets.*]` | |
| 24 | — | order `[report] sender_comp_id_fx`, `sender_comp_id_cna` | Recommended values | `KUNLUN-FX`, `KUNLUN-CNA` | Downstream resolves market from Tag 49 |
| 25 | — | account `[clordid] key` (`KUNLUN_CLORDID_KEY`) | Same value | Every account instance serving the same accounts | Unchanged within a trading day (§4.12) |
| 26 | K4 | dispatch build | Same release | account build | Both send `LINK_PROTOCOL_VERSION`; a mismatch keeps the K4 link not ready and orders get `6003` |
| 27 | K18 | position `[quote] addr` | Matches | quote `[listener] bind` | |
| 28 | K19 | order `[quote_link] addr` | Matches | quote `[listener] bind` | Same host (loopback) |
| 29 | K22 | gateway `[market] quote_addr` | Matches | quote `[listener] bind` | |
| 30 | K18, K19, K22, K30, K31 | position, order, gateway, account, and system host IPs | Contained in | quote `[listener] allowed_peers` | Empty array permits all; requests from other sources get error replies (K31: `calendar.status` answers E6103 `unsupported`) |
| 31 | K18, K19, K22, K30 | position `[quote] subscriber`, order `[quote_link] subscriber`, gateway `[market] subscriber`, account `[calendar] subscriber` | Listed in | quote `[registry.subscribers]` | An unlisted name is refused as a whole (`2207`); `account` needs `max_symbols = 1` (it subscribes no symbol; 0 is not accepted) |
| 32 | K23 | gateway `[bars] data_addr` | Matches | data `[ingest] bind` | |
| 33 | K23 | gateway host IP | Contained in | data `[ingest] allowed_peers` | Empty array permits all; queries from other sources get an error reply |
| 34 | — | data `[bars] database`, `migrations_table` (`mysql_cross_db`) | Same names | quote `[database] name`, `migrations_table` | One MySQL instance; data's account needs `SELECT` on quote's database |
| 35 | — | data `[bars] sqlite_path` (`sqlite_file`) | Same file | quote `[database] sqlite_path` | Same host only; relative paths need the same working directory |
| 36 | — | data `[bars] required_schema_version` | At most | quote's schema version (`4`) | Otherwise bar pages are `unavailable` |
| 37 | — | order `[engine.cna.quote_bar] holidays_file` | Same contents | quote `[markets.cna] holidays_file` | The templates point at the same file. With the trading calendar it is the fallback for the years the calendar does not cover (§11) |
| 38 | — | quote `[markets.cna] timezone`, `day_cutoff`, `trading_weekdays`, `sessions` | Same values | order, position, and account `[markets.cna]` | Bar ends, session-close notices, and order expiry depend on them |
| 39 | — | `slot_count` of `position_quote` (K18), `gateway_quote` (K22), and `gateway_data` (K23) between hosts | Two slots | | `position_quote` and `gateway_data` templates use 2; set `gateway_quote` to 2 when quote is on another host |
| 40 | — | account `[offhours_queue.markets.<market>]` enabled | Requires | system `[markets.<market>]` open all day (`trading_weekdays = [1..7]`, `sessions = []`, as the templates) | account keeps the session schedule of a queue market itself and ignores system's `schedule` halts of it (`account.ctrl: schedule.halt.ignored` at every close); only operational halts (`order_stop` and others) refuse its new orders and hold its release. A system without `causes` in `stop_sending` gets its schedule halts counted as scheduled only on the push that names `reason = "schedule"`; its `state_sync` after a reconnect counts as operational and would hold the release (for example during the 09:25–09:30 gap of the A-share sessions at 09:29) |
| 41 | — | account queue release (`open - release_lead_s`) and `until` | Within | order `[engine.<market>.quote_bar] entry_window`, with `[engine.<market>] session_check = false` | Templates: release 09:29 and `until` 14:55 inside `entry_window = ["09:15", "14:55"]`; otherwise order rejects released orders with `5009` |
| 42 | — | account `[offhours_queue.markets.<market>] holidays_file` | Same contents | order `[engine.<market>.quote_bar] holidays_file`, quote `[markets.<market>] holidays_file` | The templates point at the same file. With the trading calendar it is the fallback for the years the calendar does not cover (§11) |
| 43 | K24 | gateway `[manager] system_addr` | Matches | system `[manager] bind` | |
| 44 | K24 | gateway host IP | Contained in | system `[manager] allowed_peers` | Connections from other sources are closed; loopback may connect without the relay header |
| 45 | K28, K12 | system `[store] data_addr` | Matches | data `[ingest] bind` | |
| 46 | K28, K12 | system host IP | Contained in | data `[system_store] allowed_peers` | Same host (loopback in the templates); an empty list allows every source |
| 47 | K27 | system `[position_query] addr` | Matches | position `[intake] bind` | |
| 48 | K25, K26 | dispatch and position `[directory] system_addr` | Matches | system `[system] bind` | account subscribes over `[system] addr` (row 10) |
| 49 | — | dispatch, account, and position `[directory] enabled` | Requires | system `[directory] enabled` | Otherwise the subscription is refused; the consumer keeps its last-applied publication or `clients.toml` and retries |
| 50 | — | system `[store.emergency] enabled` | Requires | system `[store] enabled` and `[directory] enabled` | Checked at start |
| 51 | — | system `[launcher.data] restart_prevent_exit` | Same codes | `kunlun-data.service` `RestartPreventExitStatus` (`2 6`) | The launcher restarts kunlun-data with `[launcher] enabled = true`, systemd otherwise |
| 52 | K29 | gateway `[client_update] system_addr` | Matches | system `[client_update] bind` | |
| 53 | K29 | gateway host IP | Contained in | system `[client_update] allowed_peers` | Connections from other sources are closed; loopback may connect without the relay header |
| 54 | K29 | gateway `[client_update] enabled` | Requires | system `[client_update] enabled` | Otherwise hellos are answered 6003 `system_unavailable`; deploy system before gateway |
| 55 | K30 | account `[calendar] quote_addr` | Matches | quote `[listener] bind` | Read with `[calendar] source = "quote"` only |
| 56 | K19, K30 | order and account `[calendar] source = "quote"` | Requires | quote `[calendar] enabled = true` | Otherwise kunlun-quote's answers carry no calendar and order and account keep their cache or holiday file (§11); deploy quote before order and account |
| 57 | — | order `[calendar] source = "quote"` | Requires | order `[quote_link] enabled = true` and `[engine.cna] fill_mode = "quote_bar"` | Otherwise order logs `order.calendar: no.link` and uses the holiday file (§5.11) |
| 58 | — | account `[calendar] source = "quote"` | Requires | account `[offhours_queue] enabled = true` with an enabled `[offhours_queue.markets.cna]` | Otherwise K30 does not start (`account.calendar: no.link`, §4.15) |
| 59 | K31 | system `[quote_admin] addr` | Matches | quote `[listener] bind` | Same port as K18 and K30 |
| 60 | K31 | `system` (the `client` of every query) | Listed in | quote `[admin_query] clients`, with `[admin_query] enabled = true` and `[calendar] enabled = true` | Otherwise `calendar.status` and `quote.fetch_status` answer E6103 `bad_answer` (`not_allowed`, `disabled`; `calendar.status` also without the calendar); deploy quote before system |
| 61 | — | position `[targets] holidays_file` | Same contents | quote `[markets.cna] holidays_file` | The templates point at the same file; with the trading calendar it covers only the years the calendar does not (§13.17) |
| 62 | K18 | position `[calendar] source = "quote"` | Requires | position `[quote] enabled = true` with `source` `subscribe` or `service`, and quote `[calendar] enabled = true` | Otherwise position logs `position.calendar: no.link` (no connection) or keeps its cache or holiday file (no calendar in the answers) (§13.17) |
| 63 | K15, K17 | position `[targets] enabled = true` | Requires | dispatch `[position_link] enabled = true`; kunlun-data with schema version 3 (`position_target_event`) | Otherwise dispatch answers target changes with `4004`; a kunlun-data without the table ignores the `target_events` of a batch and acknowledges it, so they never reach the database: deploy data before position (§13.16) |
| 64 | K7 | account `[risk.markets.<market>] mode` `shadow` or `enforce` | Requires | account `[directory] enabled = true`; system `[directory] enabled`, `[position_query] enabled`, and `[store] enabled` | account refuses to start without its `[directory]` (exit code 2); without system's, `risk_baseline` is refused and the tracked markets refuse new orders with `6000` (§4.16, §7.18) |
| 65 | — | system `[risk.estimate.fx] margin_bp`, `margin_overrides` | Same values | account `[risk.markets.fx] margin_bp`, `margin_overrides` | Otherwise the manager-app's estimated use of an FX limit differs from the account service's figures (query kind 10) |
| 66 | K28 | system (`kunlun_system` schema version 4) | Requires | kunlun-data of the same release (schema version 4: migrations `0002_risk`, `0003_task`, and `0004_transfer_cost_basis`) | kunlun-data accepts only the version it carries: a kunlun-data at 4 refuses a kunlun-system built for 3 and the reverse (9203), and the store stays degraded. Deploy data, then position, then system, with system right after data |
| 67 | — | system `[tasks] enabled = true` | Requires | system `[store] enabled`, `[directory] enabled`, and `[position_query] enabled` | Checked at start (exit code 2 otherwise) (§7.19) |
| 68 | K7 | system `[tasks] enabled = true` | Requires | every account service of a release that knows the `tasks` of the `trading` view | An earlier account drops the field it does not know, so the view's digest does not match: it refuses every publication that carries tasks and keeps its last one (no new accounts, statuses, or risk settings either). Upgrade every account first; turn `[tasks]` off and publish once before an account goes back to an earlier release (§7.19) |
| 69 | K4 | dispatch build | Knows | query kind 11 | An earlier dispatch refuses kind 11 with `Reject 4005`; deploy dispatch with system and account |
| 70 | K23 | gateway `[instruments] data_addr` | Matches | data `[ingest] bind` | Equal to `[bars] data_addr` in the templates (one channel) |
| 71 | — | data `[instruments] database`, `sqlite_path`, `migrations_table` | Same as | data `[bars]` and quote `[database]` | The same quote database and grant as the bar pages |
| 72 | — | data `[instruments] required_schema_version` (`4`) | At most | quote's schema version (`4`, migration `0004_quote_instrument`) | Otherwise every instrument query is `unavailable`: deploy quote first |
| 73 | K22, K23 | gateway `[instruments] enabled = true` | Requires | data `[instruments] source` other than `none`, quote `[markets.cna.instruments] enabled = true`, and gateway `[market] enabled = true` for the notices | Otherwise pages are `unavailable` or `not_found`, and without `[market]` clients learn of a version only when they ask (§2.13) |
| 74 | K21 | quote `[markets.cna.instruments] enabled = true` with `source`, `fallback`, or `exdiv` `eastmoney`/`sina` | Requires | a kunlun-quote built with the cargo feature `cn-vendor-sources`, the source's URL in `[markets.cna.instruments.eastmoney]` / `[markets.cna.instruments.sina]`, and outbound access from the order host to it | Without the feature or the URL kunlun-quote refuses to start (exit code 2, naming the feature or the key); without access every attempt fails until `deadline` and the day turns `failed` ([deployment](deployment.md)) |
| 75 | K21 | quote `[markets.cna.source] kind` and `fallback` naming `tencent`, `eastmoney`, `sina` | Requires | a kunlun-quote built with the cargo feature `cn-vendor-sources`, `[markets.cna.source.<kind>] base_url`, and outbound access from the order host to it | Without the feature or the URL kunlun-quote refuses to start (exit code 2); without access that source's requests fail, its breaker pauses it, and the requests go on to the next source of the chain; with every source failing the market is announced degraded ([deployment](deployment.md)) |
| 76 | K17 | position (`market_value` and the day summary `cash`, `intraday_sum`, `session` of the total, fund, and account records) | Requires | kunlun-data with schema version 7 (migration `0007_position_day_summary`) | A kunlun-data without the columns ignores the fields and acknowledges the batch, so they never reach the database (final rows of ended days are not sent again): deploy data before position ([deployment](deployment.md) §2.4, "Day summary of the PnL nodes") |
| 77 | K27 | system `pnl` queries with `active_only` | Answered by | a position service that knows the field | An earlier position ignores it and answers every symbol row; the rows themselves are the same |

### 8.2 Three-Host Deployment Example

K4, K6b, K7, K10, K11, and K14/K15 listeners bind to loopback by default, so data, position, account, dispatch, reply, and system share one host and system launches the others. The following keys change when gateway, core services, and order run on three hosts; all others retain defaults:

- The Gateway host `192.0.2.10`: gateway
- The Middle Office host `198.51.100.20`: system, launching data, position, account, dispatch, and reply
- The Trading Platform host `203.0.113.30`: quote and order

```toml
# Gateway host: gateway.toml
[dispatch]
addr = "198.51.100.20:8080"

[market]
quote_addr = "203.0.113.30:9130"

[bars]
data_addr = "198.51.100.20:9110"

[instruments]
data_addr = "198.51.100.20:9110"

[manager]
system_addr = "198.51.100.20:7778"

[client_update]
system_addr = "198.51.100.20:7780"

[redundant_channel.overrides.gateway_quote]
slot_count = 2

# Middle Office host: dispatch.toml
[relay]
allowed_peers = ["192.0.2.10"]

# Middle Office host: account/routes.toml
[[endpoint]]
name = "order_1"
kind = "default"
addr = "203.0.113.30:9999"

# Middle Office host: account/account.toml
[calendar]
quote_addr = "203.0.113.30:9130"

# Middle Office host: reply.toml
[intake]
allowed_peers = ["203.0.113.30"]

# Middle Office host: system.toml
[order_heartbeat]
addr = "203.0.113.30:9999"

[quote_admin]
addr = "203.0.113.30:9130"

[manager]
allowed_peers = ["127.0.0.1", "192.0.2.10"]

[client_update]
allowed_peers = ["127.0.0.1", "192.0.2.10"]

# Middle Office host: position.toml
[quote]
addr = "203.0.113.30:9130"

# Middle Office host: data.toml
[ingest]
bind = "0.0.0.0:9110"
allowed_peers = ["127.0.0.1", "192.0.2.10"]

# Trading Platform host: order.toml
[report]
reply_addr = "198.51.100.20:4880"

# Trading Platform host: quote.toml
[listener]
bind = "0.0.0.0:9130"
allowed_peers = ["127.0.0.1", "198.51.100.20", "192.0.2.10"]
```

With the `configs/dev` templates none of these files needs editing: the keys above reference the host variables of §1.8.4, so each machine sets them in its `.env`:

```bash
# Gateway host (gateway)
KUNLUN_GATEWAY_HOST=192.0.2.10
KUNLUN_PROXY_HOST=198.51.100.20
KUNLUN_ORDER_HOST=203.0.113.30
KUNLUN_TLS_CERT=/opt/kunlun/configs/tls/server.pem
KUNLUN_TLS_KEY=/opt/kunlun/configs/tls/server.key
# Middle Office host (system, data, position, account, dispatch, reply)
KUNLUN_GATEWAY_HOST=192.0.2.10
KUNLUN_ORDER_HOST=203.0.113.30
KUNLUN_DB_HOST=198.51.100.40
KUNLUN_DB_PASSWORD='<output of kunlun-secret db-password>'
KUNLUN_CLORDID_KEY='<output of kunlun-secret clordid-key>'
KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH='<output of kunlun-secret hash-password>'
# with the database kunlun_system on the remote MySQL primary (otherwise kunlun-data keeps it in data/data/system.sqlite3)
KUNLUN_SYSTEM_DB_BACKEND=mysql
KUNLUN_SYSTEM_DB_HOST=198.51.100.40
KUNLUN_SYSTEM_DB_PASSWORD='<output of kunlun-secret db-password>'
# Trading Platform host (quote, order)
KUNLUN_PROXY_HOST=198.51.100.20
KUNLUN_GATEWAY_HOST=192.0.2.10
KUNLUN_QUOTE_DB_BACKEND=mysql
KUNLUN_QUOTE_DB_HOST=198.51.100.40
KUNLUN_QUOTE_DB_PASSWORD='<output of kunlun-secret db-password>'
```

The gateway's `[redundant_channel.overrides.gateway_quote] slot_count` is not a variable: set it to `2` in the Gateway host's
`gateway.toml` (the template's `1` assumes quote on the same host). The Middle Office host accepts the gateway's manager-app relay on
7778 (K24) and its update relay on 7780 (K29); K25–K28 stay on the Middle Office host's loopback.

For cross-host K5 and K6a, retain two connection slots. K5 uses `slots_per_shard` from `routes.toml`; K6a uses order's `[redundant_channel.overrides.reply_intake] slot_count`. K18 (`position_quote`), K30 (`account_quote`), K31 (`quote_admin`), and K23 (`gateway_data`) use two slots in the templates; K22 (`gateway_quote`) needs the change above.

K11 from another host is optional and needs three changes: data listens on every interface and lists the senders (the template already listens on every interface, for K23), each sender points `[data_log] addr` at the Middle Office host, and the sender uses two connection slots. gateway and order do not run a reporter, so this only prepares the listener:

```toml
# Middle Office host: data.toml
[ingest]
bind = "0.0.0.0:9110"
allowed_peers = ["127.0.0.1", "192.0.2.10", "203.0.113.30"]   # keep loopback for account, dispatch, and position

# Sender on the Gateway host or the Trading Platform host: [data_log] and its channel
[data_log]
enabled = true
addr = "198.51.100.20:9110"

[redundant_channel.overrides.data_log]
slot_count = 2
```

---

## 9. `clients.toml` (Client Records)

Shared by dispatch for login authentication and account for account status and market entitlements; both must read identical contents. Loaded once at startup and read-only thereafter. A missing file means no accounts, while an empty file is valid. Every table rejects unknown keys.

The file holds no secrets: a `password_hash`, when present, references an environment variable (§1.8), whose value lives in the git-ignored `.env` of the host that runs account and dispatch. The accounts of `configs/dev/clients.toml` have no `password_hash`: with `[directory]` on, logins are checked against kunlun-system's directory, whose passwords are set in the manager app (`account.reset_password`); kunlun-system imports the file once into a store without accounts (`[bootstrap] import_clients`), and account and dispatch use it only until the first directory publication.

### 9.1 `[[client]]`

| Key | Type | Default | Description |
|---|---|---|---|
| `full_account` | String | Required | 11-character account: four alphanumeric fund characters plus seven numeric account digits; duplicates fail loading |
| `status` | `"active"`, `"suspended"`, or `"closed"` | `"active"` | Nonactive accounts cannot log in with a password and have their orders rejected by account |
| `markets` | String array (`"fx"`, `"cna"`) | `[]` | Permitted markets; orders for unlisted markets are rejected |
| `password_hash` | Optional string | Omitted | Password hash in argon2 PHC format, validated at load time. When omitted, password login through gateway is unavailable |
| `name` | Optional string | Omitted | Display name |

### 9.2 Example

```toml
[[client]]
full_account = "A0010000001"
status = "active"
markets = ["fx", "cna"]
name = "Sample Account"
password_hash = "${KUNLUN_CLIENT_A0010000001_PASSWORD_HASH}"

[[client]]
full_account = "A0010000002"
status = "suspended"
markets = ["fx"]
password_hash = "${KUNLUN_CLIENT_A0010000002_PASSWORD_HASH}"
```

The matching `.env` entries (values generated as in §9.3; hashes are wrapped in single quotes):

```bash
KUNLUN_CLIENT_A0010000001_PASSWORD_HASH='<output of kunlun-secret hash-password>'
KUNLUN_CLIENT_A0010000002_PASSWORD_HASH='<output of kunlun-secret hash-password>'
```

The accounts in `configs/dev/clients.toml` are development samples and must not be used in any production environment.

### 9.3 Generating password hashes

The `kunlun-secret` tool (built with the workspace; also shipped in release packages and the container image) generates the hashes:

```bash
kunlun-secret hash-password                     # asks twice without echo, prints the argon2id hash
kunlun-secret hash-password --password '<pw>'   # non-interactive; a piped stdin line also works
kunlun-secret env-example --fill > .env         # .env template with every secret filled (one password for all hashes)
kunlun-secret clordid-key                       # a fresh KUNLUN_CLORDID_KEY (§4.12)
```

Only the value goes to stdout; hints go to stderr.

Password hashes are argon2id with m=19456 KiB, t=2, p=1 and a random salt (`kunlun_common::customer::hash_password`). The verifier reads the parameters from the hash string itself, so argon2 PHC strings from other tools work as well; `kunlun_common::customer::verify_password(phc, password)` checks one. Store hashes in `.env` in single quotes.

---

## 10. `instruments.toml` (Instrument File)

account reads this file through `[account] instruments`, position through `[position] instruments` (price scales, and the instruments of `[quote] include_instruments`), and quote through `[quote] instruments` (exchange and price scale of each A-share symbol; other six-digit A-share codes are accepted by their prefix). It is loaded once at startup and remains read-only. Empty, comment-only, and missing files are valid and mean "ready with no instruments." Every table rejects unknown keys. It holds trading settings edited by hand; the daily A-share reference data (names, status, previous close, price limits) is the instrument master kunlun-quote fetches every trading day (§14.17), which no service's order checks use.

### 10.1 `[[instrument]]`

| Key | Type | Default | Description |
|---|---|---|---|
| `symbol` | String | Required | Instrument symbol: 1–16 printable ASCII characters without `=` or `\|`; duplicates fail loading |
| `market` | `"fx"` or `"cna"` | Required | Market |
| `exchange` | `"sse"` or `"szse"`; also accepts `"xshg"`, `"xshe"` | Omitted | A-share exchange. When omitted, infer from the symbol prefix and fail loading if unresolved. Must be absent for FX instruments |
| `price_scale` | Optional integer 0..=18 | Omitted | Price precision. Intake and engine checks currently use `[markets.*]` precision and do not read this field |
| `qty_unit` | Optional integer | Omitted | Trading unit. Intake and engine checks currently use `[markets.*] buy_lot_size` and `sell_lot_size` and do not read this field |
| `min_qty` | Optional integer | Omitted | Minimum per-order quantity, enforced by account intake |
| `max_qty` | Optional integer | Omitted | Maximum per-order quantity, enforced by account intake. `min_qty` must not exceed `max_qty` |
| `name` | Optional string | Omitted | Display name |
| `enabled` | Boolean | `true` | When `false`, account rejects new orders as instrument-not-tradable |

### 10.2 Usage and Unlisted Instruments

account resolves the order market from client-specified market → instrument master → symbol pattern for market-entitlement checks, order-halt decisions, and routing-rule matching. It rejects a client-specified market that conflicts with the instrument master.

Instruments absent from the master are not automatically rejected. account resolves their market from symbol pattern, or applies `on_unknown_market` from `routes.toml` when unresolved. The order forwarded to order retains the client's original market field, using automatic resolution when omitted. order resolves through `[router.symbol_overrides]` → symbol pattern and rejects if still unresolved.

```toml
[[instrument]]
symbol = "EURUSD"
market = "fx"
price_scale = 5
min_qty = 1000
name = "EUR/USD"

[[instrument]]
symbol = "600519"
market = "cna"
exchange = "sse"
qty_unit = 100
```

---

## 11. Holiday Files and the Trading Calendar

The `kunlun-common` holiday calendar (`HolidayCalendar`) reads one holiday file per market, with one `YYYY-MM-DD` date per line, comments after `#`, and blank lines ignored. A missing file means no holidays (only the weekdays outside `trading_weekdays` are closed).

| Key | Reader | Effect |
|---|---|---|
| quote `[markets.cna] holidays_file` (template `cna_holidays.txt`, next to `quote.toml`) | quote | No fetch rounds on a listed date (first fetches of new symbols still run) and a `non_trading_day` notice; a malformed file stops startup with exit code 2. With `[calendar] enabled = true` its years are imported into the trading calendar (below) |
| order `[engine.cna.quote_bar] holidays_file` (template `../quote/cna_holidays.txt`) | order, with `fill_mode = "quote_bar"` | New A-share orders on a listed date are rejected (150=8 "market is closed"); a malformed file stops startup |
| account `[offhours_queue.markets.cna] holidays_file` (template `../quote/cna_holidays.txt`) | account, for every enabled queue market | A listed date is not a trading day of the off-hours queue schedule (§4.13); a malformed file stops startup with exit code 2, a missing one logs `account.queue: holidays.missing` |
| position `[targets] holidays_file` (template `../quote/cna_holidays.txt`) | position | A listed date is not a trading day for the target day of a client's target (§13.16); empty means the trading weekdays alone; a set file that is missing or malformed stops startup with exit code 2 |

**Trading calendar.** With `[calendar] enabled = true` (§14.15) kunlun-quote keeps the A-share trading calendar
itself: it crawls the SSE holiday notices, checks them day by day against the SZSE month calendar, records every
version of every year in its database, and serves the effective calendar to order (K19, `[calendar] source = "quote"`,
§5.11), to account's off-hours queue (K30, §4.15), and to position's target day (K18, §13.17), which replace their
holidays while running. A calendar snapshot
carries `version` (raised by one on every change), `sha256` (of its dates), `years` (the years with an applied
version), `holidays` (weekday closures, emergency changes included), `provisional` (1 January of this year and next
year when it is a weekday and its year has no applied version; treated as a holiday), and the emergency changes in
force. Every user of the calendar merges it with its holiday file the same way: the calendar decides every year in
`years`, and the holiday file supplies the dates of the other years only.

| Service | Calendar files (snapshot `cna.json`, `cna_holidays.generated.txt`) | Without a calendar from kunlun-quote |
|---|---|---|
| quote | `{[quote] data_dir}/calendar/`, rewritten on every change | Imports the holiday file at start (below); serves its own snapshot file while its database cannot be read |
| order | `{[order] data_dir}/{[calendar] cache_dir}/`, written on every calendar received | The cache, else the holiday file |
| account | `{[account] data_dir}/{[calendar] cache_dir}/`, written on every calendar received | The cache, else the holiday file |
| position | `{[position] data_dir}/{[calendar] cache_dir}/`, written whenever a calendar received replaces the one in use | The cache, else the holiday file, else the trading weekdays alone |

`cna_holidays.generated.txt` holds the snapshot's dates in the holiday-file format (provisional days marked
`# provisional`) under a header that names the version and `sha256`; it is generated, never read back. Its lines can
be copied into a holiday file.

**The holiday file stays the fallback.** It is used alone where the calendar is off (quote `[calendar] enabled =
false`, order, account, or position `[calendar] source = "file"`), and for the years the calendar does not cover. When kunlun-quote
starts with its calendar on, each year of its holiday file that has no applied version in the database becomes an
applied version with `source = file` (weekdays only; a year that already has one is left alone and logged as
`quote.calendar: file.ignored`); the crawler then checks it against the SSE notice and replaces it (§14.15). Keep the
copies on every host identical (§8.1, rows 37 and 42): in a year that neither the calendar nor the file covers, every
weekday but a provisional 1 January is a trading day. A date missing from both is still detected by quote once the source shows no bars of the day after
`[markets.cna.schedule] holiday_probe_after`, but order would accept orders on it and the account queue schedule would
release on it. order `session_check` and system schedules consider only trading weekdays and sessions, not holidays.

---

## 12. data (`data.toml`)

kunlun-data holds the credentials of the shared database (`kunlun`) and is the only service that connects to it. It stores K11 log events and audit records and K17 position records (the seven `position_*` tables; [architecture §5.8](architecture.md) explains how to read them) in MySQL or SQLite, spools batches to local files while the database is unavailable, and purges old rows. It also answers the gateway's bar queries (K23) by reading kunlun-quote's bars read-only (§12.11, §12.12); kunlun-quote's own database is described in §14.6. It also keeps kunlun-system's store, the database `kunlun_system`, which kunlun-system writes over K28 and reads with `system_*` data queries (§12.13, §12.14); kunlun-system itself holds no database account. Every section rejects unknown keys. The template `configs/dev/data/data.toml` matches the program defaults except `[ingest]` (open to the gateway host) and `[bars]` (`source = "mysql_cross_db"`), and takes its connection settings from the `KUNLUN_DB_*` and `KUNLUN_SYSTEM_DB_*` variables (§1.8.4).

```text
kunlun-data [--config <path>]            run the service
kunlun-data db-check [--config <path>]   connect once, print database facts and migration status, and exit
```

`db-check` prints the backend, server version, character set and collation, global and session `time_zone`, `require_secure_transport`, and the TLS version and cipher of its own connection (MySQL), or the SQLite version and pragmas, followed by the migration status. It exits with `0` when the service could run against the database and `6` otherwise. It never creates a SQLite file.

Local files under `[data] data_dir`:

```text
{data_dir}/
  kunlun.sqlite3, -wal, -shm                    default SQLite database ([database] sqlite_path)
  spool/spool-0000000001.jsonl                  batches the database could not take (§12.5)
  spool/spool-0000000001.progress               replay position in that file
  dead-letter/YYYYMMDD/data-deadletter.jsonl    rejected input by UTC date (error-codes.md)
  system.sqlite3, -wal, -shm                    kunlun_system with the sqlite backend ([system_store.database] sqlite_path)
  system-buffer.sqlite3, -wal, -shm             write sets the remote primary has not taken yet (mysql backend, [system_store] buffer_path)
  system-store-watermark.json                   highest sequence confirmed on the remote primary and the writer epoch (mysql backend)
```

### 12.1 `[data]`

| Key | Type | Default | Description |
|---|---|---|---|
| `data_dir` | Path | `"./data/data"` | Root of the spool, the dead-letter files, and the default SQLite file, relative to the working directory; created at startup (failure: exit code 3) |
| `metrics_interval_ms` | Integer (milliseconds) | `10000` | Interval of the `data.metrics:` counter line in the log; `0` disables it |

### 12.2 `[database]`

| Key | Type | Default | Template | Description |
|---|---|---|---|---|
| `backend` | `"mysql"` or `"sqlite"` | `"mysql"` | `"${KUNLUN_DB_BACKEND:-sqlite}"` | Database backend, selected at run time |
| `host` | String | `"127.0.0.1"` | `"${KUNLUN_DB_HOST:-127.0.0.1}"` | MySQL host name or IP address |
| `port` | Integer 1..=65535 | `3306` | `${KUNLUN_DB_PORT:-3306}` | MySQL port |
| `name` | String | `"kunlun"` | `"${KUNLUN_DB_NAME:-kunlun}"` | MySQL database |
| `user` | String | `"kunlun"` | `"${KUNLUN_DB_USER:-kunlun}"` | MySQL user |
| `password` | String | Empty | `"${KUNLUN_DB_PASSWORD}"` (required) | MySQL password: with the MySQL backend it must be non-empty and use only `A-Z a-z 0-9 . _ ~ -`; ignored by SQLite. Never logged: URLs in logs and `/ready` show `***` |
| `ssl_mode` | `disabled`, `preferred`, `required`, `verify_ca`, `verify_identity` | `"required"` | `"${KUNLUN_DB_SSL_MODE:-required}"` | MySQL connection encryption. MySQL 8.4 accounts use `caching_sha2_password`, which kunlun-data completes only over TLS, so keep `required` or stricter; ignored by SQLite |
| `sqlite_path` | Path | `"./data/data/kunlun.sqlite3"` | `"${KUNLUN_DB_SQLITE_PATH:-./data/data/kunlun.sqlite3}"` | SQLite file, relative to the working directory; the file and its directory are created when missing |
| `max_connections` | Integer ≥ 1 | `8` | | MySQL pool size; SQLite always uses one connection |
| `acquire_timeout_ms` | Integer (milliseconds) ≥ 1 | `3000` | | Upper bound for opening a connection or acquiring one from the pool |
| `connect_retry_initial_ms` | Integer (milliseconds) ≥ 1 | `500` | | First reconnect delay; doubles after each failure |
| `connect_retry_max_ms` | Integer (milliseconds) ≥ `connect_retry_initial_ms` | `10000` | | Reconnect delay cap |
| `run_migrations` | Boolean | `true` | | `true`: apply pending migrations at startup. `false`: only verify that every migration is applied (for an account without DDL rights) and exit with code 6 when one is missing |
| `health_check_interval_ms` | Integer (milliseconds) ≥ 1 | `5000` | | Interval of the connection health check while connected; a failed check marks the database disconnected and starts reconnecting |

- **Unreachable database**: kunlun-data still starts. `/ready` answers 503 with the reason and a hint (for example a refused connection, a wrong password, or a TLS failure), the connection is retried in the background with the backoff above, and batches go to the spool. The warning repeats at most every 30 s and escalates once to an error (`data.db: unavailable.persistent`) after 5 minutes.
- **Migrations**: embedded in the binary, one set per backend with matching version numbers. The applied versions are checked again after every reconnection. A failed migration, an applied migration whose checksum differs from the embedded file, a version the binary does not know, or a dirty migration stops the process with exit code 6.
- **SQLite**: one connection with `journal_mode = WAL`, `synchronous = NORMAL`, and `busy_timeout = 5000`; a new file gets `auto_vacuum = INCREMENTAL` so that retention can give freed pages back.
- **Tables**: `log_event` and `audit_event`. Times are UTC unix microseconds (`*_us`), unsigned values (`boot_id`, `seq`, `session_id`, `order_id`, `instance_id`) keep their bit pattern in signed columns, and `(boot_id, seq)` is unique in each table.

### 12.3 `[ingest]` (K11 Listener)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9110"`; template `"0.0.0.0:9110"` | K11 listener, shared with K17 (position), the data queries of the gateway and position (K23), and kunlun-system's store (K28 and its `system_*` queries). Bind failure, or an accept loop that ends, stops the process with exit code 4. Must match account and dispatch `[data_log] addr`, position `[data_export] addr` (and its `[bars] data_addr` when set), gateway `[bars] data_addr`, and system `[launcher.data] probe_addr` and `[store] data_addr` |
| `allowed_peers` | IP array | `[]`; template `["127.0.0.1", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Permitted source IPs; **an empty array permits all peers** (a warning is logged when `bind` is not loopback). Payloads from other sources are acknowledged and written to the dead-letter file with `peer_not_allowed`; data queries from them get an error reply ("peer not allowed") and leave no dead-letter record |
| `queue_capacity_rows` | Integer ≥ 1 | `65536` | Rows between the intake worker and the writer. When full, intake waits and senders see backpressure |
| `max_text_bytes` | Integer (bytes), 1..=16777215 | `65536` | Longer `text` and `context` values are cut at a character boundary, and the row is stored with `truncated = 1` |

To accept other hosts, bind `0.0.0.0:9110`, list them and `127.0.0.1` (for account, dispatch, and position) in `allowed_peers`, and give each remote sender `slot_count = 2` (§8.2). The template does so for the gateway host, whose bar queries arrive on this listener.

### 12.4 `[writer]`

| Key | Type | Default | Description |
|---|---|---|---|
| `batch_max_rows` | Integer ≥ 1 | `500` | Rows that close a batch. A payload is never split across batches, so one large payload can exceed it |
| `flush_interval_ms` | Integer (milliseconds) ≥ 1 | `200` | A partial batch is written after this long |
| `max_retry_ms` | Integer (milliseconds) | `5000` | Retry time for a transient failure (retries back off from 50 ms to 1 s). After it, the batch goes to the spool and is acknowledged |
| `dedup` | Boolean | `true` | Skip rows whose `(boot_id, seq)` is already stored (`INSERT IGNORE` on MySQL, `INSERT OR IGNORE` on SQLite) and count them as duplicates |

- A batch is written with one transaction per table in multi-row statements; payloads are acknowledged in order after their rows are stored.
- **Transient failures** (connection, timeout, lock, disk-full and similar errors) are retried. Once `max_retry_ms` has passed, the writer enters `spooling`: that batch and every later batch that fails once go to the spool and are acknowledged. It leaves `spooling` after the next successful database write, or when the database turns ready again.
- **Holding**: without a spool, or when the spool refuses the batch (full or failing), the writer reports `holding` on `/ready` (503), keeps acknowledgments back, and retries the database and then the spool every second. Senders keep the payloads in their outbox; once the writer queue is full, intake stops taking more.
- **Permanent failures** (the database rejects the data): the batch is split in halves until the rejected rows are isolated; those go to the dead-letter file with `db_rejected`, and the rest is stored.

### 12.5 `[spool]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Whether batches the database cannot take are spooled. Files left from an earlier run are replayed even when `false` |
| `max_bytes` | Integer (bytes) | `1073741824` (1 GiB) | Cap of all spool files together, including files from earlier runs; must be greater than zero when enabled. A batch that does not fit is refused whole, and the writer holds (backpressure) |
| `replay_batch_rows` | Integer ≥ 1 | `1000` | Rows per transaction while replaying |

- **Files**: `{data_dir}/spool/spool-{N}.jsonl`, where the ten-digit `N` increases with each file and continues after a restart. The first line is a header with the format version (`{"kunlun_spool":3,"created_us":…}`); every further line is one row tagged with its table (`{"table":"log_event",…}`, `{"table":"audit_event",…}`, or one of the `position_*` tables, `position_target_event` included) with its original `boot_id`, `seq` (position rows: `batch_seq` and their natural key), and `received_us`. Each batch is one write followed by an fsync before it is acknowledged. Files of formats 1–3 are replayed; a binary moves a file of a later format than its own aside like a damaged file (`spool_corrupt_file`), so empty `{data_dir}/spool` before starting an older kunlun-data.
- **Rotation**: the active file is sealed at `max_bytes / 8`, clamped to 64 KiB..64 MiB, so that replay frees space file by file.
- **Sizing**: a batch is spooled whole or not at all, so keep `max_bytes` far above one writer batch: in the worst case `batch_max_rows` rows of `max_text_bytes` text, about 32 MiB with the defaults.
- **Replay**: when the database turns ready (and on a one-second poll), sealed files are replayed oldest first in `replay_batch_rows` chunks through the same insert path, with the same dedup and `db_rejected` handling. Live batches and replay chunks take turns on the database. After each chunk the position is written to `spool-{N}.progress.tmp` and renamed over `spool-{N}.progress`, so a crash leaves either the previous or the new position; a finished file and its progress file are deleted. After a restart, replay continues from the progress file; at most one chunk is written again and skipped as duplicates.
- **Damage**: a last line without a newline (cut by a crash) is skipped and counted; a line that does not parse goes to the dead-letter file with `spool_corrupt_line`; a file without a valid header is moved to `dead-letter/{UTC date}/` with `spool_corrupt_file`. Replay never stalls on a damaged file.
- The spool holds acknowledged data: keep `data_dir` on persistent storage (a volume in containers) and on one file system, because damaged files are moved with a rename.

### 12.6 `[retention]`

| Key | Type | Default | Description |
|---|---|---|---|
| `log_days` | Integer 0..=36500 | `30` | Days of `log_event` rows to keep, by event time `ts_us`; `0` keeps everything |
| `audit_days` | Integer 0..=36500 | `0` | Days of `audit_event` rows to keep; `0` (the default) never deletes audit rows |
| `position_history_days` | Integer 0..=36500 | `90` | Days of `position_pnl_history` samples to keep, by sample time `as_of_us`; `0` keeps everything. The other `position_*` tables are never purged |
| `dead_letter_days` | Integer 0..=36500 | `30` | Days of dead-letter directories (`dead-letter/YYYYMMDD`, by the UTC date in the name) to keep; `0` keeps everything |
| `purge_interval_ms` | Integer (milliseconds) ≥ 1 | `3600000` | Interval between retention passes; the first pass runs after `min(purge_interval_ms, 60000)` |
| `purge_batch_rows` | Integer ≥ 1 | `10000` | Rows deleted per statement; statements are separated by a 50 ms pause so that inserts never wait long |

Row purges run only while the database is ready and stop at shutdown. On SQLite, a pass that deleted rows then gives the free pages back with `incremental_vacuum` in steps of 1,000 pages, with the same pause between steps. File cleanup runs on every pass regardless of the database: old dead-letter directories, empty spool files, and progress files without a spool file. Spool files that still hold rows are never removed by retention.

### 12.7 `[admin]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9111"` | Admin HTTP listener; keep it on loopback. Bind failure stops the process with exit code 4 |

| Path | Response |
|---|---|
| `/health` | 200 while the process runs |
| `/ready` | 200 only while the database is connected with every migration applied, the K11 listener accepts connections, and the writer is neither `stopped` nor `holding`; otherwise 503. The JSON body carries `ready`, `state` (`connecting`, `migrating`, `ready`, `disconnected`, `failed`), `backend`, `target` (password masked), `reason`, `since_us`, `migration`, `ingest {listening, addr}`, `writer {state, reason, queue_rows, queue_capacity_rows}` (`state`: `idle`, `writing`, `retrying`, `spooling`, `holding`, `stopped`), `spool {enabled, dir, bytes, max_bytes, files, full, replaying, reason}`, and `bars {source, ok, schema_version, reason}` (the bar store of §12.12; it never affects readiness) |
| `/metrics` | Prometheus text; every name has the `kunlun_data_` prefix (§12.10) |

While the database is down the writer is `spooling` and `/ready` is 503 because of the database state; once the database is back, `/ready` is 200 even while `spool.replaying` is still `true`.

### 12.8 `[logging]` and `[shutdown]`

See §1.7.1 and §1.7.2.

### 12.9 `[redundant_channel]`

As the K11 server, data reads only `ack_batch_size` and `ack_batch_interval_ms` of the `data_log` label. The template sets `ack_model = "cumulative"`, `ack_batch_size = 64`, and `ack_batch_interval_ms = 20` under `[redundant_channel.overrides.data_log]`. The template's `[redundant_channel.overrides.system_store]` (`cumulative`, one slot) describes kunlun-system's side of K28; kunlun-data does not read it.

### 12.10 Startup, Shutdown, and Observability

Startup binds the admin and K11 listeners first (failure: exit code 4), creates `data_dir` and opens the spool (failure: exit code 3), and connects to the database in the background, so the launcher probe (K13) succeeds while the database is still unreachable.

Shutdown on SIGTERM or Ctrl+C:

1. Stop the spool replayer and retention so that the writer has the database to itself.
2. Stop intake; the writer stores and acknowledges what it holds within `[shutdown] grace_ms`. What is still unstored then goes to the spool and is acknowledged (within at most `max(drain_ms, 2000)` ms more); rows that are neither stored nor spooled stay unacknowledged, and their senders resend them to the next instance. The final acknowledgments go out before the K11 listener closes.
3. Wait at least `drain_ms` for the replayer and retention to end, then abort them.
4. Stop the database supervisor, close the pool (at least `drain_ms` for borrowed connections), and stop the admin interface.

`data.main: svc.stop` reports `log.drained`, `pending.rows`, and `spooled.rows`.

`/metrics` counters (each with the `kunlun_data_` prefix):

| Counter | Meaning |
|---|---|
| `db_connect_attempts_total`, `db_connect_failures_total` | Connection attempts, including reconnects, and failed ones |
| `db_health_checks_total`, `db_health_check_failures_total`, `db_disconnects_total` | Health checks while connected, failed ones, and transitions from ready to disconnected |
| `db_migration_checks_total` | Successful migration runs or checks |
| `ingest_payloads_total`, `ingest_rejected_peer_total` | K11 payloads from allowed sources and from sources outside `allowed_peers` |
| `ingest_received_total`, `ingest_truncated_total`, `ingest_committed_total` | Items decoded, log rows truncated to `max_text_bytes`, and payloads acknowledged |
| `log_inserted_total`, `audit_inserted_total` | Rows stored, spool replay included |
| `log_duplicates_total`, `audit_duplicates_total` | Rows skipped because their `(boot_id, seq)` was already stored |
| `dead_letter_total`, `dead_letter_write_failed_total`, `dead_letter_reason_total{reason}` | Dead-letter records, failed dead-letter writes, and records by reason |
| `writer_batches_total`, `writer_batch_duration_us_total`, `writer_retries_total`, `writer_rejections_total` | Batches stored and their total time, retried attempts, and store calls the database rejected |
| `spool_batches_total`, `spool_rows_total`, `spool_bytes_written_total` | Batches, rows, and bytes written to the spool |
| `spool_full_total`, `spool_write_failures_total` | Batches refused because the spool was full, and failed appends |
| `spool_replayed_rows_total`, `spool_replayed_files_total`, `spool_replay_retries_total` | Rows committed and files finished by the replayer, and retried replay attempts |
| `spool_torn_lines_total`, `spool_corrupt_lines_total`, `spool_corrupt_files_total` | Spool lines cut by a crash, lines that did not parse, and files without a valid header |
| `retention_runs_total`, `retention_skipped_total`, `retention_failures_total` | Retention passes, passes whose purge was skipped or cut short because the database was not ready, and failed passes |
| `retention_log_purged_total`, `retention_audit_purged_total`, `retention_position_history_purged_total`, `retention_purge_batches_total` | Rows deleted and the statements that deleted them |
| `position_payloads_total`, `position_received_total`, `position_dead_letter_total` | K17 payloads decoded, position records decoded, and dead-letter records of position input |
| `position_inserted_total`, `position_duplicates_total`, `position_table_inserted_total{table}`, `position_table_duplicates_total{table}` | Position rows stored, and rows skipped because they were already stored (or, for `position_pnl` and `position_mark`, not newer), in total and per table |
| `retention_vacuum_runs_total`, `retention_vacuum_pages_total`, `retention_files_removed_total` | SQLite vacuum passes and pages given back, and files or directories removed |
| `query_total{kind="cna_bars",result}` | Bar queries answered, by result: `ok`, `unknown_symbol`, `unsupported_period`, `invalid_range`, `unavailable` |
| `query_total{kind="cna_fills",result}` | Fill history queries answered (gateway `[fills]`, §2.14), by result: `ok`, `unavailable`, `invalid` |
| `query_total{kind="position_fund_days",result}` | Fund and account days queries answered (kunlun-system's `pnl.fund_days` and `pnl.account_days`, K12), by result: `ok`, `unavailable`, `invalid` |
| `query_total{kind="cna_instrument_days"\|"cna_instruments",result}` | Instrument master queries answered (§12.15), by result: `ok`, `unavailable`, `not_found`, `changed`, `invalid` |
| `query_refused_total{reason}` | Data queries answered with an error reply: `peer_not_allowed`, `disabled`, `malformed` |
| `query_latency_ms_sum`, `query_latency_ms_count` | Total time and number of answered bar queries |

Gauges: `ready`, `db_ready`, `db_connected`, `db_migration_version`, `db_migration_expected_version`, `ingest_listening`, `writer_holding`, `writer_spooling`, `writer_queue_rows`, `writer_queue_capacity_rows`, `writer_batch_duration_us_max`, `retention_purge_batch_us_max`, `spool_enabled`, `spool_bytes`, `spool_max_bytes`, `spool_files`, `spool_full`, `spool_replaying`, `query_latency_ms_max`, `query_inflight`, `query_waiting`, `bars_source_ok` (1 while the bar store was last found usable), and `instruments_source_ok` (the same for the instrument store of §12.15).

Log keys worth alerting on:

| Key | Meaning |
|---|---|
| `data.db: unavailable.persistent` | The database has been unreachable for 5 minutes (logged once; earlier warnings repeat every 30 s) |
| `data.db: migration.failed` | Migration failure or schema mismatch; the process exits with code 6 |
| `data.writer: spooling.on`, `spooling.off` | Batches start or stop going to the spool |
| `data.writer: holding` | Neither the database nor the spool takes batches; acknowledgments are held |
| `data.spool: full`, `append.failed` | The spool reached `max_bytes`, or an append failed (repeated at most every 30 s) |
| `data.replay: pass.done`, `file.corrupt`, `corrupt.lines`, `store.failing.persistent` | Replay finished a pass, moved a damaged file aside, skipped bad lines, or keeps failing |
| `data.retention: pass`, `purge.failed`, `vacuum.failed` | Retention results |
| `data.intake: dead.letter` | Input written to the dead-letter file |
| `data.query: bars.source.unavailable`, `bars.source.ready` | The bar store of §12.12 turned unusable (error, with the reason) or usable again |
| `data.query: instruments.source.unavailable`, `instruments.source.ready`, `instruments.read.failed` | The instrument store of §12.15 turned unusable or usable again, or one read failed |
| `data.metrics:` | Periodic counter line with `db.state`, `db.reason`, `writer.state`, the spool, replay, and retention counters, and the query counters (`q.bars=`, `q.refused=`, `q.inflight=`, `q.waiting=`, `q.avg.ms=`, `q.max.ms=`, `bars.source.ok=`) |

### 12.11 `[query]` (Data Queries, K23)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Answer data queries (`0x11`) arriving on the `[ingest]` listener; `false` gives every query an error reply |
| `max_concurrent` | Integer 1..=64 | `4` | Queries reading the store at once; more wait for a turn |
| `timeout_ms` | Integer (milliseconds) > 0 | `5000` | Time a query may take from arrival to answer, waiting included; a slower one is answered `unavailable` ("the query timed out") |

- The intake worker hands each data query to a task of its own and never waits for it, so a slow query does not hold
  up log, audit, or position records. More than 256 queries running or waiting at once are answered `unavailable` at
  once.
- A query is checked in this order: source in `[ingest] allowed_peers` (else an error reply), `enabled`, format
  (an error reply with the reason), then the query's own rules (`unsupported_period`, `invalid_range` and similar
  results without a store read), then a turn and the read.
- A query keeps no state: the gateway asks for each page with the cursor of the previous one. A page holds at most
  927 bars (the client frame's byte budget).

### 12.12 `[bars]` (Where Bar Queries Read)

| Key | Type | Default | Description |
|---|---|---|---|
| `source` | `"none"`, `"mysql_cross_db"`, or `"sqlite_file"` | `"none"`; template `"sqlite_file"` (kunlun-quote on the same host) | `none`: every bar query is `unavailable`. `mysql_cross_db`: kunlun-quote's database on this service's MySQL instance, read through this service's own pool as `{database}.quote_cna_bar`; needs `GRANT SELECT ON kunlun_quote.* TO 'kunlun'@'%'`; with the SQLite backend there is no MySQL to read and queries are `unavailable`. `sqlite_file`: kunlun-quote's SQLite file on this host, opened read-only (single-host development and the end-to-end tests) |
| `database` | SQL name (letters, digits, `_`; at most 64) | `"kunlun_quote"`; template `"${KUNLUN_QUOTE_DB_NAME:-kunlun_quote}"` | kunlun-quote's database (`mysql_cross_db`) |
| `sqlite_path` | Path | `"./data/quote/quote.sqlite3"`; template `"${KUNLUN_QUOTE_DB_SQLITE_PATH:-./data/quote/quote.sqlite3}"` | kunlun-quote's SQLite file (`sqlite_file`), relative to the working directory; never created by kunlun-data |
| `required_schema_version` | Integer ≥ 1 | `2` | Lowest version of kunlun-quote's schema the queries understand: the highest successful version in its migration table must reach it |
| `migrations_table` | SQL name | `"_quote_migrations"` | kunlun-quote's migration bookkeeping table (quote `[database] migrations_table`) |

- The store is checked before the first page, after any failed read, and with `mysql_cross_db` once at startup when the
  database is ready. A store that is missing, unreachable, or older than `required_schema_version` answers
  `unavailable` with the reason and is checked again after 5 seconds; the change is logged once (§12.10) and shown in
  `/ready` (`bars`) and the `bars_source_ok` gauge. kunlun-data's own readiness and its other work are unaffected.
- `sqlite_file` opens up to `[query] max_concurrent` read-only connections (`mode=ro`, `query_only`); kunlun-quote stays
  the only writer of its file.
- The page query uses the bar table's primary key: bars wholly inside `[from, to]` and after the cursor, in ascending
  order of their end, complete ones only unless the request asks for the forming bar. A symbol that never had a bar is
  `unknown_symbol`; a range without bars (a weekend, the lunch break) is an empty `ok` page.

### 12.13 `[system_store]` (kunlun-system's Store, K28)

kunlun-system sends each change of its domain (users, funds, accounts, the fund-bank ledger and its projections,
directory publications and acknowledgments, audit rows) as one write set over K28 (`0x18`, one at a time) and reads
with the `system_*` data queries (`0x11`), both on the `[ingest]` listener. kunlun-data checks every write set against
the table catalog of `kunlun-system-schema`, commits it in one transaction, and answers only then; one task serves the
writes and the queries in order. With `[system_store.database] backend = "sqlite"` a local file is the primary; with
`mysql` the database `kunlun_system` on a remote MySQL server is the primary (the remote MySQL primary), and a local SQLite buffer takes the write sets while the remote primary
is unreachable or slow and replays them in order once it answers again. On by default.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Serve K28 and the `system_*` queries; `false` gives them error replies |
| `allowed_peers` | IP array | `["127.0.0.1", "::1"]` | Sources allowed to use the store (kunlun-system runs on this host); others get an error reply ("peer not allowed"). An empty list allows every source |
| `buffer_path` | Path | `""` = `{data_dir}/system-buffer.sqlite3`; template `"${KUNLUN_SYSTEM_DB_BUFFER_PATH:-./data/data/system-buffer.sqlite3}"` | SQLite buffer of the `mysql` backend, relative to the working directory; queryable, emptied after each replay. **Never delete it** while it holds rows |
| `nas_write_timeout_ms` | Integer (milliseconds) > 0 | `3000` | A commit on the remote primary without an answer for this long goes to the buffer instead |
| `start_wait_ms` | Integer (milliseconds) > 0 | `5000` | At start, how long the store waits for the remote primary before it buffers |
| `probe_interval_ms` | Integer (milliseconds) > 0 | `5000` | Interval of the probes of the remote primary while buffering, and of its reconnects |
| `replay_batch` | Integer > 0 | `50` | Write sets per transaction on the remote primary while the buffer is replayed (a write set is never split) |
| `check_retry_ms` | Integer (milliseconds) > 0 | `60000` | Pause after a failed storage check or a write set the remote primary refused, before the replay and the check run again |
| `alert_after_ms` | Integer (milliseconds) > 0 | `1800000` | Buffering longer than this logs one error (`data.system: buffer.long`) |
| `max_write_set_bytes` | Integer (bytes), 1..=67108864 | `4194304` (4 MiB) | Largest K28 request; a larger one is refused with 9203 |
| `query_timeout_ms` | Integer (milliseconds) > 0 | `4000` | Time a `system_*` query may take; a slower one is answered `unavailable` |

- **Write answers**: `committed` or `duplicate` (the `write_set_uid` is already stored) with `durable` = `nas`,
  `buffer`, or `sqlite`; `rejected` with 9201 (an older writer epoch: another kunlun-system opened the store since),
  9202 (`prev_seq` is not the store's head), or 9203 (outside the catalog, unbalanced postings, another schema
  version, a permanent database error, malformed or oversized); `not_ready` while starting (nothing written). Every
  `open` raises the writer epoch.
- **Modes**: `starting`, then `sqlite` (local primary), or `direct` (remote MySQL primary) → `buffered` (remote primary unreachable, timed out, or
  its pool withdrawn) → `replaying` → `direct` once the buffer is replayed and the storage check passed. While
  buffering, queries are answered from the buffer only and flagged incomplete (`complete = false`, `partial = true`):
  a kunlun-system that starts then stays degraded until the remote primary can be read.
- **Storage check** after a replay: the sequence on the remote primary is contiguous, the postings balance, and the remote primary's head equals the
  store's head and is not behind the watermark (which shows a remote primary restored from a backup). A failure (`last_check = "mismatch"`,
  `data.system: check.mismatch`) makes kunlun-system block its store (E9200); kunlun-data keeps buffering and checks
  again every `check_retry_ms`.
- **Watermark** `{data_dir}/system-store-watermark.json` (`mysql` backend): the highest sequence confirmed on the remote primary
  and the writer epoch, so that a restart without the remote primary continues the sequence and a remote primary restored from a backup is detected.
- **Observability**: `/ready` carries `system_store` (`enabled`, `mode`, `nas`, `backend`, `target`, `buffer_path`,
  `since_us`, `reason`, `epoch`, `head_seq`, `publication_head`, `buffer_sets`, `buffer_rows`, `buffer_oldest_us`,
  `last_replay_us`, `replayed_to_seq`, `last_check`); it never affects readiness. `/metrics` (prefix `kunlun_data_`)
  has the gauges `system_store_enabled`, `system_store_open`, `system_store_buffering`, `system_store_replaying`,
  `system_store_nas_up`, `system_store_epoch`, `system_store_head_seq`, `system_store_buffer_sets`,
  `system_store_buffer_rows`, `system_store_check_mismatch` and the counters `system_store_requests_total{op,result}`,
  `system_store_queries_total{kind,result}`, `system_store_refused_total`, `system_store_committed_total{durable}`,
  `system_store_buffer_starts_total`, `system_store_replayed_total`, `system_store_checks_total{result}`. Log events
  start with `data.system:` (`buffer.start`, `nas.back`, `replay.done`, `check.mismatch`, `buffer.long`, …).
- A failed migration of `kunlun_system` stops kunlun-data with exit code 6, like one of the main database; kunlun-system's
  launcher does not restart it.

### 12.14 `[system_store.database]` (Database `kunlun_system`)

Only kunlun-data reads the `KUNLUN_SYSTEM_DB_*` variables. The schema (tables, migrations for MySQL and SQLite) comes
from `libs/kunlun-system-schema` and is applied at startup like that of §12.2; `db-check` checks the main database
only, and `/ready` (`system_store`) shows the state of this one.

| Key | Type | Default | Template | Description |
|---|---|---|---|---|
| `backend` | `"sqlite"` or `"mysql"` | `"sqlite"` | `"${KUNLUN_SYSTEM_DB_BACKEND:-sqlite}"` | `sqlite`: a local primary file, no remote MySQL. `mysql`: the remote MySQL primary with the buffer of §12.13 |
| `host` | String | `"127.0.0.1"` | `"${KUNLUN_SYSTEM_DB_HOST:-127.0.0.1}"` | MySQL host name or IP address |
| `port` | Integer 1..=65535 | `3306` | `${KUNLUN_SYSTEM_DB_PORT:-3306}` | MySQL port |
| `name` | String | `"kunlun_system"` | `"${KUNLUN_SYSTEM_DB_NAME:-kunlun_system}"` | MySQL database |
| `user` | String | `"kunlun_sys"` | `"${KUNLUN_SYSTEM_DB_USER:-kunlun_sys}"` | MySQL user; it needs DML and DDL rights on `kunlun_system` only |
| `password` | String | Empty | `"${KUNLUN_SYSTEM_DB_PASSWORD:-}"` | MySQL password; with the `mysql` backend it must be set and follow the rules of `[database] password`; unread by `sqlite`. Never logged |
| `ssl_mode` | As `[database] ssl_mode` | `"required"` | `"${KUNLUN_SYSTEM_DB_SSL_MODE:-required}"` | MySQL connection encryption |
| `sqlite_path` | Path | `""` = `{data_dir}/system.sqlite3` | `"${KUNLUN_SYSTEM_DB_SQLITE_PATH:-./data/data/system.sqlite3}"` | SQLite primary of the `sqlite` backend, relative to the working directory |
| `max_connections` | Integer ≥ 1 | `4` | | MySQL pool size |
| `acquire_timeout_ms` | Integer (milliseconds) ≥ 1 | `3000` | | Upper bound for opening a connection, acquiring one, or a health check |
| `health_check_interval_ms` | Integer (milliseconds) ≥ 1 | `5000` | | Interval of the MySQL health checks while connected |
| `run_migrations` | Boolean | `true` | | `true`: apply pending migrations at startup. `false`: only verify them; a missing one stops kunlun-data with exit code 6 |

Reconnects back off from 500 ms to 10 s. Creating the database and its account on the remote MySQL primary, backups (the MySQL server of `deploy/mysql/` has no
binary log), and the SQLite files: [deployment](deployment.md).

### 12.15 `[instruments]` (Where Instrument Master Queries Read)

The instrument master queries (`cna_instrument_days`, `cna_instruments`) read kunlun-quote's daily instrument master
(`quote_instrument_day`, `quote_cna_instrument`, §14.17): the gateway's instrument pages over K23 and kunlun-system's
`instrument.days` and `instrument.list` over K12. They share `[query]`'s turns and time limit and `[ingest]
allowed_peers`. Protocol: [internal protocols §11.5](protocols/internal.md).

| Key | Type | Default | Description |
|---|---|---|---|
| `source` | `"none"`, `"mysql_cross_db"`, or `"sqlite_file"` | `"none"`; template `"sqlite_file"` (`deploy/compose` template `"none"`) | As `[bars] source` (§12.12), with the same grant: `none` answers every instrument query `unavailable` (the gateway passes it on, kunlun-system answers E4004 `not_available`) |
| `database` | SQL name | `"kunlun_quote"`; template `"${KUNLUN_QUOTE_DB_NAME:-kunlun_quote}"` | kunlun-quote's database (`mysql_cross_db`) |
| `sqlite_path` | Path | `"./data/quote/quote.sqlite3"`; template `"${KUNLUN_QUOTE_DB_SQLITE_PATH:-./data/quote/quote.sqlite3}"` | kunlun-quote's SQLite file (`sqlite_file`), relative to the working directory |
| `required_schema_version` | Integer ≥ 1 | `4` | Lowest version of kunlun-quote's schema the queries understand; its instrument tables exist from version 4 on |
| `migrations_table` | SQL name | `"_quote_migrations"` | kunlun-quote's migration bookkeeping table |
| `max_rows` | Integer 1..=2000 | `2000` | Most rows of one page (a query's `limit` 0 means 1,000); the gateway's byte budget may cut a page shorter |

- The store is checked like the bar store (before the first query, after a failure, again after 5 seconds) and shown
  in `/ready` as `instruments` (`source`, `ok`, `schema_version`, `reason`) and in the `instruments_source_ok` gauge;
  kunlun-data's own readiness is unaffected.
- Each page reads its header and its rows in one read transaction, so a publication between them never gives a mixed
  page. `cna_instrument_days` answers the newest 31 headers. Rows stored at another price scale are converted to 2.

---

## 13. position (`position.toml`)

kunlun-position books every execution report reply copies to it (K14) into positions and computes their PnL at five levels (total, fund, account, symbol, order) per market and currency; it marks positions with quotes pushed by kunlun-quote (K18) or last trades, recovers reports it missed from reply's FIX log, exports every figure to kunlun-data (K17), reads kunlun-data's 5-minute bars for the daily price ranges of its max drawdown (K23, §13.18), and answers client position queries (K15) and kunlun-system's PnL queries (K27). It also keeps the clients' trading targets (K15 target changes and query kind 8, §13.16) and answers their cash (query kind 9). With `[directory]` it also books the fund-bank transfers of kunlun-system's daily directory into its accounts' cash and lots (K26, §13.15). Every section rejects unknown keys; all template values match program defaults except where the tables say otherwise. Rates are decimal strings (`"0.001"`), never TOML floats.

```text
kunlun-position [--config <path>]
```

Local files under `[position] data_dir`:

```text
{data_dir}/
  {YYYYMMDD}/position.wal, position.snapshot   state of each FX trading day ([position] wal_day_market)
  eod/{market}/{YYYYMMDD}.jsonl, .summary.json  end-of-day export: every lot and every node's final figures
  eod/{market}/{YYYYMMDD}.r{N}.jsonl            revision N of a corrected day (late fill, corrected close)
  dead_letter/{UTC YYYYMMDD}.jsonl              input that could not be booked (error-codes.md §8)
  directory-funding.json                        the newest applied funding publication ([directory] last_applied)
  calendar/cna.json, cna_holidays.generated.txt the last trading calendar from kunlun-quote ([calendar] cache_dir, §13.17)
```

Relative paths: `[position] instruments`, `[marks] manual_file`, `[opening] file`, `[targets] holidays_file`, and `[quote] file` and `watchlist_file` are relative to the directory of `position.toml`; `[position] data_dir` and `[reconcile] fix_log_dir` are relative to the working directory, like reply's `logs_dir`; `[calendar] cache_dir` is relative to `[position] data_dir`.

### 13.1 `[position]`

| Key | Type | Default | Description |
|---|---|---|---|
| `data_dir` | Path | `"./data/position"` | WAL, snapshots, end-of-day exports, and dead letters |
| `wal_day_market` | `fx` or `cna` | `"fx"` | Market whose trading day names the daily state directory |
| `snapshot_interval_ms` | Integer (milliseconds) ≥ 1 | `60000` | Snapshot interval; snapshots are also written at every rollover and at shutdown |
| `verify_interval_ms` | Integer (milliseconds) | `60000` | Check of the fund and total rollup against the accounts, and of the invariants; `0` checks only at rollovers. Mismatches are counted in `rollup_mismatch_total` and `invariant_violations_total` (alert on any) |
| `dedup_keep_days` | Integer ≥ 1 | `3` | Trading days of ExecIDs and report keys kept to recognise duplicates |
| `keep_fill_days` | Integer < `dedup_keep_days` | `2` | Calendar days the books of ended days are kept: a late fill of such a day is booked on it and carried forward to today, with a new end-of-day revision; an older one is dead-lettered (`late_fill_expired`). Also the window of FIX-log dates read back (`keep_fill_days + 1`) |
| `keep_order_days` | Integer ≥ 1 | `1` | Trading days with orders whose finished orders `/admin/orders` keeps |
| `keep_wal_days` | Integer ≥ 1 | `3` | Daily state directories kept, the current one included; with `[data_export]` a directory is removed only after kunlun-data acknowledged its fills |
| `wal_initial_mb` | Integer 1..=4096 | `64` | Initial size of a daily WAL file; it doubles when full |
| `wal_fsync_interval_ms` | Integer (milliseconds) ≥ 1 | `200` | WAL flush interval |
| `metrics_interval_ms` | Integer (milliseconds) | `10000` | Interval of the `position.metrics:` log line; `0` disables it |
| `instruments` | Path | `""`; template `"../instruments.toml"` | Instrument master: the price scale of instruments that set one (average prices use price scale + 4 places), and the enabled instruments `[quote] include_instruments` polls. Empty: market parameters only |

### 13.2 `[intake]` (K14 and K15 Listener)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9120"` | Listener for reply's report copies (K14), dispatch's client position queries and target changes (K15, `0x12` and `0x19`), and kunlun-system's PnL queries (K27); bound only after recovery. Must match reply and dispatch `[position_link] addr` and system `[launcher.position] probe_addr`. Bind failure: exit code 4 |
| `allowed_peers` | IP array | `["127.0.0.1"]` | Permitted sources; an empty array permits all (a warning is logged). K14 payloads from other sources are dead-lettered (`peer_not_allowed`), K15 queries and target changes refused |
| `queue_capacity` | Integer ≥ 1 | `65536` | Payloads waiting for the intake worker |

### 13.3 `[admin]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9121"` | Admin HTTP, read-only; keep it on loopback (§13.14). Bind failure: exit code 4 |

### 13.4 `[charges]`, `[charges.markets.fx]`, `[charges.markets.cna]`, `[charges.ccy_dp]`

Fee and tax are two separate charges of every fill, each market with its own rules, computed when the fill is booked and recorded with it. Each charge is `notional × rate`, rounded **up** to the currency's minor unit once. Opening charges stay in the cost of the lot and are released proportionally (rounded down, the last part takes the remainder) as it is closed; closing charges are deducted from the realized PnL; unrealized PnL does not anticipate them.

| Key | Type | Default | Description |
|---|---|---|---|
| `[charges] source` | `config` | `"config"` | Charges from the rules below; `report` is refused at load time (exit code 2), because the report dialect carries no charge fields |
| `[charges] basis` | `per_fill` | `"per_fill"` | Computed for every fill |
| `[charges] rounding` | `ceil` | `"ceil"` | Rounded up to the minor unit |
| `[charges.markets.<fx\|cna>] fee` | `{ rate = "…", side = "both\|buy\|sell" }` | `{ rate = "0.001", side = "both" }`; template cna `rate = "0.00025"` | Fee rule; `rate` in `[0, 1]` with at most 10 decimals, `side` defaults to `both` |
| `[charges.markets.<fx\|cna>] tax` | Same | `{ rate = "0", side = "both" }`; template cna `{ rate = "0.0005", side = "sell" }` | Tax rule |
| `[charges.ccy_dp] <CCY>` | Integer 0..=10 | ISO 4217 (JPY 0, KWD 3, most 2) | Minor-unit decimal places per currency |

A market without its table uses the defaults (fee 0.1% on both sides, no tax). The startup log line `position.app: started … charges.source=config …` shows the rules in use.

The templates (`configs/dev/position/position.toml`, `deploy/compose/position/position.toml`) set A-shares to the costs of SSE and SZSE ordinary shares:

| Charge | Rule | Made of |
|---|---|---|
| `fee` | `{ rate = "0.00025", side = "both" }` | Broker commission (commonly 0.01%–0.03%) and transfer fee 0.001%; the exchange handling fee (0.00341%) and the CSRC fee (0.002%) are part of the commission, not charged again |
| `tax` | `{ rate = "0.0005", side = "sell" }` | Stamp duty 0.05%, on sales only |

A buy costs 0.025% and a sale 0.075%, so a round trip costs 0.10% (10 bps), slippage and market impact not included. Charges are fixed when a fill is booked: new rules apply to later fills only, and lots already open keep their opening fee and tax.

### 13.5 `[currency_overrides]`

`SYMBOL = "CCY"` pairs: the currency of a symbol whose default does not apply (A-shares CNY; FX pairs their quote currency, for example `USD` for `EURUSD`, `JPY` for `USDJPY`). Figures are kept per (market, currency) and never converted.

### 13.6 `[marks]`

Mark priority, per symbol: manual mark → fresh quote (§13.7) → last trade (latest transaction time) → previous close (frozen at the rollover, else the quote's previous close) → average price of opening lots.

| Key | Type | Default | Description |
|---|---|---|---|
| `manual_file` | Path | `"marks.toml"` | Manual marks, relative to `position.toml`; reloaded when its modification time changes; `""` = none |
| `manual_reload_ms` | Integer (milliseconds) ≥ 1 | `5000` | Check interval of the file |
| `max_deviation_pct` | Integer (whole percent) | `0` | Largest distance of a trade price from the previous close for it to become the mark; `0` accepts every trade price. Refusals: `mark_refused_total` |

Manual-mark file (`marks.toml`):

```toml
[[mark]]
market = "cna"
symbol = "600519"
price = "1700.00"
```

### 13.7 `[quote]` (K18)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Receive quotes; off: marks come from the manual file, trades, and closes only; the poll list is still kept and shown |
| `source` | `subscribe`, `service`, or `file` | `"subscribe"` | `subscribe`: the poll list is subscribed at kunlun-quote at `addr`, which pushes every new or changed bar (K18, [internal protocols](protocols/internal.md)). `service`: `0x14` queries of kunlun-quote every `poll_interval_ms` (alternative mode, never subscribes). `file`: the quotes file (development stand-in) |
| `addr` | `host:port` | `"127.0.0.1:9130"`; template `"${KUNLUN_ORDER_HOST:-127.0.0.1}:9130"` | kunlun-quote `[listener] bind` on the order host; required with `subscribe` and `service` |
| `subscriber` | String, 1–32 characters without spaces | `"position"` | `subscribe`: subscriber name on quote's `[registry.subscribers]` allowlist |
| `resync_ms` | Integer (milliseconds) > 0 | `60000` | `subscribe`: interval of the reconciling `sync` of the whole list, which also repairs lost pushes; not a lease |
| `file` | Path | `"quotes.toml"` | Quotes file of `source = "file"`, relative to `position.toml`; read again when it changes; a missing file behaves like a service outage |
| `watchlist_file` | Path | `"quote_watchlist.toml"` | Symbols always on the list, relative to `position.toml`; reloaded when it changes; `""` = none |
| `include_instruments` | Boolean | `false` | Also list every enabled instrument of `[position] instruments` (which must then be set). With `subscribe` every one of them is fetched by kunlun-quote all day; keep it `false` |
| `poll_interval_ms` | Integer (milliseconds) ≥ 1 | `3000` | `service`, `file`: poll interval (a slow poll delays the next one). Every source: interval of the engine's quote check (watchlist reload, linger time, quotes turning stale) |
| `max_symbols_per_request` | Integer 1..=500 | `500` | `service`, `file`: symbols per request; the list is polled in chunks, one request at a time |
| `request_timeout_ms` | Integer (milliseconds) ≥ 1 | `1000`; template `3000` | Limit per request; with `subscribe`, per control request (a silent connection is noticed this way) |
| `stale_ms` | Integer (milliseconds); ≥ `poll_interval_ms` for `service` and `file` | `30000` | A quote without a freshness deadline that is not received again for this long is no longer the mark |
| `poll_linger_ms` | Integer (milliseconds) | `0` | A symbol nobody holds stays on the poll list this long after its last fill; `0` = until its market's rollover |

The poll list is every symbol any account holds, every symbol traded on its market's current day, the watchlist, and (optionally) the instruments; `GET /admin/quote/watchlist` shows it, with each symbol's subscription state (`active`, `pending`, `unknown`, or `refused` with its code) under `subscribe`.

With `source = "subscribe"` the poll list **is** the subscription: a symbol joining the list is `add`ed, one leaving
it is `remove`d, and after a restart (or a reconnect, or a restart of kunlun-quote) the first request is a `sync` of
the whole list, which also removes whatever left the list meanwhile. Subscriptions last at kunlun-quote while position
is stopped. Freshness:

- A pushed or answered quote carries `fresh_until_us`: it is the mark until that time (also through the lunch break
  and the night, which the deadline covers), unless it is reported `stale`. Only a quote without a deadline uses
  `stale_ms` since it was received.
- A `market_state` notice extends the deadlines of the market's quotes (never shortens them); `source_degraded` makes
  them stale at once until bars arrive again. A lost connection does not make quotes stale: each stays the mark until
  its deadline, then marks fall back to the last trade.
- A final bar that ends the day's last session also gives the official close of the day.
- FX symbols are sent too; kunlun-quote refuses them (`4007`, shown as `refused`).

The channel is `[redundant_channel.overrides.position_quote]` (§13.13).

```toml
# quote_watchlist.toml: one list per market
fx = ["EURUSD", "USDJPY"]
cna = ["600519"]
```

```toml
# quotes.toml (source = "file"); every price is optional
[[quote]]
market = "cna"
symbol = "600519"
last = "1710.00"
bid = "1709.99"
ask = "1710.01"
prev_close = "1700.00"
close = "1712.00"           # official close of trading_day, once the market closed
status = "normal"           # normal (default), halted, no_trade, stale, unknown
trading_day = 20261030      # default: the market's trading day at the time of the fetch
ts_us = 1793334000000000    # default: the file's modification time
```

### 13.8 `[data_export]` (K17)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Send every record to kunlun-data, every change of a client's target included (`target_events`, table `position_target_event`); off: no database copy (the WAL directories are then kept for `keep_wal_days` only) |
| `addr` | `host:port` | `"127.0.0.1:9110"` | kunlun-data `[ingest] bind` |
| `max_send_bytes` | Integer (bytes) | `4194304` | Payload limit; at least 16 KiB and at most the `position_data` channel's `outbox_high_water_bytes` |
| `max_batch_rows` | Integer ≥ 1 | `5000` | Records per payload |
| `pnl_flush_ms` | Integer (milliseconds) ≥ 1 | `1000` | Nodes changed by fills (and the marks that moved) are sent at this interval |
| `mark_refresh_ms` | Table per level (milliseconds) ≥ 1 | `{ total = 1000, fund = 1000, account = 1000, symbol = 5000, order = 60000 }` | Nodes changed only by a mark are sent at most this often; raise `symbol` and `order` first if the database cannot keep up |
| `history_interval_ms` | Integer (milliseconds) | `60000` | History samples of every node of `history_levels`; `0` = none |
| `history_levels` | Array of `total`, `fund`, `account`, `symbol`, `order` | `["total", "fund", "account", "symbol"]` | Levels sampled into `position_pnl_history` |
| `history_buffer_max` | Integer | `200000` | History records waiting to be sent; beyond it the oldest are dropped and counted (`export_history_dropped_total`) |

The channel is `[redundant_channel.overrides.position_data]`: always cumulative, one slot unless configured; template outbox 256 MiB. While kunlun-data is down the engine keeps computing: fills and target changes wait in the WAL and the latest figures of each node in memory, and everything is sent once it is back. Target events are read from the WAL in order with the fills, under the same cursor, which moves on only once kunlun-data acknowledged them.

### 13.9 `[reconcile]` (Reading Back reply's FIX Log)

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Recover reports position missed on K14 from reply's FIX log |
| `fix_log_dir` | Path | `"./logs"` | reply's FIX-log root (`{fix_log_dir}/{UTC YYYYMMDD}/reply-fix.log`): reply's `[fix_log] dir`, which defaults to `[reply] logs_dir`. Relative to the working directory: **run position on reply's host in reply's working directory**, or use an absolute path |
| `interval_ms` | Integer (milliseconds) ≥ 1 | `60000` | Periodic pass; passes also run at startup (before the listener binds) and whenever a copy shows a gap |
| `on_reply_seq_gap` | Boolean | `true` | A K14 copy whose `reply_seq` skips numbers starts a pass and waits for it |
| `on_cum_gap` | Boolean | `true` | A fill whose tag 14 differs from the order's known cumulative quantity plus tag 32 starts a pass and waits for it |
| `gap_wait_ms` | Integer (milliseconds) ≥ 1 | `2000` | Longest wait of such a report; afterwards it is booked and the missed ones rebuild their track in ExecID order when they arrive (`reconcile_gap_timeouts_total`) |

Rollovers of a market wait while a pass runs (`rollovers_deferred_total`). `GET /admin/reconcile` shows the settings, the running and last pass, the report held, the read offsets per UTC date, and the kept ended days with their end-of-day revision.

### 13.10 `[rollover]`

| Key | Type | Default | Description |
|---|---|---|---|
| `day_check_interval_ms` | Integer (milliseconds) ≥ 1 | `1000` | Trading-day check interval |
| `grace_ms` | Integer (milliseconds) | `300000` | A market rolls to its next trading day `grace_ms` after its `day_cutoff` (a fill of the next day rolls it at once) |

At a rollover the close of each symbol is frozen (manual mark → the quote's official close of the ending day → the current mark), the end-of-day export is written and sent, and the lots carry over as the next day's opening lots.

### 13.11 `[opening]`

| Key | Type | Default | Description |
|---|---|---|---|
| `file` | Path | `""` | Opening lots to import once per file content, relative to `position.toml`; every account starts flat otherwise |

```toml
[[lot]]
full_account = "A0010000001"
market = "cna"
symbol = "600519"
trade_class = "cash"        # optional, default cash
open_day = 20261029         # before the market's current trading day
qty = 1000                  # signed: negative for a short lot
px = "1700.00"
fee = "1.70"                # optional unreleased opening fee, default 0
tax = "0"                   # optional unreleased opening tax, default 0
```

### 13.12 `[markets.fx]` and `[markets.cna]`

The same keys and values as account and order (§1.7.4): position decides trading days with them, and must agree with order on `timezone` and `day_cutoff`, because ExecIDs carry order's trading date.

### 13.13 `[logging]`, `[shutdown]`, and `[redundant_channel]`

See §1.7.1–§1.7.3. Template `[shutdown] grace_ms = 3000`: on SIGTERM position stops intake and queries, the quote poller, and the reconciler, writes its final snapshot, drains the export for up to `drain_ms`, then stops the admin interface. Channel labels: `position_intake` (K14/K15 server acknowledgment batching), `position_data` (K17, always cumulative), `position_quote` (K18, always cumulative; one slot unless configured, template `2` because kunlun-quote runs on the order host), `position_bars` (K23, always cumulative; one slot unless configured).

### 13.14 Admin Endpoints and Metrics

| Path | Description |
|---|---|
| `/health`, `/ready` | Liveness; readiness (503 `recovering` until the state is recovered and the listener bound) |
| `/metrics` | Prometheus counters (`kunlun_position_` prefix) and gauges |
| `/admin/pnl?level=total\|fund\|account\|symbol\|order` | PnL rows of one level, every level but `order` with the drawdown of its node at the current mark (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`, and on symbol rows `ended_mdd`, `ended_round_pnl`; `null` while the node has none; [architecture §4.6](architecture.md#46-positions-and-pnl)), the total, fund, and account rows with the summary of their day (`cash`: `transfers`, `flows`, `cash` of their accounts, `null` without a cash record; `intraday_sum`: `realized`, `unrealized`, `partial` of their tracks' day's fills; `session`: whether the trading day is a trading day by the calendar of §13.17), and `drawdown_basis` (`0` windows of the closes only, `1` with the daily price ranges, §13.18); filters `fund`, `account`, `symbol`, `market`, `ccy`, and `active_only=true` (the symbol level keeps the tracks with a quantity, a fill, a fee, or a tax on their day, or a round that ended on it) |
| `/admin/positions`, `/admin/lots` | Symbol rows (position, cost, average prices, lots, `fifo_rev`, the round, and the drawdown fields of `/admin/pnl`) with `drawdown_basis`, FIFO lots; same filters |
| `/admin/orders[?day=YYYYMMDD]` | Orders of the current trading days with their figures, and the kept finished ones |
| `/admin/marks`, `/admin/quote/watchlist` | Each symbol's mark, source, and time with every source's price, and its price range of the market's current trading day so far (`day_range`: `low`, `high`, `bars`; `null` without a bar); the poll list with each symbol's subscription state. Both carry `quote`: the source and its statistics, and with `subscribe` the subscription (`subscriber`, `addr`, `link_up`, `synced`, `paused`, `refusal`, `server_epoch`, `next_push_seq`, desired and active counts, syncs, gaps, dropped pushes, the last error and answer, and per market the state, `fresh_until_us`, `cycle_s`, `degraded`, `session_closed_day`, `non_trading_day`) |
| `/admin/eod?market=cna&day=YYYYMMDD[&revision=N]` | End-of-day export (newest revision by default); its PnL lines carry the drawdown fields at the day's close and its total, fund, and account lines the summary of the day (`cash`, `intraday_sum`, `session`); the summary carries `session` |
| `/admin/export`, `/admin/reconcile` | Export cursor and state; FIX-log read-back state |
| `/admin/funding[?account=<full_account>]` | Each account's cash per currency booked from the directory's transfers (§13.15): `transfers`, `flows` of A-share fills, `cash`, open buy orders (`orders`), FX `margin`, `recallable`, and the transfers answered |
| `/admin/targets[?account=<full_account>]` | The clients' trading targets (§13.16): `enabled`, `max_amount`, `max_per_account`, the trading calendar of the target day (`calendar`, §13.17), the target day a change of an A-share symbol made now gets (`target_day.cna`), the number of `active` targets, and every key ever changed (`keys`: `account`, `market`, `symbol`, `rev`, the `active` target, `in_force` while its day is not over, the `last` event, and the `last_expire`) |

Every body has `as_of_us` and each market's trading day; amounts are decimal strings; reads run inside the engine and answer 503 after 5 s. Counters worth alerting on: `rollup_mismatch_total`, `invariant_violations_total`, `late_fills_expired_total`, `fixlog_unrecoverable_total`, `wal_append_failed_total`, `snapshot_failed_total`, `export_failures_total`, `reconcile_gap_timeouts_total`; the dead-letter reasons are in `dead_letter_reason_total{reason}`. Others: reports and fills (`reports_*`, `fills_*`, `late_fills_*`, `fifo_recalcs_total`, `eod_revisions_total`, `remarks_total`), export (`export_*`), quotes (`quote_*`), read-back (`reconcile_*`), client queries (`client_queries_total`, `client_query_errors_total`, the latter also counting refused target changes), targets (`target_*_total`, `export_targets_sent_total`, §13.16); `quote_pushes_total` counts answers the subscription handed in on its own (pushed bars and notices, control answers); gauges `export_in_flight`, `export_buffered_records`, `quote_poll_symbols`, `quote_fresh_symbols`, `quote_subscription_up` (1 while kunlun-quote answers the subscription's control requests), `reconcile_running`, `reconcile_pending_bytes`, `targets_active`, `calendar_version` (§13.17), `ready`.

### 13.15 `[directory]` (Daily Directory, K26) and kunlun-system's Queries (K27)

The `funding` view of kunlun-system's daily directory (§7.13): the pending allocations and recalls of cash and A-shares
between fund banks and accounts. Enabled, position subscribes at kunlun-system once its state is recovered,
restoring `last_applied` first, and decides every transfer of a publication it has not decided yet: an allocation adds
cash, or opens one lot `XFER-{txn_uid}-{n}` per bank batch at the transfer's cost basis (at the batch's cost for a
transfer without one); a recall takes back the recallable cash (cash minus open buy orders minus unrealized FX losses)
or the sellable shares, in full, in part (`partial_policy = "allow"`), or not at all, closing the shares at the cost
basis (with their realized PnL and FIFO matches `RECALL-{txn_uid}`) or, without one, at their own cost. Each decision is written to the WAL (record `0x0B`) and synced before the acknowledgment
(`0x07`) carries it in `txn_results`; a repeated transfer gets its stored answer. Disabled, position books no
transfer.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Use the directory |
| `system_addr` | `host:port` | `"127.0.0.1:7777"` | kunlun-system `[system] bind` |
| `last_applied` | Path | `""` = `{data_dir}/directory-funding.json` | The newest applied publication, relative to the working directory |
| `request_timeout_ms` | Integer (milliseconds) | `3000` | Time to wait for the answer to a subscription |
| `retry_interval_ms` | Integer (milliseconds) | `1000` | First wait after a failed subscription; it doubles up to 30 s |

Channel parameters come from `[redundant_channel.overrides.system]` (§1.7.3).

kunlun-system's queries (K27, `0x17`: `pnl`, `lots`, and `cash`, each limited to the funds of the asking manager
session) arrive on the `[intake]` listener and are answered from the engine on their own tasks, like client position
queries; no section configures them. They are counted in `system_queries_total` and `system_query_errors_total`.

### 13.16 `[targets]` (Client Trading Targets)

A client may keep one trading target per account and symbol: a side and an amount to trade on one trading day, the
target day ([client protocol §4.10 and §7.9](protocols/client-v1.md#79-targets)). dispatch forwards each change
(`TargetSet`, `0x14`) over K15 as `[0x19][u64 session_id][TargetSet]` (§3.10); position decides it on its engine,
writes it to the WAL (record `0x0C`), syncs the WAL, and only then answers with one `QueryResponse` carrying the
symbol's target row. Query kind 8 answers one row per symbol the account holds (any trade class, flat ones included)
or has an active target for, with the day's buy and sell totals of the symbol; query kind 9 answers the account's cash
per currency, figured like kunlun-system's `cash` query (K27). The snapshot keeps every key ever changed (version,
active target, last event, last expiry), so versions survive restarts and a replay of the WAL rebuilds the same book.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` | Keep and answer targets; off: a `TargetSet` and a query of kind 8 are answered with status `4004` and nothing is written (query kind 9 is answered either way) |
| `max_amount` | Amount (decimal string) | `"10000000000"` | Largest target amount, in currency units; greater than 0 and less than 10^28. A larger amount is answered `5014` |
| `max_per_account` | Integer 1..=10000 | `200` | Most active targets of one account on one target day; a set that would add one more is answered `5014` (replacing an active target does not add) |
| `holidays_file` | Path | `""`; template `"../quote/cna_holidays.txt"` | A-share holidays of the target day (holiday-file format, §11), relative to `position.toml`; with `[calendar] source = "quote"` only for the years kunlun-quote's calendar does not cover (§13.17). Empty: the trading weekdays alone. When set, it must exist and parse: it is read at startup, and a bad file stops startup with exit code 2 |

**Target day** (A-shares, `[markets.cna]` of §13.12, in market local time):

| Situation | Target day |
|---|---|
| A trading day, before the latest `end` of `sessions` (15:00 by default) | That day |
| A trading day at or after that end, a weekend, or a holiday | The next trading day |
| `sessions = []` | Every trading day, all day, that day |
| No trading day within 366 days | The next trading weekday, logged as `position.targets: calendar.exhausted` |

A trading day is a day of `trading_weekdays` that the calendar of §13.17 does not list as a holiday. The day is
never earlier than the market's trading day in the engine (a rollover held back by a FIX-log pass, or one done early by
a fill of the next day, decides). It is decided when the change arrives and recorded with it; replaying the WAL never
consults the clock.

- **Versions**: every key (account × market × symbol) has a version `rev`, raised by every set, clear, and expiry. A
  change names the version it was based on (`base_rev`); a change based on any other version is answered `5013`
  (`target_conflict`) with the current row, and the same change sent again after it was applied is answered `0`
  without a second record.
- **Refusals**: `5014` (`target_rejected`) for a market other than A-shares or a symbol that is not an A-share code,
  an amount above `max_amount`, or one target too many; the reason is only in the log (`position.targets: rejected …
  rsn=…`). `6000` when the WAL record cannot be written or synced, or the engine does not answer within 5 s.
- **Expiry**: when a market rolls to a later trading day, each active target of an earlier day ends with an `expire`
  record (after the `Rollover` record) carrying the buy and sell totals of its day, taken before the books roll; all
  0 when the market never was on that day (the service was down through it). A late fill that changes the totals of
  an ended day still kept (`[position] keep_fill_days`) writes a `revise` record with the new totals: same `rev`,
  revision 1, 2, …. A crash between the rollover and its expiries (or the late fill and its revision) is repaired at
  recovery: `position.app: recovered … targets.restored=N` (0 after a normal stop).
- **Export**: every record (`set`, `clear`, `expire`, `revise`) goes to kunlun-data with `[data_export]` (§13.8) and is
  kept for good in `position_target_event`.
- **Startup**: the banner `position.app: started …` shows `targets.enabled=…` and `targets.holidays="…"`, followed
  by the calendar (§13.17).
- **Logs** (`position.targets:`): `set`, `clear` (info, with `rev`, `day`, `side`, `amount`, `sid`, and
  `request_id`), `conflict`, `expired market=… count=… days=[…] to=…`, `revised` (info), `rejected`, `refused` (a
  K15 payload from a source outside `[intake] allowed_peers` or one that does not decode), `calendar.exhausted`
  (warn), `wal.failed`, `sync.failed`, `apply.failed` (error), and `replay`, `expire`, `answered`, `reply.failed`
  (debug).
- **Metrics**: `target_writes_total` (sets and clears written), `target_replays_total` (answered without a record: a
  change sent again, or a clear without an active target), `target_conflicts_total` (5013), `target_rejects_total`
  (5014), `target_expires_total`, `target_revisions_total`, `export_targets_sent_total`; gauge `targets_active`.
  Refused K15 payloads count in `client_query_errors_total`.
- **Status**: `GET /admin/targets[?account=]` (§13.14).
- **Rollback**: `enabled = false` and a restart: changes and query kind 8 are answered `4004`, positions and query
  kind 9 are not affected. The book stays in the WAL and the snapshot (its targets still expire at rollovers) and is
  served again after a restart with `enabled = true`.

### 13.17 `[calendar]` (Trading Calendar of the Target Day)

Where the A-share holidays of the target day (§13.16) come from. With `source = "quote"` the calendar arrives over the
`[quote]` connection (K18, §13.7, [internal protocols §12](protocols/internal.md)): a subscription
(`[quote] source = "subscribe"`) declares the `calendar` feature, and kunlun-quote answers with its trading calendar
(§14.15) and pushes every change; with `[quote] source = "service"` the first request carries `calendar: true`, and so
does the first one sent once 60 s of engine time have passed since the last answered request that carried it (a
request that fails passes the turn on; while the poll list is empty, a request for the calendar alone, without
symbols, is sent every `[quote] poll_interval_ms` once it is due). Each calendar replaces the one in use at once, so
the next change decides its day with it, and is cached for the next start. With `source = "file"` the holiday file
alone is used and nothing is cached.

| Key | Type | Default | Description |
|---|---|---|---|
| `source` | `"file"` or `"quote"` | `"file"`; template `"quote"` | `file`: `[targets] holidays_file` alone. `quote`: kunlun-quote's trading calendar, the holiday file only for the years it does not cover |
| `cache_dir` | Path, not empty | `"calendar"` | Directory of the cached calendar, relative to `[position] data_dir`: `cna.json` (the snapshot) and `cna_holidays.generated.txt` (the same dates in the holiday-file format) |

The section has no link keys: the calendar uses `[quote] addr` and `subscriber`, and quote's `[registry.subscribers]`
entry `position` needs nothing more.

```toml
[calendar]
source = "quote"
cache_dir = "calendar"
```

| Situation | A-share holidays of the target day | `calendar.origin` |
|---|---|---|
| kunlun-quote sent a calendar | That calendar for the years it covers (`years`; provisional days are holidays), the holiday file for the others | `quote` |
| No calendar from kunlun-quote yet, a valid cache | The cached calendar, merged the same way | `cache` |
| Neither, `[targets] holidays_file` set | The holiday file alone | `file` |
| Neither, no holiday file | None: the trading weekdays alone | `weekdays` |

- **Start**: the holiday file and, with `quote`, the cache are read before the store opens (`position.calendar:
  loaded source=… origin=… version=…`); an unreadable or invalid cache counts as none.
- **Changes**: every calendar kunlun-quote sends is checked (`invalid` otherwise; the one in use stays) and applied
  whatever its version; a version below the one in use logs `position.calendar: version.regressed from=… from.origin=…
  to=…` and is applied anyway. A calendar equal to the one in use (same version and `sha256`) changes nothing
  (`unchanged`, debug). The calendar is then written to the cache (a failure only logs `cache.write.failed`) and
  logged as `applied version=… sha256=… years=[…] holidays=N provisional=N in.use=N origin=quote`.
- **kunlun-quote without a calendar** (its `[calendar]` off, or no version yet) sends none: the cache or the holiday
  file stays in use; with `service`, `position.calendar: unsupported` is logged once until a calendar arrives.
- **Not followed**: with `source = "quote"` but `[quote] enabled = false` or `[quote] source = "file"`, position warns
  `position.calendar: no.link rsn="[quote] enabled = false"` (or `rsn="[quote] source = 'file'"`) `hint="the cache and
  the holiday file are used"` at startup.
- **Status**: the startup banner shows `calendar.source=`, `calendar.link=` (`subscribe`, `service`, or `none`),
  `calendar.origin=`, `calendar.version=`, and `calendar.years=`; `/admin/targets` carries `calendar` = `{ source,
  origin, link, version, sha256, years, provisional, as_of_us, holidays_file, cache_dir, holidays, last_holiday }`
  (`version`, `sha256`, and `as_of_us` are null before any calendar from kunlun-quote or its cache). Gauge
  `calendar_version`: the version of kunlun-quote's calendar in use, 0 while the holiday file or the trading weekdays
  alone decide.
- **Logs** (`position.calendar:`): `loaded`, `applied`, `unchanged`, `version.regressed`, `invalid`, `ignored` (a
  calendar received with `source = "file"`), `cache.write.failed`, `unsupported`, `no.link`.
- **Rollback**: `source = "file"` and a restart return the target day to the holiday file alone.

### 13.18 `[bars]` (Daily Price Ranges of the Max Drawdown, K23)

The max drawdown takes, before every close, the adverse point of the day: the P&L to date at the day's low (long) or
high (short) with the quantity of the close ([architecture §4.6](architecture.md#46-positions-and-pnl)). The day's
range is the lowest low and the highest high of the symbol's 5-minute bars of that trading day. position gets them
from the bars kunlun-quote pushes over the subscription (§13.7, whatever `[bars]` says) and, with `[bars] enabled`,
from kunlun-data's stored bars (K23 `cna_bars`, the `quote_cna_bar` rows kunlun-data reads, §12.12).

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Read bars from kunlun-data: today's bars of every A-share symbol of the poll list at startup and whenever a symbol joins the list, and once the bars of the whole end-of-day history (the rebase below). Off: today's ranges come from the pushed bars alone, and windows measured at the closes only stay so |
| `data_addr` | `host:port` | `""` | kunlun-data `[ingest] bind`; `""` takes `[data_export] addr` (in the templates `127.0.0.1:9110`, kunlun-data on the same host) |
| `request_timeout_ms` | Integer (milliseconds) ≥ 1 | `5000` | Longest wait for the link before a page, and for the page's answer |

The channel is `[redundant_channel.overrides.position_bars]`: always cumulative, one slot unless configured. Reads
never run on the engine task and never stop startup:

- **Today's bars**: pages of the market's current trading day, forming bar included, for every A-share symbol on the
  poll list, once per symbol and day (at startup for the recovered list, then for every symbol that joins it). A read
  that fails logs `position.bars: today.failed day=… symbols=[…] err="…"`; the symbol's range of the day then holds the
  bars pushed from then on. A round of reads logs `position.bars: today day=… symbols=N bars=N`.
- **Rebase** (drawdown basis `0`: a state written before the windows took the daily ranges): at startup, before the
  engine runs and while `/ready` says `recovering`, the complete bars of every symbol of the end-of-day history, from
  its first day to the last day rolled, a page of at most 1,000 bars at a time. With them the windows are measured
  again once and the basis becomes `1`; when the bars cannot be read (kunlun-data unreachable within
  `request_timeout_ms`, a page answered `unavailable`), the basis stays `0` with a warning and the next start tries
  again. The log lines and the checks after a deploy are in [deployment §2.4](deployment.md).
- `/admin/marks` shows each symbol's `day_range` (`low`, `high`, `bars`); `/admin/pnl` and `/admin/positions` show
  `drawdown_basis`. The startup banner shows `bars=<address>` (`-` when off), and `position.bars: data.link addr=…
  slots=… timeout.ms=…` is logged when the channel opens.

---

## 14. quote (`quote.toml`)

kunlun-quote is the market-data service of the order host. Its subscribers (order `order-cna` over K19, position
`position` over K18, the gateway `gateway` over K22) declare which symbols they need; quote reads A-share 5-minute
bars of those symbols from a ranked chain of sources (§14.10; in the templates the `file` source, recorded bars that
reach no network; with the cargo feature `cn-vendor-sources` and configured endpoints, HTTP K-line sources over K21)
on a schedule inside the trading sessions and pushes every new or changed bar to them. A subscription lasts until its subscriber removes it: a disconnect is not a removal, and
the subscriptions are stored, so a restart of quote resumes fetching at once. It also keeps the A-share trading
calendar (§14.15): crawled from the exchanges' holiday notices, stored with every version, and pushed to the
subscribers that declare the `calendar` feature (order over K19, account `account` over K30); its read-only status
answers admin queries (§14.16). With `[markets.cna.instruments]` it builds the daily A-share instrument master
(§14.17) on every trading day, stores it, and tells the subscribers that declare the `instruments` feature (the
gateway) of each version. With `[markets.cna.revise]` (§14.18) the vendor chain serves the session and, after the
close, the exchange's own 5-minute bars (SSE) revise the day's bars of the Shanghai-listed symbols; Shenzhen bars stay
as the chain gave them. Every section rejects unknown keys. The
template `configs/dev/quote/quote.toml` matches the program defaults except where the tables say otherwise; protocol:
[internal protocols](protocols/internal.md).

```text
kunlun-quote [--config <path>]                                    run the service
kunlun-quote --probe-only [--symbol <code>] [--config <path>]     one request to each source of the chain, then exit (0: bars came back from each, 5: otherwise)
kunlun-quote subs list [--subscriber <name>] [--config <path>]    stored subscriptions and each subscriber's last session
kunlun-quote subs remove --subscriber <name> [--symbol <code>] [--market cna|fx] [--config <path>]
kunlun-quote db-check [--config <path>]                           connect to the store once (0: usable, 6: not)
kunlun-quote db-copy [--from <sqlite file>] [--config <path>]     copy the local SQLite store into MySQL; repeatable
kunlun-quote bars-reset [--symbol <code>] --yes [--config <path>] delete the stored bars so that the next start fetches the history again
kunlun-quote bars-refetch [--source tencent|eastmoney|sina|sse] [--from YYYYMMDD] [--to YYYYMMDD] [--bars <n>]
                          [--symbol <code>[,<code>...]] [--replace <source>[,<source>...]|all] [--dry-run | --yes] [--config <path>]
                                                                  fetch past bars again from one source; rewrite the stored bars of other sources
kunlun-quote instruments status [--config <path>]                 stored days of the instrument master (§14.17)
kunlun-quote instruments show <code> [--day YYYYMMDD] [--config <path>]   one row of the instrument master
kunlun-quote instruments fetch [--phase preopen|confirm] [--force] [--config <path>]   fetch the instrument master now
kunlun-quote instruments industries [--config <path>]                                   read the industries of the shares now
```

- `--probe-only` sends one request for `--symbol` (else the first watchlist symbol, else the first A-share instrument,
  else `600519`) to every source of the chain (`[markets.cna.source] kind`, then each `fallback` in rank order), each
  with its own request timeout, and prints for each (`role=primary rank=0`, `role=fallback rank=1`, …) the outcome,
  latency, the source's clock and its skew, and the bars.
- `subs remove` and `db-copy` change the store directly; run them with the service stopped (a running service keeps
  its subscriptions until its next start; use `POST /admin/subscriptions/remove` instead). `subs remove` with MySQL
  unreachable records the removal in the local buffer, applied at the next replay.
- `db-copy` needs `[database] backend = "mysql"` (exit code 2 otherwise); it copies subscriptions, subscribers, and
  bars with the same conditional upserts the service uses (the fetch log is not copied), and the trading calendar's
  rows (requests, versions, emergency changes; `calendar rows read=… written=…`) where they are missing, so running it
  again changes nothing.
- `bars-reset` deletes the stored bars (`quote_cna_bar`) of every symbol, or of `--symbol`, from the primary store
  and the MySQL buffer, so that the next start compares each active symbol with an empty store and fetches its history
  from the source in use (§14.10, "Changing the source"). Subscriptions, subscribers, and the fetch log stay. Without
  `--yes` it only counts the bars and exits with code 2; it refuses to run while the admin address (`[admin] bind`) is
  in use, i.e. while the service runs (exit code 4), and while a MySQL primary is unreachable (exit code 6). It works
  on SQLite and MySQL.
- `bars-refetch` fetches the bars of past trading days again from `--source` (default: the primary source,
  `[markets.cna.source] kind`, when it is an HTTP source; with the `file` primary of the templates `--source` is
  required, exit code 2 without it), through the same adapter and normalization as the service, and rewrites the
  stored bars that the sources of `--replace` gave (default `sina`, or every other source for `--source sse`; a comma
  list, or `all` for every source other than `--source` except `sse`), keeping the rest of the history. It works on
  SQLite and MySQL, with the service stopped:
  - **The exchange source** (`--source sse`, the SSE's own 5-minute bars, §14.10): it serves Shanghai-listed symbols
    only. Every other symbol is listed `skipped (not served)`, causes no request and is no failure (the plan marks
    them too). Without `--replace` it rewrites the bars of `tencent`, `eastmoney`, `sina`, `file` and `scripted`. Its
    bars are an authority: a refetch from a vendor source keeps them (`kept`) unless `--replace` names `sse`, and
    `all` leaves them out.
  - **Refusals.** While the admin address is in use (exit code 4); while a MySQL primary is unreachable, or while the
    MySQL buffer holds bars or cannot be read (exit code 6: start the service once so that it replays the buffer,
    `/admin/db` showing `mode=mysql`, stop it, then run the command again). Bad arguments, or `--dry-run` together
    with `--yes`: exit code 2.
  - **Without `--dry-run` or `--yes`** it lists the symbols with their stored bars by source, sends nothing, and exits
    with code 2.
  - **Symbols**: `--symbol` (repeatable, or a comma list), else every symbol with stored bars in the range. Without
    `--from` they are chosen from the stored bars of the days the source's window covers by the trading calendar
    (the holiday file); a symbol without stored bars in the range the answers give is skipped.
  - **Requests**: one per symbol for the newest bars of the depth: `--bars <n>`; else, with `--from`, the bars of the
    trading days from `from` on by the calendar plus one day; else 800 (about 16.7 trading days, so that a source
    serving more never inserts months of bars by default). The depth never exceeds what the source serves (Tencent
    800, Eastmoney 1536, Sina 5025, SSE 11999); the report's first line shows it (`bars=`). Each request has
    `[markets.cna.source] history_timeout_ms`, their starts at least `[markets.cna.schedule] min_interval_ms` apart
    plus a random share of up to `jitter_pct` percent. A symbol whose request fails (an anomaly, a timeout, an unknown
    symbol) is reported on its line and the others go on; the exit code is then 5. Only complete bars count
    (`final_settle_s` after their end by the source's clock).
  - **Range** (`--from`, `--to`, trading days `YYYYMMDD`, both inclusive). By default `to` is the newest trading day
    whose last bar is complete by the source's clock (after the close, the current day; during a session, the
    previous trading day), and `from` the oldest trading day the answers hold whole, never a day the source's window
    starts inside (over the answers that reached the source's limit; when none did, the oldest whole day of any). The
    report names both days and where they came from. Bars outside the range are never touched.
  - **Per bar of the range**: a source bar without a stored bar is inserted (revision 1, `inserted`); a stored bar of
    a source to replace is rewritten (`changed` when its four prices or its volume differ, or it was not complete;
    `relabeled` when only the source's name changes); a stored bar of `--source` itself is rewritten only when it
    differs (`changed`), else `kept`; a stored bar of any other source is `kept`; a stored bar the source did not
    return complete is `unavailable`. A rewrite sets the source's values, `source`, `rev` + 1, `updated_us`, and
    `is_final = 1` (`first_seen_us` stays), so the service and its subscribers take it as the newer revision. After a
    rewrite by `sse` no chain source changes those bars again (§14.10 "Complete bars").
  - **Writes**: one transaction per symbol, with the conditional upsert the service uses; the fetch log is not
    written. `--dry-run` writes nothing and adds the ten largest price differences (in basis points of the stored
    price) of the bars that would change. Progress lines (one per request) go to stderr, the report to stdout: per
    symbol `changed relabeled inserted kept unavailable failed`, then a `total` line.
  - **What stays as it was.** Simulated fills, positions and PnL computed from the old bars are not computed again.
    The trading App keeps the bars of closed days it has shown in memory (`KUNLUN_GUI_BAR_CACHE_SYMBOLS`) and never
    reads them again: a running App shows the rewritten bars of those days only after a restart (a logout and login
    to the same server keeps them). Run the command after the close sweep (15:20) and before the next open: stop
    kunlun-quote, `bars-refetch --dry-run`, `bars-refetch --yes`, start kunlun-quote. To revise every stored day of
    the Shanghai symbols by the exchange once: `bars-refetch --source sse --from <oldest stored day> --dry-run`, then
    `--yes`; from then on the daily revision (§14.18) keeps each new day the exchange's.

Local files:

```text
{[quote] data_dir}/server_epoch     start counter, raised at every start (written atomically)
{[quote] data_dir}/calendar/        the trading calendar in use: cna.json (snapshot), cna_holidays.generated.txt (§11)
./data/quote/quote.sqlite3          SQLite store ([database] sqlite_path)
./data/quote/quote-buffer.sqlite3   buffer of the mysql backend ([database.buffer] path), created on first use
```

### 14.1 `[quote]`

| Key | Type | Default | Description |
|---|---|---|---|
| `data_dir` | Path | `"data/quote"`; template `"./data/quote"` | Directory of the start counter, relative to the working directory; created at startup (failure: exit code 3) |
| `instruments` | Path | `""`; template `"../instruments.toml"` | Instrument master (§10), relative to `quote.toml`: the exchange and price scale of listed A-shares. Other six-digit codes are accepted by their prefix (`60`/`68` SSE, `00`/`30` SZSE); a six-digit code without a known exchange is reported as unknown. A malformed file stops startup with exit code 2 |
| `metrics_interval_ms` | Integer (milliseconds) | `10000` | Interval of the `quote.metrics:` counter line in the log; `0` disables it |

### 14.2 `[listener]` (K18, K19, K22, K30)

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9130"`; template `"0.0.0.0:9130"` | Listener of control requests (`0x15` sync, add, remove, list), queries (`0x14`), and admin queries (`0x1A`, K31 from kunlun-system, §14.16); bars, notices, and the trading calendar are pushed back on the same connections (`0x16`). Bind failure: exit code 4 |
| `allowed_peers` | IP array | `["127.0.0.1"]`; template `["127.0.0.1", "${KUNLUN_PROXY_HOST:-127.0.0.1}", "${KUNLUN_GATEWAY_HOST:-127.0.0.1}"]` | Permitted sources (order on loopback, position, account, and system on the proxy host, the gateway host); requests from other sources get an error reply and are counted (`rejected_peer_total`). **An empty array permits all** (a warning is logged) |
| `queue_capacity` | Integer ≥ 1 | `4096` | Payloads between the listener and its worker |

Control requests are answered in arrival order by one worker; an answer never waits for the store.

### 14.3 `[admin]`

| Key | Type | Default | Description |
|---|---|---|---|
| `bind` | `host:port` | `"127.0.0.1:9131"` | Admin HTTP; keep it on loopback (it can remove subscriptions). Bind failure: exit code 4 |

### 14.4 `[registry]` and `[registry.subscribers.<name>]`

| Key | Type | Default | Description |
|---|---|---|---|
| `linger_ms` | Integer (milliseconds) | `0` | How long a symbol is still fetched after its last subscription was removed; `0` stops at the next round |
| `bulk_remove_warn` | Integer ≥ 1 | `20` | A `sync` that removes more symbols than this logs a warning (`quote.server: sync.bulk_remove`); the removal still happens |
| `orphan_alert_after_days` | Integer ≥ 1 | `7` | A subscriber without a session for this many days (or a name no longer on the allowlist) holds **orphan** subscriptions: shown by `/admin/subscriptions?orphans=1` and the `orphan_subscriptions` gauge, warned once a day |
| `orphan_auto_remove_after_days` | Integer | `0` | Days after which orphan subscriptions are removed automatically; `0` never removes them (remove them with the admin interface or `subs remove`) |
| `[registry.subscribers.<name>] max_symbols` | Integer ≥ 1 | `order-cna` 500, `position` 500, `gateway` 300, `account` 1 | The allowlist: one table per subscriber name (1–32 letters, digits, `-`, or `_`); at least one is required, and a configured list replaces the defaults. A request from another name is refused as a whole (`2207`). Items beyond `max_symbols` are refused one by one (`6006`). `account` (K30) subscribes no symbol and only declares the `calendar` feature |
| `[registry.subscribers.<name>] tier` | Integer 1..=3 | `order-cna` 1, `position` 2, `gateway` 3, `account` 3; `3` in a configured table without it | The subscriber's place in the order of a round (§14.9): the symbols of tier 1 are fetched first, then those of tier 2, then 3. A symbol takes the smallest tier of its subscribers (a name off the allowlist that still holds subscriptions counts as 3); a symbol without subscribers is tier 4 on the watchlist and tier 5 while lingering. Every active symbol is still fetched once per round, and a changed tier applies from the next round on. Templates: `order-cna` 1 (resting orders fill on the bars), `position` 2 (marks), `gateway` 3 (clients watching). `/admin/fetch` shows each symbol's tier |

Item verdicts in an answer: a symbol that is not six digits is refused with `4006`, a market the service does not
serve (FX) with `4007`, and a six-digit code without a known exchange, or one the source does not know, is listed as
unknown while it stays subscribed. With `[markets.cna.schedule] overflow = "reject"`, symbols beyond one cycle's fetch
capacity are refused with `6007`.

### 14.5 `[hub]`

| Key | Type | Default | Description |
|---|---|---|---|
| `session_queue_batches` | Integer ≥ 1 | `256` | Push batches queued per subscriber session. A full queue drops the batch but keeps its sequence number, so the subscriber sees the gap and syncs |
| `max_catch_up_bars` | Integer ≥ 1 | `2000` | Most bars in the catch-up of one control answer; the answer says when it was cut (`truncated`) |

### 14.6 `[database]` and `[database.buffer]`

The store holds the subscriptions, the subscribers' last sessions, the bars, the fetch log, and the trading calendar's
rows (§14.15). With the `sqlite`
backend it is a local file; with `mysql` it is the database `kunlun_quote` on the MySQL instance that also holds
kunlun-data's `kunlun` database, under its own account, and a local SQLite buffer takes the writes while MySQL is
unreachable. Pushes never wait for the store: writes go through a bounded queue (65,536 operations; when full, a write
is dropped, counted in `db_dropped_total`, and warned at most once a minute).

| Key | Type | Default | Template | Description |
|---|---|---|---|---|
| `backend` | `"sqlite"` or `"mysql"` | `"sqlite"` | `"${KUNLUN_QUOTE_DB_BACKEND:-sqlite}"` | Store backend, selected at run time |
| `host` | String | `"127.0.0.1"` | `"${KUNLUN_QUOTE_DB_HOST:-127.0.0.1}"` | MySQL host name or IP address |
| `port` | Integer 1..=65535 | `3306` | `${KUNLUN_QUOTE_DB_PORT:-3306}` | MySQL port |
| `name` | String | `"kunlun_quote"` | `"${KUNLUN_QUOTE_DB_NAME:-kunlun_quote}"` | MySQL database |
| `user` | String | `"kunlun_quote"` | `"${KUNLUN_QUOTE_DB_USER:-kunlun_quote}"` | MySQL user; it needs rights on `kunlun_quote` only |
| `password` | String | Empty | `"${KUNLUN_QUOTE_DB_PASSWORD:-}"` | MySQL password: with `mysql` it must be non-empty and use only `A-Z a-z 0-9 . _ ~ -` (startup fails with exit code 2 otherwise, naming `KUNLUN_QUOTE_DB_PASSWORD`); unread by `sqlite`. Never logged |
| `ssl_mode` | `disabled`, `preferred`, `required`, `verify_ca`, `verify_identity` | `"required"` | `"${KUNLUN_QUOTE_DB_SSL_MODE:-required}"` | MySQL connection encryption, as kunlun-data's |
| `sqlite_path` | Path | `"./data/quote/quote.sqlite3"` | `"${KUNLUN_QUOTE_DB_SQLITE_PATH:-./data/quote/quote.sqlite3}"` | SQLite store, relative to the working directory; created with its directory on first start |
| `max_connections` | Integer ≥ 1 | `4` | | MySQL pool size; SQLite uses one connection |
| `acquire_timeout_ms` | Integer (milliseconds) > 0 | `3000` | | Upper bound for opening a connection, acquiring one, or a health check |
| `health_check_interval_ms` | Integer (milliseconds) > 0 | `5000` | | MySQL health check interval while connected |
| `run_migrations` | Boolean | `true` | | `true`: apply pending migrations at startup. `false`: only verify that every migration is applied and exit with code 6 when one is missing |
| `migrations_table` | Name (letters, digits, `_`) | `"_quote_migrations"` | | Migration bookkeeping table, apart from kunlun-data's `_sqlx_migrations` |

`[database.buffer]` (read only with `backend = "mysql"`):

| Key | Type | Default | Template | Description |
|---|---|---|---|---|
| `enabled` | Boolean | `true` | | Write to the local buffer while MySQL is unreachable; `false` keeps retrying MySQL only |
| `path` | Path | `"./data/quote/quote-buffer.sqlite3"` | `"${KUNLUN_QUOTE_DB_BUFFER_PATH:-./data/quote/quote-buffer.sqlite3}"` | Buffer file (the same schema in SQLite), relative to the working directory |
| `buffer_after_ms` | Integer (milliseconds) > 0 | `10000` | | A MySQL write that fails (or gets no answer) this long switches the store to the buffer |
| `probe_interval_ms` | Integer (milliseconds) > 0 | `5000` | | MySQL is probed this often while it is unreachable (also the reconnect delay) |
| `max_mb` | Integer (MiB) > 0 | `512` | | Beyond this size the buffer takes no more fetch-log rows; bars and subscriptions always go in |
| `alert_after_ms` | Integer (milliseconds) | `1800000` | | Buffering this long logs one error (`quote.db: buffer.long`) |

- **Modes** (`/admin/db`, gauge `db_mode{mode}`): `sqlite`; `mysql`; `buffer` (MySQL unreachable, writes go to the
  buffer, reads skip MySQL); `replay` (MySQL back: the buffered rows are copied to MySQL in chunks of 500 with the same
  conditional upserts, newer writes keep going to the buffer meanwhile, and the store returns to `mysql` once the
  buffer is empty). Removals while buffering are kept as tombstones and applied in MySQL by the replay.
- **Startup**: with `mysql`, the service waits for the first connection outcome (at most `acquire_timeout_ms` + 2 s):
  reachable with a usable schema → `mysql` (or `replay` when the buffer still holds rows); unreachable → `buffer`;
  an unusable schema (failed migration, unknown or changed version) → exit code 6. MySQL that comes back later with
  an unusable schema also stops the service with exit code 6. `/ready` stays 200 while buffering.
- **Writes are idempotent**: bars are upserted when their revision is newer, subscriptions and subscribers when their
  update time is newer, so a replay or `db-copy` can run any number of times.
- **Tables**: `quote_subscription` (no expiry: a row is deleted only by a removal), `quote_subscriber`,
  `quote_subscription_tombstone`, `quote_fetch_log`, and `quote_cna_bar` (key `symbol, period_s, bar_end_us`; prices
  as mantissas with one `px_scale`, `volume` in shares, `is_final`, `rev`, `trading_day`); the trading calendar's
  `quote_calendar_fetch` (one row per request to the exchange sites, key `fetched_us, kind`),
  `quote_calendar_revision` (one row per status of a version of a year, key `market, year, revision, status`), and
  `quote_calendar_override` (emergency changes and their revocations, key `id, action`). The calendar tables are
  append-only and written with insert-ignore only, so a replay writes nothing twice. Schema version 3 (migration
  `0003_quote_calendar`; each statement is `CREATE … IF NOT EXISTS`, so it can run again); kunlun-data's bar queries
  require version 2 or later (§12.12). A binary that does not know an applied version stops with exit code 6.
- SQLite files use the same settings as kunlun-data's (`journal_mode = WAL`, `synchronous = NORMAL`, `busy_timeout`, and
  `auto_vacuum = INCREMENTAL` for new files).

### 14.7 `[retention]`

| Key | Type | Default | Description |
|---|---|---|---|
| `cna_bar_days` | Integer 0..=36500 | `0` | Days of A-share bars kept, by bar end; `0` keeps them for good |
| `fetch_log_days` | Integer 1..=36500 | `14` | Days of fetch-log rows kept, by request start |

The purge runs once per local date after `[markets.cna.schedule] close_sweep_deadline`, on the primary store only
(skipped while buffering); SQLite pages are given back afterwards. Subscriptions are never purged.

### 14.8 `[markets.cna]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `true` | Must stay `true`: without it the service has no market (startup fails) |
| `timezone` | IANA time zone | `"Asia/Shanghai"` | Time zone of the sessions and trading days |
| `day_cutoff` | `"HH:MM"` | `"00:00"` | Trading-day rollover (§1.7.4) |
| `trading_weekdays` | Integer array (1 = Monday) | `[1, 2, 3, 4, 5]` | Trading weekdays |
| `sessions` | Session array (§1.7.4) | `cna_default` (09:15–09:25 opening auction, 09:30–11:30 and 13:00–14:57 continuous, 14:57–15:00 closing auction) | At least one continuous session. The fetch windows are the continuous and closing-auction sessions, touching ones merged: 09:30–11:30 and 13:00–15:00 |
| `holidays_file` | Path | `"cna_holidays.txt"` | Exchange holidays (§11), relative to `quote.toml`; a missing file means no holidays, a malformed one stops startup (exit code 2). With `[calendar] enabled = true` its years without an applied version are imported into the trading calendar at start, and it supplies only the years the calendar does not cover (§14.15) |
| `watchlist` | Symbol array | `[]` | Symbols fetched even without subscribers |

Keep `timezone`, `day_cutoff`, `trading_weekdays`, and `sessions` identical to order's `[markets.cna]` (§8.1).

### 14.9 `[markets.cna.schedule]`

| Key | Type | Default | Description |
|---|---|---|---|
| `cycle_s` | `300`, `600`, or `900` | `300` | Fetch cycle `C`: every active symbol is fetched once per cycle inside the fetch windows |
| `bar_period_s` | `300` | `300` | Bar period of the source (5-minute bars); any other value is refused |
| `settle_s` | Integer (seconds) < `cycle_s` | `30` | Rounds start this long after each cycle boundary (09:35:30, 09:40:30, …) |
| `min_interval_ms` | Integer (milliseconds) > 0 | `1000` | Least time between two requests to the source, for all symbols together (token bucket) |
| `jitter_pct` | Integer 0..=50 | `20` | Each fetch moves by up to this share of the spacing between fetches |
| `reserve_pct` | Integer 0..=99 | `10` | Share of a round kept for first fetches and retries |
| `overflow` | `"stretch"` or `"reject"` | `"stretch"` | More active symbols than one cycle fetches: `stretch` lengthens the effective cycle to a whole multiple of `C` and warns (`quote.cna: cycle.stretched`); `reject` refuses further symbols (`6007`) |
| `max_symbols` | Integer | `0` | Most active symbols; `0` = no limit besides `overflow` |
| `initial_bars` | Integer 1..=`max_datalen` | `48` | Bars asked for a symbol without stored history |
| `max_datalen` | Integer 1..=1000 | `240` | Most bars asked in one regular or gap request; after a gap a symbol asks for the bars it misses |
| `history_bars` | `0`, or Integer `initial_bars`..=10000 | `800` | Bars of the one-off history fetch of a newly active symbol (written to the store only); `0` = none. Not bounded by `max_datalen`. A request never asks a source for more than it serves: Tencent 800 five-minute bars (about 16.7 trading days, the default), Eastmoney 1536 (32 trading days), Sina 5025 (about 105 trading days); the window compared with the store is the smallest request of the chain (§14.10) |
| `sweep_delay_s` | Integer (seconds) < `cycle_s` | `30` | The lunch and close sweeps fetch every symbol once this long after 11:30 and 15:00 |
| `close_sweep_deadline` | `"HH:MM"`, after the close | `"15:20"` | The close sweep ends once every symbol was fetched, at this time at the latest; its end announces `session_closed` for the day. The daily purge runs after this time |
| `holiday_probe_after` | `"HH:MM"` | `"09:45"` | After this time, a trading day on which no answer shows a bar of the day is judged a holiday (`non_trading_day`) |
| `holiday_probe_n` | Integer ≥ 1 | `3` | Answers needed for that judgement |
| `final_settle_s` | Integer (seconds) | `30` | A bar is complete this long after its end, by the source's clock (HTTP `Date` header) |
| `lag_tolerance_bars` | Integer ≥ 1 | `3` | Bars the newest bar may lag behind the schedule during a session before the answer counts as an anomaly (breaker) |

- **Spacing**: a round spreads its `n` fetches `max(min_interval_ms, C × (1 − reserve_pct/100) / n)` apart, by tier
  (§14.4 `[registry.subscribers.<name>] tier`; the watchlist 4, lingering symbols 5) and, within a tier, the symbols
  furthest behind first. First fetches and history fetches keep their own priority. One cycle
  fetches at most `C × (1 − reserve_pct/100) / min_interval_ms` symbols (270 with the defaults); beyond that
  `overflow` applies.
- **Time use**: every fetch made while a round runs counts `max(min_interval_ms, its duration)` toward the round's
  `need_ms`, the requests of the next sources after a failed one included, so a slot's worst case is the sum of the
  chain's request timeouts (a history request counts `min_interval_ms`: it
  runs beside the rounds). `need_ms / (C × (1 − reserve_pct/100))` is the round's time use; the wall time of a round
  says little, since its slots are spread over the whole budget. Each `quote.cna: round.done` line carries `need.ms`,
  `late.ms` (the largest delay of a slot behind its schedule), and `fallback`. When three regular rounds in a row need
  more than 85 % of the budget, quote logs `quote.cna: fetch.capacity_high` at warn level, at most once a day.
  `/admin/fetch` (§14.14) shows the rounds, the sources, and every symbol's fetches.
- A symbol's first fetch happens at once, at any time of day; regular rounds and sweeps run only on trading days.
- A pushed bar carries `fresh_until_us`: inside a window the symbol's next fetch plus one effective cycle, outside the
  windows the first round of the next window plus one effective cycle (13:10:30 over lunch, 09:40:30 overnight with
  the defaults). Subscribers treat a value as current until then.
- A symbol the source does not know is announced once (`symbol_unknown`), stays subscribed, and is asked for again
  every 12th round.
- **History**: when a symbol becomes active (its first subscriber via `add`/`sync`, the watchlist, or a subscription
  restored at startup), once its first fetch is done quote compares it with the store. The window is the newest
  `history_bars` bars of the schedule that ended by now, on trading days (holiday file included); it is covered when
  the store holds at least `history_bars` minus one trading day's bars (48) inside it, so a restart or a short outage
  does not fetch again. Otherwise one request asks for `history_bars` bars (timeout `history_timeout_ms`) at any time
  of any day, also outside the sessions and on non-trading days. Its complete bars older than the bars in memory are
  upserted into the store (a stored bar is replaced only by a newer revision: a bar stored while still forming, or
  with other values, gets the next revision); none is pushed, and subscribers keep receiving only the regular
  updates. The request runs beside the regular fetches, one history request at a time: it takes the request pace like
  any other request, starts only while a source can take requests and no regular fetch is due within
  `min_interval_ms`, and a slow answer (5025 bars from Sina can take 20 s) never delays a round. It goes along the
  chain like a regular request (§14.10), asking each source for `history_bars` capped at what that source serves; a
  request one source fails goes on to the next, and the first source that answers completes the history. The window
  compared with the store is the smallest of these requests, so whichever source answers covers it, and a store
  already holding more bars (for example 1536 from Eastmoney) is covered too. Each answer counts for the breaker of
  its source; when every source the request reached failed, it is tried again after `backoff_initial_s`, doubled per
  failure up to `backoff_max_s`. A symbol whose history was fetched is not fetched again until the next start or
  until it becomes active again (then it is compared again). A symbol with less history than the window (a recent
  listing, a long suspension) is fetched again at every start. Each completed fetch logs one line
  (`quote.cna: history.done symbol=… bars=… written=… earliest=… latest=…`); `/admin/schedule` shows each symbol's
  history state.

### 14.10 `[markets.cna.source]`

| Key | Type | Default | Description |
|---|---|---|---|
| `kind` | `"file"`, `"scripted"`, `"tencent"`, `"eastmoney"`, or `"sina"` | `"file"`; templates `"file"` | The primary source (rank 0). `file`: `{bars_dir}/{symbol}.json`, recorded bars as JSON arrays of `day`, `open`, `high`, `low`, `close`, `volume` strings, oldest first (development, the Compose simulation, end-to-end tests); reaches no network. `scripted`: handed over by in-process tests; the service refuses to start with it (exit code 2). The vendor kinds read an HTTP K-line endpoint you configure (K21) and need a kunlun-quote built with the cargo feature `cn-vendor-sources` (without it the service refuses to start, exit code 2, naming the feature): `tencent`, Tencent's endpoint, 5-minute bars that match the exchange's, at most 800 per symbol; `eastmoney`, Eastmoney's endpoint, the exchange's own 5-minute bars; `sina`, Sina's endpoint, bars built from periodic snapshots. `sse` is refused here and in `fallback` (exit code 2): it serves one exchange and revises the day's bars after the close (§14.18) |
| `fallback` | One kind as a string, or a list of at most 3 kinds; distinct kinds other than `kind`, never `sse`; absent = none | None; templates none | The ranked fallbacks (rank 1, 2, …) in the order requests go on to them (see "The chain" below) |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `5000` | Timeout of one request to a source whose own section sets none (and the connection timeout of its requests) |
| `history_timeout_ms` | Integer (milliseconds) ≥ every chain source's request timeout | `60000` | Timeout of one history request (`history_bars`); 5025 bars from Sina took 18 to 22 s, 1523 bars from Eastmoney 2 to 3 s |
| `user_agent` | String, not empty when an HTTP source is in the chain | `"kunlun-quote/<version> (+https://github.com/fatfingererr/kunlun)"` (`<version>`: the crate's version) | `User-Agent` header of the HTTP sources (also of the instrument master's) |
| `bars_dir` | Path | `"bars_fixture"` | Directory of `file`, relative to `quote.toml`; a file is read again when it changes; a missing file means an unknown symbol |
| `follow_clock` | Boolean | `true` | `file`: serve only bars that ended by now |

`[markets.cna.source.tencent]`, `[markets.cna.source.eastmoney]` and `[markets.cna.source.sina]` (no endpoint has a
default; a URL that is set is checked whether the kind is in the chain or not, and the kinds of the chain need theirs;
[deployment, Data sources](deployment.md#data-sources); `configs/examples/quote-cn-vendors.toml` shows them with
placeholders):

| Key | Type | Default | Description |
|---|---|---|---|
| `base_url` | `http(s)` URL; required while the kind is in the chain | `""` (none) | Endpoint of the kind |
| `referer` | String | `""` | `Referer` header; empty sends none |
| `request_timeout_ms` | Integer (milliseconds) > 0; absent = `[markets.cna.source] request_timeout_ms` | absent | Timeout of one request to this source and the connection timeout of its requests |

`[markets.cna.source.sse]` (the exchange source of §14.18 and of `bars-refetch --source sse`; never in the chain; no
cargo feature needed):

| Key | Type | Default | Description |
|---|---|---|---|
| `base_url` | `http(s)` URL; required while `[markets.cna.revise]` is enabled or `bars-refetch --source sse` runs | `""` (none) | The exchange's 5-minute bar endpoint; the six digits of the symbol follow as a path segment |
| `request_timeout_ms` | Integer (milliseconds) > 0; absent = `[markets.cna.source] request_timeout_ms` | absent | Connection timeout of its requests; each request is bounded by `history_timeout_ms` |

**Why Tencent first, Sina last.** Sina builds its 5-minute bars from periodic snapshots: each bar's first point is the price at
the bar's start (about the previous close), so its open, high, and low include that price, and the first bar after the
midday break includes the 11:30 price. For 600519, the 13:05 bar of one day was O 1457.49 H 1457.66 L 1451.89
C 1457.48 on Sina and O 1454.00 H 1457.48 L 1452.01 C 1457.48 on Eastmoney (the exchange's bar, as charting services
show it); the 13:15 low was 1458.60 (the previous close) on Sina and 1458.63 on Eastmoney; the 09:35 bar after the
opening auction was the same on both. Bar-driven matching compares limits with a bar's high and low (§5.4
`[engine.cna.quote_bar] rule`), so Sina's bars fill slightly too generously. Measured against Tencent's bars of seven
symbols over eight trading days, about 45 % of Sina's bars differ in open, high, low, or close (3 bp at the median,
80 bp at most, the 13:05 and 09:35 bars worst; the 15:00 bar's volume up to 57 % off), while Eastmoney's closes all
match and only about 9 % of its highs and lows differ (mostly the 09:35 bar). Eastmoney's K-line endpoint refuses many
connections from the order hosts (an empty reply or a connection error after 1 to 1.5 s); Tencent's answers. Hence
the chain suggested for these vendor sources (`configs/examples/quote-cn-vendors.toml`): Tencent, then Eastmoney with
a short timeout and long breaker pauses, then Sina.

**The sources.**

- `tencent`: `param=<code>,m5,,<n>` with the code `sh` or `sz` and the six digits (from the instrument's exchange; STAR
  under `sh`, ChiNext under `sz`), one symbol per request, `n` the newest bars, at most 800 (a larger `n` is answered
  with 320 bars, so a request never asks for more). Each row has the bar's end (`YYYYMMDDHHMM`, Shanghai), open,
  close, high, low, volume, and the turnover (not used); bars end 09:35 … 11:30 and 13:05 … 15:00. Volumes are
  decimal strings in lots of 100 shares (main boards, ChiNext, funds) or in shares (STAR 688xxx, 689xxx), converted
  to whole shares. During a session the last row is the bar in progress. An empty bar list with an empty quote means
  the symbol is unknown, an empty bar list with a quote no bars; a `code` other than 0, a missing entry for the code,
  or an unreadable body is an anomaly.
- `eastmoney`: `secid=<market>.<code>` with market `1` for Shanghai and `0` for Shenzhen (from the instrument's
  exchange), `klt=5`, `fqt=0` (unadjusted), `lmt` = bars asked for. Each bar has its end time, open, close, high, low,
  volume in lots of 100 shares (converted to shares), and the turnover (not used). During a session the last bar is
  the one in progress, labelled with its end. At most 1536 bars per symbol (32 trading days, the current one
  included). An answer with `"data": null` (`rc` 100) or without bars means the symbol is unknown; `null` with another
  `rc`, an answer for another code, or an unreadable body is an anomaly.
- `sina`: `symbol=sh600519`, `scale=5`, `datalen`; volumes in shares; at most 5025 bars per symbol; `null` means an
  unknown symbol, `[]` no bars.
- `sse` (not a source of the chain): `GET {base_url}/600519?begin=-(n+1)&end=-1&select=date,open,high,low,close,volume,amount`
  over plain HTTP answers the newest `n` of the 12000 bars the exchange keeps, at most 11999. It serves symbols listed
  in Shanghai only (main board, STAR, funds); the path is Shanghai's, so `000001` there is the SSE Composite Index,
  and a symbol of another exchange is never asked for. Each row is `[end YYYYMMDDHHMMSS, open, high, low, close,
  volume, amount]` as numbers, prices with four decimals (brought to the instrument's scale), volume in shares on
  every board. 404 (an HTML page) means an unknown symbol, an empty `kline` no bars, an answer for another code an
  anomaly. The `Date` header is the source's clock.
- All: a bar is complete `final_settle_s` after its end by the source's clock (the HTTP `Date` header); statuses of
  the source's `block_statuses` (§14.11) are taken as blocking. Bar volumes are in shares everywhere, the unit of order
  quantities. The service reports the skew between the local clock and each source's (`clock_skew_ms` and
  `source_clock_skew_ms` gauges, a warning on transitions): run NTP on the order host.

**The chain.** The sources form a ranked chain: `kind` (rank 0, the primary), then the `fallback` kinds (rank 1, 2,
…). Each has its own breaker (§14.11), request timeout, and clock.

- A request goes to the first source in chain order whose breaker lets it: closed, or the one probe of a half-open
  breaker. A source whose breaker is open is skipped without a request.
- When that source's answer fails as a request (connection, timeout, an HTTP status, a blocking status, an
  unreadable answer), the same request goes on to the next source whose breaker lets it, in the same slot and without
  another request pace token. An unknown symbol or an answer without bars is a proper answer and goes no further.
- A half-open breaker's probe is never a request of its own: it is the next request that reaches the source in chain
  order. While the primary answers, a paused fallback costs no request at all; a failing Eastmoney with the
  template's pauses (300 s, doubling up to 3600 s) costs at most one 2 s attempt per pause.
- While every breaker is open nothing is sent; the next request waits for the earliest end of the pauses.
- The active source is the first one whose breaker lets a request. Each change is logged (`quote.cna: source.fallback`
  to a later or an earlier fallback, `quote.cna: source.primary` back to the primary) and counted
  (`source_switch_total`).
- Updates, stored bars (`quote_cna_bar.source`), and fetch-log rows name the source that answered; every source a
  request reached has its own fetch-log row.
- **Complete bars.** An answer may change a bar that is already complete only when it comes from the primary, or the
  stored bar's source ranks after the answer's source (a larger rank, or a source outside the chain). Tencent
  thus corrects the complete bars a fallback gave (`quote.cna: bar.revised`), Eastmoney corrects Sina's, and Sina never
  changes a complete bar of Tencent or Eastmoney, so one failed request does not make complete bars alternate between
  sources. Forming bars take every answer. The same rule applies to the history fetch's writes against the stored
  rows. A complete bar the exchange gave (`source = "sse"`, §14.18) ranks above the whole chain: no source of the
  chain, the primary included, changes it, in memory, in the history fetch's writes, or after a restart (stored bars
  keep that rank when they are loaded).

**Changing the source.** Bars stored from another source stay where they are: they are loaded at startup and the
history comparison counts them. To refetch them from the source now configured, stop kunlun-quote, run
`kunlun-quote bars-reset --yes` (or `--symbol <code> --yes` for one symbol), and start it again: every active symbol
then gets its history fetch. Do it between the close sweep and the next open: subscribers that keep running remember
the revisions of the day's bars they already got, so the day's bars fetched again (numbered from revision 1) would
only reach them once they change. To keep the stored history and only replace the bars of a less accurate source
for the days the new source still serves (Tencent: about 16 trading days), run `kunlun-quote bars-refetch` instead
(above): it rewrites them with the next revision and leaves the older days alone.

### 14.11 `[markets.cna.breaker]`

| Key | Type | Default | Description |
|---|---|---|---|
| `trip_after` | Integer ≥ 1 | `3` | Consecutive anomalies of a source (errors, timeouts, malformed or lagging answers) that open its breaker |
| `block_statuses` | HTTP status array (100..=599, not 200) | `[403, 429, 456]` | Statuses that open the breaker at once (suspected blocking) |
| `backoff_initial_s` | Integer (seconds) > 0 | `30` | First pause of an open breaker |
| `backoff_max_s` | Integer (seconds) ≥ `backoff_initial_s` | `600` | Longest pause; the pause doubles after every failed probe |

`[markets.cna.breaker.tencent]`, `[markets.cna.breaker.eastmoney]`, `[markets.cna.breaker.sina]` (optional): any of the
four keys above for the source of that kind; the keys left out keep the shared values, and the result must satisfy
the same rules. The template sets `[markets.cna.breaker.eastmoney] backoff_initial_s = 300`, `backoff_max_s = 3600`.
The exchange source `sse` has no breaker: it is not in the chain, takes the shared `block_statuses`, and its failed
requests are retried by the revision's own schedule (§14.18).

Each source of the chain has its own breaker; blocking is per client address, so a breaker pauses every symbol of
its source. While a breaker is open its source gets no request; after the pause, the next request that reaches it in
chain order is its probe. While the primary's is open its requests go to the next source whose breaker lets them
(§14.10): nothing is announced and snapshots stay `normal`. When every source is paused, subscribers get
`source_degraded` with the earliest end of the pauses, and snapshots are reported `stale` while no breaker is closed
(paused, or waiting for the request that probes it); the first good answer after that closes a breaker and announces
`source_recovered`.

### 14.12 `[markets.fx]`

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false` | Must stay `false`: the FX module has its interface only, and `true` stops startup. FX items of a control request are refused with `4007` |

### 14.13 `[logging]`, `[shutdown]`, and `[redundant_channel]`

See §1.7.1–§1.7.3. Template `[shutdown] grace_ms = 3000`. As the server of K18, K19, K22, K30, and the admin
queries, quote reads only `ack_batch_size` and `ack_batch_interval_ms` of the `quote_intake` label (template `16` and
`5`).

### 14.14 Startup, Shutdown, and Observability

Startup:

1. Create `data_dir` (exit code 3), load the holiday file and the instrument file (exit code 2), and raise the start
   counter (exit code 3).
2. Bind the admin interface (exit code 4); `/ready` answers 503 until step 5.
3. Open the store (exit code 6 when it cannot be opened or its schema is unusable). With `[calendar] enabled = true`,
   start the trading calendar: read its rows, import the holiday file's years that have no applied version, and use
   the effective calendar for the market's holidays (§14.15). Rows that cannot be read do not stop the start.
4. Restore every stored subscription (subscribers stay offline until they reconnect), load the stored bars of every
   active symbol, start the fetch task, and give each active symbol its first fetch, asking only for the bars missing
   since its newest stored complete one; bars already pushed are not pushed again. Then each active symbol is compared
   with the store and gets a history fetch when the store does not cover its history window (§14.9).
5. Bind the listener (exit code 4), start the calendar's maintenance task and, with `[calendar] crawl = true`, its
   crawler schedule, with `[markets.cna.instruments] enabled = true` the instrument master's schedule (§14.17; a bad
   source setting stops the start with exit code 2), report ready, and log the startup banner (addresses, day plan,
   the source and the fallbacks in rank order, allowlist, watchlist, start counter, store; `calendar="version=… years=… provisional=… loaded=…
   crawl=…"` or `calendar=off`, `admin_query=<clients>` or `admin_query=off`,
   `instruments="fetch_at=… confirm_at=… source=… fallback=… boards=…"` or `instruments=off`, and
   `revise="sse:<endpoint> at=… retry_s=… give_up_at=…"` or `revise=off`).

Subscribers declare their complete sets with `sync` whenever they reconnect or see a new start counter.

Shutdown on SIGTERM or Ctrl+C: `/ready` turns 503; the listener's worker stops (the request in hand is answered); the
fetch in flight finishes and its bars are pushed; the calendar's crawler stops; `shutting_down` is queued for every session and the queues drain
within `grace_ms`; the store writes what is queued within `grace_ms` and closes; the listener closes; the admin
interface stops. Subscriptions stay stored.

Exit codes: `0` normal, `2` configuration or command line, `3` file I/O, `4` a listener failed to bind or ended,
`5` other runtime error, `6` store.

| Method | Path | Response |
|---|---|---|
| GET | `/health` | 200 while the process runs |
| GET | `/ready` | 200 once the store is open (any mode), the listener is bound, and the markets run, until shutdown begins; otherwise 503. Body: `ready`, `reason`, `since_us` |
| GET | `/metrics` | Prometheus text, every name with the `kunlun_quote_` prefix |
| GET | `/admin/subscriptions[?orphans=1]` | Every subscriber (allowlisted or holding subscriptions) with its set, connection, `last_seen_us`, push numbering, the `features` its last control request declared (`["calendar"]` for order and account), and orphan state; every active symbol with its subscribers. `orphans=1` lists the orphans alone |
| POST | `/admin/subscriptions/remove?subscriber=X[&symbol=Y][&market=cna]` | An operator's removal of `X`'s subscriptions (all, or symbol `Y`), written to the store |
| GET | `/admin/schedule[?market=cna]` | Fetch windows, rounds, the effective cycle, the next round, the running round with its progress (`done` of `total`, `spacing_ms`) and the last finished one, each symbol's last fetch (`last_fetch_us`, `last_success_us`, `last_outcome`, `last_source`) and its history fetch (`history`: `state` = `off`, `unchecked`, `due`, `running` or `done`; `stored` bars at the comparison; `failures`, `last_error`; `bars`, `written`, `earliest_us`, `latest_us` of the last fetch). The next fetch of each symbol is in `/admin/fetch` |
| GET | `/admin/fetch[?market=cna]` | The fetch status: settings, capacity, the running and the next round, the finished rounds of the current and the previous trading day, the day's counts, the sources, every symbol with its tier, reasons, last and next fetch, and newest fetches, and the after-close revision (see "Fetch status" below); 404 for a market not served |
| GET | `/admin/source[?market=cna]` | The source taking requests now (`active` and `active_rank`: the first of the chain whose breaker lets a request; `null` while every breaker is open), `on_fallback` and since when, `history_timeout_ms`, the requests the fallbacks `taken` (`primary_failed`, `primary_paused`), and `sources`: every source of the chain in rank order with `rank`, `role` (`primary`, `fallback`), `name`, `source` (kind and endpoint), `max_bars`, `request_timeout_ms`, `breaker` (state, pause, counts, `last_reason`, and its settings `trip_after`, `block_statuses`, `backoff_initial_s`, `backoff_max_s`), `requests` by outcome, and `clock_skew_ms` |
| GET | `/admin/bars?symbol=Y[&day=YYYYMMDD][&market=cna]` | Bars of `Y` in memory with their revisions |
| GET | `/admin/snapshot?symbol=Y[&market=cna]` | The `0x14` answer for `Y` (a query: it never subscribes) |
| GET | `/admin/db` | The store: backend, target (password masked), mode and since when, the last failure, the write queue, the buffer file and its rows, the MySQL supervisor's state |
| GET | `/admin/calendar` | The trading calendar's status with every year, its pending versions, the crawler's last and next run, alerts, emergency changes, upcoming closures, and the newest requests to the exchange sites (§14.15); 404 `calendar disabled` with `[calendar] enabled = false` |
| POST | `/admin/calendar/check`, `/admin/calendar/apply`, `/admin/calendar/reject`, `/admin/calendar/override`, `/admin/calendar/override/revoke`, `/admin/calendar/import` | The administrator's calendar actions: run the crawler now, decide a pending version, close or reopen one day, revoke that, import a year (§14.15) |
| GET | `/admin/instruments`, `/admin/instruments/rows?day=&symbol=` or `?after=&limit=` | The instrument master's schedule, today's state, sources, breaker, last attempt and stored days; rows of a day (§14.17) |
| POST | `/admin/instruments/fetch?market=cna&phase=preopen\|confirm[&force=1]` | Fetch the instrument master now (§14.17) |

**Fetch status** (`/admin/fetch`, also the answer to kunlun-system's K31 `fetch_status` query, §14.16). Kept in
memory since the service started; times are UTC unix microseconds, `at` is local `HH:MM:SS`, durations are
milliseconds by the service's clock, and text values are strings. At most 4,096 symbols are listed: beyond that the
active ones first, then the most recently fetched.

| Field | Contents |
|---|---|
| `market`, `as_of_us`, `trading_day`, `state` | The market, when the status was read, the local date, the market state (`open`, `break`, `closed`, `non_trading`) |
| `settings` | `cycle_s`, `bar_period_s`, `settle_s`, `min_interval_ms`, `jitter_pct`, `reserve_pct`, `overflow`, `max_symbols`, `request_timeout_ms`, `history_bars` (0 without history fetches) |
| `capacity` | `budget_ms` = `C × (1 − reserve_pct/100)`, `symbols` (what one cycle fetches without stretching), `active`, `effective_cycle_s`, `first_queue` (symbols waiting for their first fetch), `history_pending` |
| `round` | The running round, `null` between rounds: `kind` (`regular`, `break_sweep`, `close_sweep`), `at`, `started_us`, `done` of `total` slots, `spacing_ms`, `effective_cycle_s`, `need_ms` and `late_ms` so far |
| `next_round` | `kind`, `at`, `at_us` of the round after the running one: today's next, else the first round of the next trading day |
| `rounds[]` | Finished rounds of the current and the previous trading day, oldest first, at most 128: `trading_day`, `kind`, `at`, `started_us`, `ended_us`, `symbols`, `spacing_ms`, `effective_cycle_s`, `need_ms` (§14.9 "Time use"), `max_late_ms`, the slots' answers `ok`, `unknown`, `empty`, `anomaly` (a lagging answer included) and `skipped`, `fallback` (requests a fallback took while it ran), `first` (first fetches made while it ran), `overrun_skipped` (regular boundaries it ran past), `end` (`done`, `deadline`, `sweep_due`, `holiday`, `calendar`, `day_end`) |
| `today` | Since `since_us` (the later of local midnight and the service's start): `requests` to the sources (every source a request reached counts one), `overruns`, `stretched_s` (seconds the regular rounds were stretched beyond `cycle_s`, summed), `max_active`, `capacity_high_us` (when `fetch.capacity_high` was logged, else `null`), `fallback` (`primary_failed`, `primary_paused`: requests a fallback took, each once however many fallbacks it reached) |
| `sources[]` | The chain in rank order: `name`, `role` (`primary`, `fallback`), `rank` (0 the primary, then 1, 2, …), `serving` (the first of the chain whose breaker lets a request: the next request goes to it), `breaker` (`state` `closed`, `open`, `half_open`; `until_us`, `consecutive`, `backoff_s`, `trips` since the start, `last_reason`), `clock_skew_ms`, and `today`: requests by outcome (`ok`, `unknown`, `empty`, `anomaly`, `blocked`; outcomes as in the fetch log, so a lagging answer is `ok`), breaker `trips`, and `latency_ms` with `p50`, `p95`, `max` and `buckets` (`[upper bound, requests]` with the bounds 100, 200, 500, 1000, 2000, 5000, 10000 and `null`, the open last one; a percentile is the bound of the bucket holding its rank, at most `max`) |
| `symbols[]` | Every symbol active since the start: `symbol`, `exchange`, `active`, `tier` (`null` when inactive), `subscribers`, `watchlist`, `lingering_until_us`, `unknown`, `empty_streak`, `history` (the history fetch's state), `last_fetch_us`, `last_success_us`, `last_outcome`, `last_source`, `next_fetch_us` with `next_fetch_estimated` (its slot in the running round is exact; at once while it waits for its first fetch, and its place in the next round by tier and success without jitter, are estimates; `null` for an inactive symbol and an unknown one waiting to be asked again), `newest_bar_us`, `fresh_until_us`, `today` (`fetches`, `ok`, `failed` = `anomaly` and `blocked`, `avg_ms`, `max_ms`), and `recent`: its newest 10 requests, oldest first, one per source a request reached (`t_us`, `job` = `first`, `round`, `sweep` or `history`, `source`, `outcome`, `ms`, `late_ms` behind a slot's schedule, `bar_lag_s` = answer time minus the end of the newest complete bar, for an answer with bars) |
| `revise` | The after-close revision (§14.18): `enabled`, `source` (`sse`), `at` (`HH:MM`), `day` (`YYYYMMDD` of the counts, `null` before the first run), `state` (`off`; `idle` until today's run starts, the counts then being of `day`; `running`; `waiting` for the next attempt; `done`; `failed`, given up; `done` and `failed` are today's), `symbols` (with bars of the day), `served` (those the exchange serves), `changed`, `relabeled`, `inserted` (bars), `failed` (symbols whose last request failed), `attempts`, `finished_us`. `null` from a kunlun-quote without it |

`/metrics` counters (each with the `kunlun_quote_` prefix):

| Counter | Meaning |
|---|---|
| `fetch_total{market,outcome}` | Source requests by outcome: `ok`, `unknown`, `empty`, `anomaly`, `blocked` (history requests and every source of the chain included) |
| `source_fetch_total{market,source,outcome}` | The same per source (`tencent`, `eastmoney`, `sina`, `file`, and `sse` for the after-close revision) |
| `revise_bars_total{market,outcome}`, `revise_runs_total{market,state}` | Bars the after-close revision `changed`, `relabeled` or `inserted`; days it finished `done` or `failed` (given up) |
| `fallback_total{market,reason}` | Requests a fallback took, each once however many fallbacks it reached: `primary_failed` (the primary's answer failed) or `primary_paused` (its breaker was open) |
| `source_switch_total{market,to}` | Changes of the active source (the first of the chain whose breaker lets a request): to a later source when the ones before it pause, back when one of them takes requests again; `to` is the source's name |
| `history_total{market,outcome}`, `history_bars_total` | History fetches: `covered` (the store held the window, no request) or the request's outcome; bars they wrote to the store |
| `fetch_latency_ms_sum`, `fetch_latency_ms_count` | Total duration and number of source requests |
| `http_status_total{code}` | HTTP statuses answered by the source |
| `rounds_total{kind}`, `round_overrun_total` | Rounds finished (`regular`, `break_sweep`, `close_sweep`); regular rounds skipped because the previous one still ran |
| `bars_new_total`, `bars_changed_total`, `final_bar_revised_total` | Bars seen first, bars whose content or completion changed, complete bars changed afterwards |
| `bars_rejected_total{reason}`, `price_scale_mismatch_total` | Source bars dropped by the checks (`price`, `ohlc`, `time`); bars with a price finer than the instrument's scale |
| `breaker_trips_total` | Times a breaker opened (any source of the chain) |
| `controls_total{op}`, `controls_refused_total`, `queries_total`, `rejected_peer_total` | Control requests by operation (`sync`, `add`, `remove`, `list`, `invalid`), requests refused as a whole, `0x14` queries, payloads from sources outside `allowed_peers` |
| `admin_queries_total{outcome}` | `0x1A` admin queries answered: `ok`, or the error code (`invalid`, `disabled`, `not_allowed`, `unknown_kind`) |
| `calendar_fetch_total{kind,outcome}` | Requests of the trading calendar: kind `sse_list`, `sse_notice`, `szse_month`; outcome `ok`, `unchanged` (same body as the previous answer of the URL), `parse_failed`, `http_error`, `timeout` |
| `sync_removed_total{subscriber}`, `admin_removed_total` | Symbols removed because a `sync` left them out; subscriptions removed through the admin interface |
| `push_total{subscriber}`, `push_dropped_total`, `catch_up_bars_total` | Batches pushed; batches dropped (queue full, lost connection); bars sent in control answers |
| `db_writes_total{kind,target}`, `db_write_errors_total{class}`, `db_dropped_total{kind}`, `db_replayed_rows_total` | Store writes by kind (`subscriptions`, `subscriber`, `bars`, `fetch_log`, `calendar`, `purge`) and target (`primary`, `buffer`); failed attempts (`transient`, `permanent`); writes given up; buffer rows copied to MySQL |
| `db_connect_attempts_total`, `db_connect_failures_total`, `db_health_checks_total`, `db_health_check_failures_total`, `db_disconnects_total`, `db_migration_checks_total` | MySQL connection supervisor |

Gauges: `ready`, `server_epoch`, `active_symbols{market}`, `effective_cycle_s{market}`, `breaker_open{market}` (the
primary's breaker), `clock_skew_ms{market}` (the primary's clock), `fallback_active{market}` (with fallbacks: 1 while
a fallback is the active source), `source_breaker_open{market,source}` and `source_clock_skew_ms{market,source}`
(every source of the chain), `symbol_stale{market}`,
`history_pending{market}` (active symbols whose history comparison or fetch is still to come),
`subscriptions{subscriber}`, `subscriber_online{subscriber}`, `orphan_subscriptions{subscriber}`, `db_mode{mode}`,
`db_buffer_rows`, and `db_queue_ops`. With `[calendar] enabled = true` also `calendar_version` (version of the
effective calendar), `calendar_year_applied{year}` (1 when the year has an applied version; last year, this year, next
year, and every year with a version), `calendar_next_year_applied`, `calendar_pending` (versions with the status
`pending`), and `calendar_alerts{level}` (calendar alerts in force at `warn` and at `error`).

Log keys worth alerting on:

| Key | Meaning |
|---|---|
| `quote.cna: breaker.open`, `fetch.anomaly` | A source failed or blocked requests; that source pauses (`source=` names it) |
| `quote.cna: source.fallback`, `source.primary` | The active source changed: a fallback takes the requests (`to=`, `rank=`; at warn level when the sources before it paused), or the primary is back |
| `quote.cna: cycle.stretched`, `round.overrun` | More symbols than one cycle fetches; rounds running late |
| `quote.cna: clock.skew` | The local clock differs from a source's (`source=` names it; each source has its own clock) |
| `quote.cna: holiday.detected` | A trading day was judged a holiday from the answers. order and account still treat it as a trading day: close it with an emergency change (`POST /admin/calendar/override`, §14.15), or add it to the holiday files when the calendar is off |
| `quote.cna: bar.revised` | A source changed a bar after it was complete (`source=` names it: the primary, or a source ranked before the one that gave the bar) |
| `quote.cna: revise.give_up` (warn), `revise.failed`, `revise.retry` | The after-close revision gave the day up with symbols still failing (`reasons=`; they keep the chain's bars), a symbol's request failed, the next attempt is due (§14.18) |
| `quote.server: sync.bulk_remove` | A `sync` removed more than `bulk_remove_warn` symbols |
| `quote.registry: orphan` | Orphan subscriptions (once a day) |
| `quote.db: mysql.unreachable`, `buffer.long`, `queue.full` | The store switched to the buffer, has buffered for `alert_after_ms`, or dropped writes |
| `quote.calendar: alert event=… level=…` | A trading calendar alert in force (each one logged once a day per level, §14.15) |
| `quote.calendar: rows.unavailable` | The calendar's rows could not be read at start (MySQL unreachable); it serves its snapshot file, or the holiday file, until `quote.calendar: loaded` |
| `quote.calendar: year.rejected`, `crawler.unavailable` | A notice broke the checks (its version is rejected); the crawler's HTTP client could not be built (the calendar is served without crawling) |
| `quote.server: admin.invalid`, `admin.refused` | An admin query that cannot be read, or from a client not in `[admin_query] clients` |
| `quote.metrics:` | Periodic counter line (`metrics_interval_ms`) |

### 14.15 `[calendar]` (A-Share Trading Calendar)

kunlun-quote keeps the A-share trading calendar: crawling, it reads the SSE holiday notices at the sites you configure
and checks them day by day against the SZSE month calendar; it records every version of every year in its store
(§14.6), and serves the effective calendar to
its own A-share module, to order (K19, §5.11), and to account (K30, §4.15). The holiday file (§11) is imported once
per year and stays the fallback. Off (the program default), the holidays come from `[markets.cna] holidays_file`
alone, as without the calendar.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `true` | Keep the calendar. `false`: the holiday file alone, nothing written, `/admin/calendar` answers 404, answers carry no calendar |
| `crawl` | Boolean | `true`; templates `false` | Fetch the exchange sites. `false`: import the holiday file and serve the calendar without any request (years are then added with `POST /admin/calendar/import`) |
| `sse_list_url` | `http(s)` URL; required while `enabled` and `crawl` are both true | `""` (none) | SSE holiday list page |
| `sse_base_url` | `http(s)` URL; required like `sse_list_url` | `""` (none) | Site the list's relative links resolve against |
| `szse_month_url` | `http(s)` URL containing `{month}`; required like `sse_list_url` | `""` (none) | SZSE month calendar; `{month}` stands for `YYYY-MM` |
| `user_agent` | String, not empty with `crawl = true` | `"kunlun-quote/<version> (trading-calendar; +https://github.com/fatfingererr/kunlun)"` | `User-Agent` of the calendar's requests (the service, its version and the project; no personal data) |
| `request_timeout_ms` | Integer (milliseconds) > 0 | `10000` | Timeout of one whole request |
| `min_interval_ms` | Integer (milliseconds) | `2000` | Least time between the starts of two requests to one host |
| `max_list_pages` | Integer 0..=5 | `2` | Further list pages read when the first one does not reach back to a year whose annual notice is needed |
| `run_day` | Integer 1..=28 | `1` | Day of the month of the monthly run |
| `run_at` | `"HH:MM"`, local time of `[markets.cna] timezone` | `"20:30"` | Time of the scheduled runs |
| `december_daily_from` | Integer 1..=31 | `10` | Day of December from which the run is daily until next year has an applied version |
| `startup_delay_s` | Integer (seconds) | `300` | Delay after the start of a due startup run |
| `auto_apply` | `"new_year_cross_checked"` or `"never"` | `"new_year_cross_checked"` | `new_year_cross_checked`: a year without an applied version is applied without an administrator once its SSE notice passes the checks and SZSE agrees day by day. `never`: every new year waits for an administrator |
| `provisional_new_year` | Boolean | `true` | 1 January of this year and next year, when it is a weekday and its year has no applied version, is a provisional holiday |

```toml
[calendar]
enabled = true
crawl = true
sse_list_url = "<sse-holiday-list-page>"
sse_base_url = "<sse-site-root>"
szse_month_url = "<szse-month-calendar-endpoint>?month={month}"
request_timeout_ms = 10000
min_interval_ms = 2000
max_list_pages = 2
run_day = 1
run_at = "20:30"
december_daily_from = 10
startup_delay_s = 300
auto_apply = "new_year_cross_checked"
provisional_new_year = true
```

The calendar's requests use their own HTTP client: the configured `User-Agent`, gzip, no cookies, and neither the
breaker nor the pacing of the K-line sources (§14.9–§14.11); bodies over 4 MiB count as failed. Each request writes a
`quote_calendar_fetch` row and counts in `calendar_fetch_total{kind,outcome}`. Crawling, the Trading Platform host needs access to the
configured sites ([deployment §2.5](deployment.md#25-market-data-kunlun-quote)). The placeholders above stand for
URLs you obtain yourself ([deployment, Data sources](deployment.md#data-sources)).

**Start.** quote reads the calendar's rows and rebuilds every year's versions; the calendar version is the largest
recorded one (its own snapshot file keeps a version that changed without a row, such as a moved provisional day). Each
year of the holiday file without an applied version then gets one: `source = file`, `status = applied`,
`decided_by = auto`, `reason = bootstrap`, `cross_check = skipped`, its weekdays only (`quote.calendar: file.imported`;
a year without a weekday is skipped, `file.year.skipped`; a year that breaks the checks of a date list is imported
anyway and logged as `file.year.suspect`; a year that already has an applied version is left alone, `file.ignored`).
When the rows cannot be read (MySQL unreachable at start), quote serves its own snapshot file, or the holiday file
alone, records nothing, and reads the rows again every 10 seconds until it can (`quote.calendar: rows.unavailable`,
then `loaded`).

**A run of the crawler.**

1. Read the SSE list page; a page without any holiday notice ends the run (`layout_changed`).
2. Fetch the annual notice of every year from last year to next year, unless the year's applied version came from
   that very page, and the single-holiday notices of applied years listed on or after the day their version was
   decided (each once per process).
3. Parse the notices and check them (V1–V6). Where the decision depends on SZSE, read its twelve months of the year
   (stopping at the first month it has not published); this month and next month are read as well.
4. Decide every year (below) and record the versions.
5. Compare SZSE's remaining days of this month and next month with the effective calendar: a difference is an alert
   (`calendar.mismatch`), never a change.

A run's outcome is `failed` (a request failed: network, HTTP status, timeout; retried), else `layout_changed` (a page
could not be used), else `parse_failed` (a notice broke the checks), else `ok` (rows were recorded), else
`unchanged`. A failure never changes the effective calendar.

| Check | Rule |
|---|---|
| V1 | Every closed date is in the notice year, or from 21 December of the year before |
| V2 | Every stated weekday is the real weekday of its date |
| V3 | Every closure states its reopening day, the first weekday after it that the notice does not close |
| V4 | The year has 10 to 25 weekday holidays |
| V5 | At least 6 closures, 1 January among them |
| V6 | No weekday closed twice; no stated weekend closure is a weekday |
| V7 | SZSE has published the twelve months of the year and its weekday closures equal the SSE holidays (`cross_check`: `szse_match`, `szse_mismatch`, `szse_unpublished`, `szse_unavailable`, `skipped`) |
| V8 | A new version of an applied year removes no date |
| V9 | A version with the dates of the applied version is not written again |

| Year | Result |
|---|---|
| The notice breaks V1–V6 | A `rejected` version (once per page and content), alert `calendar.layout.changed`; the calendar does not change |
| No applied version, SZSE agrees, `auto_apply = "new_year_cross_checked"` | Applied (`decided_by = auto`, `reason = cross_checked`); the calendar version rises and is pushed |
| No applied version, SZSE has not published every month | Pending with `reason = waiting_szse` (year state `waiting_szse`); every run decides it again and applies it once SZSE agrees |
| No applied version, SZSE unreachable (the run also fails and is retried), SZSE differs, or `auto_apply = "never"` | Pending for an administrator (`szse_unavailable`, `szse_mismatch`, `auto_apply_off`; year state `pending_admin`) |
| Applied from SSE, the same dates | Nothing (V9) |
| Applied from the holiday file or an import, the same dates, SZSE agrees | Source upgrade: an applied `sse` version with `replaced_source` replaces it; the calendar version does not change and nothing is pushed |
| The same, SZSE not published or unreachable | Unchanged; the next run tries again |
| The same, SZSE differs | Pending for an administrator (`szse_mismatch`), alert `calendar.mismatch` |
| Applied from the holiday file, the notice adds dates and removes none | Decided as a year without an applied version (above): applied once SZSE agrees, `replaced_source = file` |
| Applied, the notice removes dates (or adds dates to an `sse` or `import` version) | Pending for an administrator (`removes_dates`, `adds_dates`), alert `calendar.mismatch` |
| A single-holiday notice of an applied year differs from it (compared from its first closed day to its reopening day) | Pending for an administrator, alert `calendar.mismatch` |

An applied version supersedes the year's previous applied version and its other pending versions. A pending version
with the same dates is decided again by every run instead of being written again; a version an administrator or a
check rejected is not proposed again from the same page with the same dates.

**Schedule** (local time of `[markets.cna] timezone`; one run at a time):

| Trigger | When |
|---|---|
| `monthly` | Day `run_day` of every month at `run_at` |
| `december_daily` | Every day at `run_at` from day `december_daily_from` of December until next year has an applied version; also every day of a year that has none (so on into January) |
| `startup` | Once, `startup_delay_s` after the start, when this year has no applied version or, from November on, next year has none |
| `retry` | After a failed run: 2, 4, 8, and 16 minutes later (each ±20 %), at most 4 times; then the next scheduled run waits |
| `manual` | `POST /admin/calendar/check` |

A startup or retry run that falls on a trading day between 09:00 and 15:30 waits until 15:30; scheduled and manual
runs are never moved.

**Effective calendar.** The applied version of every year, the emergency changes in force (the latest per day wins),
and the provisional 1 January (`provisional_new_year`). A change of its dates (`sha256`), of the years with an applied
version, or of the emergency changes in force raises the calendar version by one, replaces the A-share module's
holidays (a trading day that became a holiday stops its fetching and announces `non_trading_day`; a holiday that
became a trading day resumes), rewrites `{[quote] data_dir}/calendar/`, and pushes the calendar to the subscribers that
declared the `calendar` feature (`quote.calendar: changed version=… cause=…`). A new local day can shift the
provisional days and is such a change too. Control answers of those subscribers carry the calendar, and a `0x14`
query with `calendar: true` gets it in its answer. A calendar without a version (no row, no holiday file, no snapshot
file yet) is never served: consumers then keep their cache or holiday file.

**Alerts** (in `/admin/calendar`, the `0x1A` status, and `calendar_alerts{level}`; each logged once a day per level as
`quote.calendar: alert event=… level=…`):

| Event | Level | In force while |
|---|---|---|
| `calendar.next_year.missing` | `warn` from 15 December, `error` from 25 December | Next year has no applied version; from 1 January a year without one is `error` all along (only its 1 January is provisionally closed) |
| `calendar.pending` | `warn` | A version waits for an administrator (one waiting for SZSE does not count) |
| `calendar.mismatch` | `error` | A version waits because its dates differ from SZSE's or from the applied version, or the last run found SZSE's coming days differing from the calendar |
| `calendar.fetch.failed` | `warn`, `error` from the third failure in a row | The last runs failed (network, HTTP status, timeout) |
| `calendar.layout.changed` | `error` | The last run read a page it could not use: a list without any holiday notice, a notice without any closure or breaking V1–V6, an unreadable SZSE answer |
| `calendar.applied` | `info` | A version was applied within the last 24 hours |

The last run, the retry, and the alerts that come from runs are kept in memory only: after a restart they are empty
until the next run (the requests stay in `fetches`).

**Status** (`GET /admin/calendar` on the admin port): `enabled`, `calendar_version`, `sha256`, `version_applied_us`,
`years` (each with `state`: `applied`, `waiting_szse`, `pending_admin`, or `missing`, and for an applied year
`revision`, `source` (`sse`, `file`, `import`), `decided_by`, `applied_us`, `holiday_count`, `cross_check`,
`notice_title`, `notice_date`, `replaced_source`; a missing year lists its `provisional` days), `pending` (each with
`revision`, `reason`, `cross_check`, and the dates `added` and `removed` compared with the applied version),
`last_run` (`trigger`, `started_us`, `finished_us`, `outcome`, `requests`, `detail`), `next_run_us` (null with
`crawl = false`), `retry` (`attempt`, `next_us`), `alerts`, `overrides` (the emergency changes in force with their
`id`), `upcoming_holidays` (the next ten weekday closures), `fetches` (the newest 20 requests), `loaded` and
`load_error` (whether the rows could be read), and `crawl`.

**Administrator actions** (admin port, loopback only). Parameters come from the query string or a JSON object body
(the body wins, at most 256 KiB). Every write records `actor` (at most 64 characters, `admin` when absent) and `reason`
(`manual` when absent, `import` for an import), logs `quote.calendar: admin.<action>`, and answers 200 with the same
JSON as `GET`; errors answer `{"error":"…"}` with 400 (bad parameters, broken checks), 404 (no such version or
change), 409 (not pending, no change, a run in progress, `crawl disabled`), 413 (body too large), or 503 (the rows are
not loaded).

| Method and path | Effect |
|---|---|
| `POST /admin/calendar/check` | Run the crawler now and answer once the run is done (`last_run` is this run) |
| `POST /admin/calendar/apply?year=Y&revision=N` | Apply pending version `N` of `Y`; the year's applied version and its other pending versions are superseded |
| `POST /admin/calendar/reject?year=Y&revision=N` | Reject pending version `N` of `Y`; it is not proposed again for the same page and dates |
| `POST /admin/calendar/override` | Emergency change of one weekday from today to the end of next year: `{"date":"YYYY-MM-DD","closed":true}` closes it, `"closed":false` reopens a holiday (`closed` defaults to `true`); 409 when the day already is so |
| `POST /admin/calendar/override/revoke?id=I` | Revoke emergency change `I` (`overrides[].id`) |
| `POST /admin/calendar/import` | `{"year":Y,"text":"…"}` for last year to next year: the text of the annual notice (checked with V1–V6) or one `YYYY-MM-DD` per line (`#` starts a comment; checked with V1 and V4–V6); both with V8 against the applied version; the year is then applied with `source = import`. 400 with the broken rules, 409 when the dates equal the applied version's |

```bash
curl -s http://127.0.0.1:9131/admin/calendar | jq '{calendar_version, sha256, years, pending, alerts, next_run_us}'
curl -s -X POST http://127.0.0.1:9131/admin/calendar/check
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/apply?year=2027&revision=2&actor=ops&reason=checked'
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/reject?year=2027&revision=2&actor=ops&reason=parser'
curl -s -X POST http://127.0.0.1:9131/admin/calendar/override \
  -d '{"date":"2027-07-21","closed":true,"actor":"ops","reason":"typhoon closure"}'
curl -s -X POST 'http://127.0.0.1:9131/admin/calendar/override/revoke?id=<id>&actor=ops'
jq -Rs '{year: 2027, actor: "ops", text: .}' notice-2027.txt \
  | curl -s -X POST http://127.0.0.1:9131/admin/calendar/import --data-binary @-
```

Each change reaches order and account at once (K19, K30); nothing restarts.

**Rollback.** `enabled = false` and a restart return quote to the holiday file alone; its rows stay in the store and
are used again when the calendar is turned back on. order and account then receive no calendar and keep their cached
one for the years it covers: set their `[calendar] source = "file"` as well (§5.11, §4.15) to return them to the
holiday file. A kunlun-quote binary without the calendar refuses a store that has migration 3 (exit code 6): before
starting one, delete the row `version = 3` from `_quote_migrations` of the store (MySQL `kunlun_quote` or the SQLite
file) and of the buffer file when it exists; the tables stay, and a later start of a binary with the calendar applies
the migration again.

### 14.16 `[admin_query]` (Read-Only Admin Queries, `0x1A`)

The listener answers `QuoteAdminQuery` payloads (`0x1A`, [internal protocols §12.12](protocols/internal.md)) with the
calendar's status for kunlun-system's `calendar.status` and the fetch status for its `quote.fetch_status` (K31, its
`[quote_admin]`, §7.17). A query changes nothing, never starts a crawl or a fetch, and is answered from memory; its
source must still pass `[listener] allowed_peers`.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `true` | Answer admin queries; `false` answers each one with the error `disabled` |
| `clients` | Array of names (1–32 letters, digits, `-`, `_`) | `["system"]` | `client` names allowed to query; others get the error `not_allowed`. Must not be empty while enabled |

```toml
[admin_query]
enabled = true
clients = ["system"]
```

Every query is answered with envelope status `STATUS_OK` and a `QuoteAdminAnswer`, checked in this order: a query that
cannot be read or breaks a message rule → `invalid`; `enabled = false` → `disabled`; a client not in `clients` →
`not_allowed`; a `kind` other than `calendar_status` and `fetch_status` → `unknown_kind`; a `market` other than `cna`
→ `invalid`; for `calendar_status`, `[calendar] enabled = false` → `disabled`. Otherwise a `calendar_status` query's
`result` is the status of `GET /admin/calendar` limited to last year, this year, next year, and the years with pending
versions (without `fetches`); a `fetch_status` query's `fetch` is the status of `GET /admin/fetch` (§14.14), at most
4,096 symbols (beyond that the active ones first, then the most recently fetched). Counted in
`admin_queries_total{outcome}`. A query that cannot be read (`quote.server: admin.invalid`) and a client not in
`clients` (`admin.refused`) log warnings; the other answers log debug lines (`admin.answered`, `admin.disabled`,
`admin.unknown_kind`).

### 14.17 `[markets.cna.instruments]` (Daily Instrument Master)

kunlun-quote builds the A-share instrument master (商品档) of every trading day: code, name, exchange, board, trading
status, flags, base price (previous close, or the ex-dividend reference price), price limits, order sizes, listing
date, share counts, and industry of every listed share of `boards`. Each version replaces the day's rows and header in
one transaction of the primary store (`quote_instrument_day`, `quote_cna_instrument`, migration 4; never the MySQL
buffer: while MySQL is unreachable an attempt fails and is retried), then rows older than the newest `keep_days`
ready days are deleted and the version is pushed as an `instruments` event to the subscribers that declared the
feature (the gateway, which tells its logged-in clients). kunlun-data reads it (§12.15). It is reference data: no
order is refused because of it, and the instrument file (`instruments.toml`, §10) is unaffected.

| When (`[markets.cna] timezone`) | What |
|---|---|
| The day starts, and at startup | The day's header: `pending` on a trading day, `non_trading` otherwise |
| `fetch_at` on a trading day, or at once when the service starts later without a version of the day | The **pre-open version**: before the opening auction (the first session's start) the limits are computed from the previous close (`limit_source` computed) unless the source already serves the new day (`rolled_cleared_pct`); from then on the source's values. A first version from `confirm_at` on is a confirmed one |
| `confirm_at`, with a version that is not confirmed | The **confirmation**: the primary source alone, its own base prices and limits; `mismatch` counts the rows that differ from the version it replaces |
| After a failed attempt | Again after `retry_minutes` (the last value repeats), until `deadline` |
| `deadline` | No more attempts; a day without a version turns `failed` (the newest ready day stays in use), a confirmation that never succeeded leaves the pre-open version |
| `industries_at`, with a source in `industries` | The **industries**: read when they were not read since the service started, or `industries_days` days ago; a reading that fails waits for the next trading day |

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; template `true` (`deploy/compose` template `false`) | Build the master. Off: nothing is fetched; stored days stay readable |
| `fetch_at` | `HH:MM` | `"08:00"` | Time of the pre-open version |
| `confirm_at` | `HH:MM` or `""` | `"09:20"` | Time of the confirmation; `""` turns it off. Must lie between `fetch_at` and `deadline` |
| `deadline` | `HH:MM` | `"15:00"` | Last time of an attempt |
| `retry_minutes` | Array of minutes > 0 | `[1, 2, 4, 8, 15]` | Waits before the retries of a failed attempt |
| `boards` | Array of `sse_main`, `star`, `szse_main`, `chinext`, `bse`, no repeats | the first four | Boards collected; `bse` adds the Beijing Stock Exchange (shown, not tradable) |
| `source` | `"file"`, `"eastmoney"`, or `"sina"` | `"file"`; templates `"file"` | Primary source. `file`: recorded list answers in `files_dir` (`clist_{board}.json`, one file per board, in the format of Eastmoney's list endpoint); no network. The vendor sources need a kunlun-quote built with the cargo feature `cn-vendor-sources` and their endpoint below: `eastmoney`, Eastmoney's list endpoint page by page per board (names, base prices, limits, listing dates, share counts, status); `sina`, Sina's `hs_a` node list (names and base prices; kunlun computes the limits) |
| `fallback` | `"file"`, `"eastmoney"`, `"sina"`, or `"none"` | `"none"` | Source of a pre-open attempt whose primary fails or whose breaker is open; never used for the confirmation; must differ from `source` |
| `exdiv` | `"file"`, `"eastmoney"`, or `"none"` | `"file"` | The day's ex-dividend list (`file`: `files_dir/exdiv_{YYYYMMDD}.json`, absent = none that day; `eastmoney`: Eastmoney's data center, a vendor source), used to correct computed limits on ex-dates; a failure is logged and the version goes on |
| `min_interval_ms` | Integer > 0 | `1000` | Least time between two requests of an attempt, apart from the bar fetches' pace |
| `jitter_pct` | Integer 0..=50 | `20` | Each wait moves by up to this share |
| `request_timeout_ms` | Integer > 0 | `5000` | Timeout of one request |
| `keep_days` | Integer 1..=30 | `3` | Ready trading days kept; a failed day never deletes older ones |
| `min_rows` | Integer | `4000`; templates `10` (16 recorded shares) | A version with fewer rows (or a board without rows, or limits not around their base) is not published; the attempt fails |
| `max_change_pct` | Integer 0..=100 | `5` | A row count further than this from the previous ready day's is published but logged (`rows.changed`) and counted |
| `suspended_codes` | Array of integers | `[]` | Eastmoney trading status (`f292`) values that mark a share suspended |
| `rolled_cleared_pct` | Integer 0..=100 | `90` | Share of normal rows without a last price from which a pre-open list counts as the source's list of the new day (its values are then taken); `0` never before the opening auction |
| `files_dir` | Path | `"instruments_fixture"` | Directory of the `file` sources, relative to this file; read again at every attempt |
| `industries` | `"file"`, `"sina"`, or `"none"` | `"none"` | Source of the industries of the shares. `none`: a share has the industry its list names (Eastmoney's does, Sina's does not), else the one it had in the newest ready day. `file`: `files_dir/industries.json`, `{"industries":{"银行·股份制银行":["000001","600000"]}}`. `sina`: the Shenwan classification in Sina's tree of nodes and the node list of each second-level industry, a vendor source (cargo feature `cn-vendor-sources`) |
| `industries_at` | `HH:MM`, not before `deadline` | `"16:30"` | Local time the industries are read at on a trading day |
| `industries_days` | Integer 1..=90 | `7` | Days until they are read again; the service also reads them on the first trading day after its start |

With a source in `industries`, its classification counts for every share it knows, whatever the list says, and the
list's own only for the others, so a master never mixes two. An industry is written in two levels joined by `·`
(`有色金属·工业金属`), or as one name where both levels are the same. The reading runs apart from the attempts, at
`min_interval_ms` (some 170 requests, three to five minutes), under a breaker of its own with the settings of
`[markets.cna.instruments.breaker]`. When it covers at least 80% of the newest ready day and changes an industry of it,
that day is published again as its next revision, all else as it was, and pushed; every later version starts with the
industries. A reading that fails or covers less changes nothing. By hand: `POST /admin/instruments/industries` or
`kunlun-quote instruments industries` (through the running service only; the answer names the codes, the day, its new
revision and the rows changed; 409 with the master disabled, 502 when nothing was taken).

`[markets.cna.instruments.eastmoney]` (`clist_url`, `exdiv_url`, `referer`, `exdiv_referer`) and
`[markets.cna.instruments.sina]` (`node_url`, `tree_url`, `referer`) hold the endpoints of the vendor sources: no defaults (the
referers default to `""`, none sent); with `enabled = true` a source in use needs its URL (`industries = "sina"` both `node_url`
and `tree_url`), or kunlun-quote refuses to start naming the key, and the host must reach it ([deployment, Data sources](deployment.md#data-sources)). `[markets.cna.instruments.limits]` holds the price-limit
percentages (`sse_main`, `szse_main` 10, `main_risk_warning` 10 for ST and \*ST shares of the main boards, `star`,
`chinext` 20, `bse` 30) and the trading days without a limit after a listing (`ipo_free_days_main`, `_star`,
`_chinext` 5, `_bse` 1); a rule change of the exchanges is a change there. `[markets.cna.instruments.breaker]`
(`trip_after = 3`, `block_statuses = [403, 429, 456]`, `backoff_ms = [30000, 600000]`) is the primary source's breaker,
apart from the bar sources' breakers.

A fetch by hand: `POST /admin/instruments/fetch?market=cna&phase=preopen|confirm[&force=1]` (answers once the version
is published, with the phase `manual`; `confirm` takes the primary's values alone; 409 on a day that does not trade
without `force`, or with the master disabled; 502 when the attempt fails), or `kunlun-quote instruments fetch`
(through the running service, which also tells its subscribers, else in this process). `GET /admin/instruments` shows
the schedule, today's state (revision, phase, failures, next try), the breaker, the last attempt, the last reading of
the industries and the stored days;
`kunlun-quote instruments status|show` print the stored days and one row. A process started with
`KUNLUN_QUOTE_INSTRUMENTS_CLOCK_FILE` naming a file runs this schedule on the RFC 3339 instant held in the file (the
end-to-end tests move it); everything else keeps the system clock.

Each request writes a row of the fetch log (`symbol` = `<board>:p<n>`, `sina:p<n>`, `exdiv`, or for the
industries `industries` and `<node>:p<n>`). Counters:
`instrument_fetch_total{source,result}`, `instrument_requests_total{source,outcome}`, `instrument_fallback_total{to}`,
`instrument_gave_up_total{step}`, `instrument_industries_total{source,result}`, `instrument_row_change_total`; gauges (while enabled): `instrument_enabled`,
`instrument_breaker_open`, `instrument_day_status`, `instrument_attempts`, `instrument_rows{board}`,
`instrument_computed_rows`, `instrument_mismatch`, `instrument_name_outside_gb2312`, `instrument_last_publish_us`.
Log keys worth alerting on: `quote.instruments: failed`, `gave_up` (the day stays without a version), `fallback`,
`mismatch`, `rows.changed`, `exdiv.failed`, `industries.failed`.

### 14.18 `[markets.cna.revise]` (After-Close Revision by the Exchange)

The vendor chain (§14.10) serves the session. After the close, the day's bars of the Shanghai-listed symbols are
revised from the SSE's own 5-minute bars (`[markets.cna.source.sse]`), the most accurate source of those bars: they
become the exchange's for good. The SZSE publishes no intraday bars, so the bars of Shenzhen symbols stay as the
chain gave them.

| Key | Type | Default | Description |
|---|---|---|---|
| `enabled` | Boolean | `false`; templates `false` | Run the revision. It needs `[markets.cna.source.sse] base_url` (no default; kunlun-quote refuses to start without it) and access to that endpoint |
| `source` | `"sse"` | `"sse"` | The exchange source; another kind is refused (exit code 2) |
| `at` | `"HH:MM"`, not before `[markets.cna.schedule] close_sweep_deadline` | `"15:20"` | Local time of the first attempt on a trading day, after the close sweep |
| `retry_s` | Integer (seconds) ≥ 1 | `600` | The symbols that failed are asked again this long after the end of their attempt |
| `give_up_at` | `"HH:MM"`, after `at` | `"18:00"` | No attempt starts at or after this time: the symbols still failing are given up for the day |

The timing keys are checked while `enabled = true`.

- **When.** On a trading day (not a holiday of the calendar, nor one detected from the answers) at `at`. A service that
  starts later on a trading day, before `give_up_at`, revises the day at once. It runs once per day and service run;
  a second run (a restart) asks again and changes nothing that is already the exchange's.
- **Which symbols.** Every symbol whose bars of the day the service holds in memory: each symbol fetched in this run,
  and after a restart every active symbol (its stored bars are loaded at startup). `symbols` counts them, `served`
  the Shanghai-listed ones; only these cause requests. A symbol first subscribed after the day's revision keeps the
  chain's bars of that day (`bars-refetch --source sse` revises it later).
- **Requests.** One per served symbol for the day's 48 bars, with `[markets.cna.source] history_timeout_ms`, beside
  the regular fetches like a history request: each takes the request pace (`min_interval_ms`), one at a time, and waits
  while a regular fetch is due. The chain's breakers do not hold it back. Requests count in
  `source_fetch_total{source="sse"}` and the fetch log, not in the chain's statistics of the fetch status.
- **Per bar** (complete bars of the day only): a bar that differs (prices at the instrument's scale, or volume), or was
  not complete, is **revised** with the exchange's values (`changed`); an identical complete bar is **relabeled**
  (`relabeled`): the same values under `source = "sse"`, so the whole day is the exchange's; a bar the service lacks is
  **inserted** (revision 1). Each takes the next revision and goes the regular way: memory (above every chain source,
  §14.10 "Complete bars"), the store, and one update per symbol to the subscribers (order, position, gateway), which
  see an ordinary higher revision. The update carries the freshness of the next session (09:40:30 with the defaults).
- **Failures.** A request that fails (an anomaly, a timeout, an unknown symbol, no bars) or an answer that lacks a
  complete bar of the day the service holds makes the symbol fail; the bars it did bring are applied. When an attempt
  is over, the failed symbols, and only they, are asked again `retry_s` later; an attempt that could not start
  before `give_up_at` is not made, and the day is given up (`quote.cna: revise.give_up` at warn level, with the reasons).
- **State.** `/admin/fetch` (and the K31 fetch status, §14.16) shows `revise` (§14.14 "Fetch status"); the
  manager-app's 行情订阅 page shows one line in the sources card (`盘后校正：上交所 15:20 已完成，改 N / 标 M / 失败 K`),
  `kunlun-cli manager quote fetch-status` one `revise:` line. Logs: `quote.cna: revise.start` (each attempt),
  `revise.failed`, `revise.retry`, `revise.done`, `revise.give_up`. Counters: `revise_bars_total{market,outcome}`,
  `revise_runs_total{market,state}`.
- **Past days.** The revision covers the current day. To make the stored days before it the exchange's, run
  `kunlun-quote bars-refetch --source sse --from <oldest stored day>` once with the service stopped (§14 "bars-refetch").
- **What subscribers do with a revision after the close.** order has expired the day's orders at the close and
  matches no bar it has processed again; position takes the revised 15:00 bar as the day's close and mark; the gateway
  forwards the update to its clients, whose queue holds at most four bars per symbol, so a connected client may get
  only the newest of a symbol's revised bars at once.

---

## 15. Desktop Apps (`connection.env`, `.env`)

The desktop Apps, `kunlun-trading-app` (`apps/kunlun-trading-app`) and `kunlun-manager-app`
(`apps/kunlun-manager-app`, the App of admins and fund managers), read two dotenv files with the syntax of §1.8.3:
`connection.env`, the connection, which belongs to the App, and `.env`, the user's own settings. Neither the gateway
address nor the CA certificate can be set in the Apps' windows; their sign-in forms take only the account (or
username) and the password.

### 15.1 `connection.env`

`connection.env` next to the executable (the package or installation folder) says where the App connects. Packages
and the manager-app's installer provide it, every trading-App update replaces it as a whole, and nobody edits it by
hand; the CA certificate it points to (`certs/ca.pem`) is never part of an update. `--connection-file <path>` names
another file for one run (relative to the working directory); there is no environment variable for that path. The
scripts package and stage the profiles `configs/app-connection/dev.env` (the local gateway of `start-all`) and
`release.env`, shared by both Apps; both are git-ignored and made from the committed `*.env.example` templates
([configs/README.md](../configs/README.md#app-connection-profiles)).

Each key is taken from the process environment when it is set there (development and operations only), else from the
file, else from its default. An empty value counts as not given.

| Variable | Default | Meaning |
|---|---|---|
| `KUNLUN_GATEWAY_ADDR` | `127.0.0.1:8888` | Gateway `host:port`; the host is also the name the gateway certificate is verified against (one of its `--san` values). A value that is not `host:port` is a connection error |
| `KUNLUN_GATEWAY_BACKUP_PORTS` | `8889,8890` | Backup ports of the gateway on the same host, comma-separated, at most 4: tried in order while the address cannot be connected to, and a reconnect starts at the port of the last accepted login; `none` for no backup port. Rules as in §1.5 |
| `KUNLUN_TLS_CA` | `certs/ca.pem;ca.pem` | CA certificate candidates separated by `;`, relative to the folder of `connection.env` (to the working directory when the value comes from the process environment); the first file that exists is used. A value without any path (`;`) is a connection error |
| `KUNLUN_MANAGER_DIRECT_ADDR` | none | manager-app only: `host:port` of kunlun-system's manager listener. When set, the App signs in over plain TCP without the gateway and without a CA; kunlun-system accepts that from a loopback address only, so it serves the proxy host and local development. The trading App ignores the key |

- A connection error (a value above that cannot be used, a `--connection-file` that cannot be read, a file that does
  not parse) never falls back to a default: the App disables signing in and tells the user to contact the operator,
  with the path of its log file.
- The CA file must hold only CA certificates and no private key, and at least one of them must be valid by the
  machine's clock. The Apps check it at start and again at every sign-in, so a CA put in place while the App runs is
  used at the next attempt; fewer than 14 days left shows a warning. After a TLS verification failure, signing in
  (and the trading App's update check) pauses for 20 seconds, which keeps a user below the gateway's ban threshold.
- Without `connection.env` next to the executable every key takes its default. `cargo run` and `cargo tauri dev` put
  no such file into the target directory; `scripts/dev/run-client.ps1` and `run-manager.ps1` stage one
  ([development](development.md#23-running-the-apps-from-source)).
- The first lines of the App's log name the connection file, its origin (`argument`, `exe_dir`, `defaults`), the
  source of each key (`env`, `file`, `default`) and the CA certificate found, with its end of validity.

### 15.2 manager-app `.env`

The manager-app's personal settings are in `.env`, looked up in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`,
`.env` next to the executable (portable package), `.env` in `%APPDATA%\kunlun-manager-app` (installed App;
`$XDG_CONFIG_HOME/kunlun-manager-app` or `~/.config/kunlun-manager-app` elsewhere), then `.env` in the working
directory. Variables set in the process environment take precedence; the App never writes the file. A value that is
not valid is noted in the App's log and on its connection settings page, and the default is used. The template
`apps/kunlun-manager-app/package/.env.example` ships in the App's packages; the trading App's `.env` keys are
described in its package `README.md`.

| Variable | Default | Meaning |
|---|---|---|
| `KUNLUN_MANAGER_USER` | none | Username filled into the sign-in form; a password is never read from the file |
| `KUNLUN_GUI_LANG` | `en` | First interface language, `en` or `zh-CN`; the language chosen in the App takes precedence afterwards |
| `KUNLUN_GUI_TZ` | `Asia/Shanghai` | IANA time zone of displayed times |
| `KUNLUN_MANAGER_RETRY_MAX_MS` | `600000` | Time limit of a write kunlun-system cannot take at the moment (E6100, E6102, a lost answer): it is retried with the same request ID until then, and shown as not completed afterwards |
| `KUNLUN_MANAGER_RETRY_CAP_MS` | `15000` | Longest wait between two retries; the waits start at 1 s and double, ±20 %, and are never shorter than the server's `retry_after_ms` |
| `KUNLUN_MANAGER_RETRY_QUEUE` | `20` | Writes waiting for a retry at once; a further write is refused with "system paused, try later" without being sent |

- `KUNLUN_GATEWAY_ADDR`, `KUNLUN_GATEWAY_BACKUP_PORTS`, `KUNLUN_TLS_CA` and `KUNLUN_MANAGER_DIRECT_ADDR` in `.env` are
  ignored with a note, because the connection comes from `connection.env`; so is `KUNLUN_ALLOW_INSECURE_DEV`: the
  Apps always verify the gateway certificate (only `kunlun-cli --insecure-dev` can skip it, for local development).
- The App writes one log file per run to `logs/` next to the executable, else to `%LOCALAPPDATA%\kunlun-manager-app\logs`,
  else to `logs/` in the working directory.
- Writes waiting for a retry are kept in the App's local storage per gateway address and user, never with passwords or
  tokens; after the next sign-in, those younger than `KUNLUN_MANAGER_RETRY_MAX_MS` continue with their request IDs. The
  gateway address of that key is the one of `connection.env` (the direct address when it is set), also when the
  session went through a backup port.
- `kunlun-cli manager` reads the same three retry variables from its process environment (§1.5).
- Building and packaging the App: [development](development.md) and [deployment](deployment.md#79-manager-app-packages).
