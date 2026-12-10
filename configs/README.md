# configs

Service configuration, shared reference data, and the connection profiles of the desktop Apps. The service
configuration files use TOML. See [`docs/configuration.md`](../docs/configuration.md) for each key's type, default,
and description.

## Directory layout

```text
configs/
├── app-connection/             Connection profiles of the trading App and the manager App (connection.env)
│   ├── dev.env.example         Template of dev.env (git-ignored): the local gateway of start-all (127.0.0.1:8888)
│   └── release.env.example     Template of release.env (git-ignored): the deployment's gateway, packaged into every App release
├── examples/
│   └── quote-cn-vendors.toml   The sections of quote.toml for HTTP market-data sources, every endpoint a placeholder (needs the cn-vendor-sources build)
└── dev/                        Local development (all services on one host over loopback, no network access beyond it)
    ├── clients.toml            Shared by account and dispatch: status, market access, password hashes
    ├── instruments.toml        Read by account, position, and quote: market, exchange, price precision, and lot/quantity limits (static trading settings, not the daily instrument master)
    ├── gateway/gateway.toml    gateway: TLS, relays, market data, bar and instrument master pages ([instruments])
    ├── dispatch/dispatch.toml
    ├── account/account.toml    account: gate, WALs, off-hours queue and its trading calendar from kunlun-quote (K30)
    ├── account/routes.toml     account-to-order routing table (single order endpoint)
    ├── order/order.toml        order: engines (A-shares fill at once, fill_mode = "instant"), the subscription at kunlun-quote and its trading calendar for fill_mode = "quote_bar"
    ├── reply/reply.toml
    ├── data/data.toml          data: database (SQLite by default), intake, spool, bar and instrument master queries from kunlun-quote's SQLite file ([bars], [instruments] source = "sqlite_file"), system store
    ├── position/position.toml  positions and PnL: fee and tax rules, marks, quotes, export, FIX-log read-back
    ├── position/marks.toml     manual marks (template, nothing listed)
    ├── position/quotes.toml    quotes of the development quote source ([quote] source = "file")
    ├── position/quote_watchlist.toml  symbols always on position's quote list
    ├── quote/quote.toml        market data (order host): listener, subscriber allowlist, store, A-share fetch schedule, the file source, trading calendar (imported, not crawled), admin queries, daily instrument master from recorded lists ([markets.cna.instruments])
    ├── quote/bars_fixture/     recorded 5-minute bars of the file source ({symbol}.json)
    ├── quote/instruments_fixture/  recorded instrument lists of the file sources (clist_{board}.json, exdiv_{YYYYMMDD}.json, industries.json)
    ├── quote/cna_holidays.txt  A-share exchange holidays, shared by quote, order, and account's off-hours queue: imported once per year by quote's trading calendar, the fallback for the years the calendar does not cover
    └── system/system.toml
```

## Configuration discovery

1. The `--config <path>` command-line option.
2. If `KUNLUN_CONFIG_DIR` is set: `$KUNLUN_CONFIG_DIR/<svc>/<svc>.toml`.
3. Otherwise: `./configs/dev/<svc>/<svc>.toml`, relative to the working directory.

Other paths:

- Account resolves `routes`, `clients`, `instruments`, and `[offhours_queue.markets.cna] holidays_file` relative to
  `account.toml`; the templates use `routes.toml`, `../clients.toml`, `../instruments.toml`, and
  `../quote/cna_holidays.txt`. Its off-hours queue store is `{[account] data_dir}/queue/offhours.wal`, and its cached
  trading calendar `{[account] data_dir}/{[calendar] cache_dir}/` (`data/account/calendar/`).
- If dispatch `[customer] clients_path` is omitted, it resolves to `$KUNLUN_CONFIG_DIR/clients.toml`, or
  `./configs/dev/clients.toml` when the environment variable is unset.
- System `[launcher.<svc>] config` paths are relative to the working directory; templates use
  `configs/dev/<svc>/<svc>.toml`. A copy of the directory elsewhere can name them
  `${KUNLUN_CONFIG_DIR}/<svc>/<svc>.toml` (and `[bootstrap] import_clients` `${KUNLUN_CONFIG_DIR}/clients.toml`):
  the scripts in `scripts/dev` take `KUNLUN_CONFIG_DIR` from the environment or `.env` and export it.
- Data paths such as `data_dir`, `logs_dir`, and gateway `[logging] dir` are relative to the working directory;
  so is position's `[reconcile] fix_log_dir` (`./logs`, reply's FIX log), which is why position runs in reply's
  working directory.
- Position resolves `instruments`, `[marks] manual_file`, `[opening] file`, and the `[quote]` files relative to
  `position.toml`.
- Quote resolves `[quote] instruments`, `[markets.cna] holidays_file`, `[markets.cna.source] bars_dir`, and
  `[markets.cna.instruments] files_dir` relative to `quote.toml`; its `data_dir` and store files are relative to the working directory, and its trading calendar's files
  live in `{[quote] data_dir}/calendar/`. Order resolves `[engine.cna.quote_bar] holidays_file` relative to
  `order.toml` (the template points at `../quote/cna_holidays.txt`) and keeps its cached trading calendar in
  `{[order] data_dir}/{[calendar] cache_dir}/`.
- The A-share holidays follow kunlun-quote's trading calendar: quote `[calendar] enabled = true`, order and account
  `[calendar] source = "quote"`. The three copies of `cna_holidays.txt` stay the fallback for the years the calendar
  does not cover; keep them identical.

## App connection profiles

`app-connection/` holds the `connection.env` files of the desktop Apps, in the dotenv syntax of the Apps
([`docs/configuration.md` §15.1](../docs/configuration.md#151-connectionenv)): `KUNLUN_GATEWAY_ADDR`,
`KUNLUN_GATEWAY_BACKUP_PORTS` (empty: 8889 and 8890) and `KUNLUN_TLS_CA` (paths relative to the file's folder in the
package, `certs/ca.pem` first). Both Apps share them; `KUNLUN_MANAGER_DIRECT_ADDR` belongs in a file of your own
passed with `-ConnectionFile`, never in a profile.

| Profile | Gateway | CA certificate the scripts take (`-Ca` overrides) | Used by |
|---|---|---|---|
| `dev.env` | `127.0.0.1:8888`, the local cluster of `start-all` | `logs/gateway-dev-ca.pem`, new at every gateway start | `run-client`, `run-manager` (default), `pack-client -Profile dev` (a package named `...-dev`, never an update) |
| `release.env` | The deployment's gateway | `$env:KUNLUN_RELEASE_CA`, else `ReleaseCa` of `scripts/dev/release.local.ps1`, else `kunlun-ca\ca.pem` in the user's home directory (`$KUNLUN_RELEASE_CA` or `~/kunlun-ca/ca.pem` for the `.sh` scripts) | `pack-client`, `pack-manager`, `publish-update` (default), `run-client -Profile release` |

- The release profile is the file every trading-App release carries as `connection.env`: an update that changes it
  moves every installed App to the new address (send it while the old address still works). The CA certificate is
  never part of an update; it goes into the packages handed out by hand as `certs/ca.pem`.
- `scripts/dev/app-connection.ps1` (and `.sh`) is the only place that maps a profile name to its file; the scripts
  refuse a file that has no valid `KUNLUN_GATEWAY_ADDR` and, for packages, a `KUNLUN_TLS_CA` that does not list
  `certs/ca.pem`.
- The profiles are git-ignored (`*.env`); only the templates `dev.env.example` and `release.env.example` are
  committed. Make each profile once on the machine that runs or packages the Apps: copy `dev.env.example` to
  `dev.env` as it is, and `release.env.example` to `release.env` with the deployment's gateway address. The
  `publish-update.ps1` `mac` step copies this machine's `release.env` to the build Mac, so both platforms carry
  the same `connection.env`.
- **Never commit a gateway address.** A tracked connection file with a public (internet-facing) address is refused by
  the scripts; a connection file kept outside the repository is passed with `-ConnectionFile`
  (`--connection-file`).

## Environment variables

No file under `dev/` holds a host address or a secret. They are referenced as `${NAME}` (required)
or `${NAME:-default}` and resolved at startup from the process environment, then from the git-ignored
`.env` in the working directory (or `$KUNLUN_ENV_FILE`). The template with every variable is
[`.env.example`](../.env.example); the rules are in
[`docs/configuration.md` §1.8](../docs/configuration.md#18-environment-variables-and-env).

Host variables hold the peer's address as seen from the host that sets them.

| Variable | Default | Used in | Set on |
|---|---|---|---|
| `KUNLUN_GATEWAY_HOST` | `127.0.0.1` | `gateway/gateway.toml` (dev certificate SAN), `dispatch/dispatch.toml` (`[relay] allowed_peers`), `data/data.toml` (`[ingest] allowed_peers`, bar queries), `quote/quote.toml` (`[listener] allowed_peers`) | gateway, proxy, and order hosts |
| `KUNLUN_PROXY_HOST` | `127.0.0.1` | `gateway/gateway.toml` (`[dispatch] addr`, `[bars] data_addr`), `order/order.toml` (`[report] reply_addr`), `quote/quote.toml` (`[listener] allowed_peers`) | gateway and order hosts |
| `KUNLUN_ORDER_HOST` | `127.0.0.1` | `account/routes.toml` (endpoint), `account/account.toml` (`[calendar] quote_addr`), `system/system.toml` (`[order_heartbeat] addr`, `[quote_admin] addr`), `reply/reply.toml` (`[intake] allowed_peers`), `position/position.toml` (`[quote] addr`), `gateway/gateway.toml` (`[market] quote_addr`) | proxy and gateway hosts |
| `KUNLUN_DB_*` | see `.env.example` | `data/data.toml` (`[database]`) | proxy host |
| `KUNLUN_QUOTE_DB_*` | `sqlite` backend, `./data/quote/quote.sqlite3`; password empty | `quote/quote.toml` (`[database]`, `[database.buffer]`); `KUNLUN_QUOTE_DB_NAME` and `_SQLITE_PATH` also `data/data.toml` (`[bars]`) | order host |

## Development fixtures

`dev/clients.toml` and `dev/instruments.toml` are **public development fixtures**:

- Accounts `A0010000001` through `A0010000005`, without passwords. kunlun-system imports them once into a store
  without accounts (`[bootstrap] import_clients`); set their passwords in the manager app (账户 → 重置交易密码) or
  with `kunlun-cli manager account reset-password <account>`. Logins are checked against kunlun-system's directory.
- Never use these accounts in production. Set production `clients.toml` and `.env` permissions to `0640`
  and keep both files out of version control.

## Other environments

- **Production (three hosts):** Copy `dev/` to `/opt/kunlun/configs/` as a starting point, set each host's addresses and
  secrets in `/opt/kunlun/.env`, and adjust TLS certificates and launcher paths following
  [`deploy/README.md`](../deploy/README.md).
- **Three-host Docker Compose simulation:** Container-network address overrides live in
  [`deploy/compose/`](../deploy/compose/README.md). Mount `dev/clients.toml` and `dev/instruments.toml` directly;
  the secrets come from the repository's
  `.env` through `env_file`.
- For keys that must agree across services—for example gateway `[dispatch] addr` and dispatch `[relay]`—see
  [`docs/configuration.md` §8](../docs/configuration.md#8-cross-service-consistency).

Misspelled keys prevent startup because most sections reject unknown fields. Confirm the effective configuration
in each service's startup log.
