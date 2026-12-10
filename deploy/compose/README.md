# Three-host Docker Compose simulation

`docker-compose.dev.yml` uses containers to simulate the Gateway host, the Middle Office host, and the Trading Platform host (the Trading Platform host as two containers that share one
network namespace). This directory contains
configuration overrides that replace loopback addresses with **container-network addresses**.
Files under `configs/dev/` assume that every service runs on one host over loopback. Container-to-container
traffic must use the appropriate network address, so these overrides leave `configs/dev/` unchanged.

## Networks and addresses

| Container | Simulates | front (192.0.2.0/24) | back (203.0.113.0/24, internal) | Services |
|---|---|---|---|---|
| `kunlun-a` | Gateway host | `192.0.2.10` | `203.0.113.10` | gateway (host `127.0.0.1:8888` to container port 8888) |
| `kunlun-b` | Middle Office host | `192.0.2.20` | `203.0.113.20` | system (launcher starts data, position, account, dispatch, and reply) |
| `kunlun-c` | Trading Platform host | — | `203.0.113.30` | quote (file source: the recorded bars in `quote/bars_fixture/`) |
| `kunlun-c-order` | Trading Platform host | — | (network namespace of `kunlun-c`) | order |

- `kunlun-c-order` joins the network namespace of `kunlun-c` (`network_mode: "service:kunlun-c"`): order and quote
  share the Trading Platform host's address and loopback like two services on one host, so order subscribes at `127.0.0.1:9130` (K19).
- `kunlun-b` reaches the Trading Platform host over the back network: account and the system heartbeat at `203.0.113.30:9999`,
  position's quote subscription at `203.0.113.30:9130` (K18), account's trading calendar subscription at the same
  address (K30), and kunlun-system's trading calendar status queries there too (K31).
- `kunlun-a` reaches the Trading Platform host only over the back network, for the gateway's market-data subscriptions at kunlun-quote (K22, `203.0.113.30:9130`); production opens only that port from the Gateway host to the Trading Platform host.
- `kunlun-a` reaches kunlun-data on `kunlun-b` over the front network for bar pages (K23, `192.0.2.20:9110`), next to dispatch (`192.0.2.20:8080`); production opens 9110 from the Gateway host to the Middle Office host.
- `kunlun-a` relays manager-app connections to kunlun-system on `kunlun-b` over the front network (K24, `192.0.2.20:7778`); production opens 7778 from the Gateway host to the Middle Office host.
- With `[client_update]` switched on in `system/system.toml` and `gateway/gateway.toml` (both off here), `kunlun-a` relays the trading App's update connections to kunlun-system on `kunlun-b` (K29, `192.0.2.20:7780`), which reads the releases from `./dist/updates` (mounted read-only at `/opt/kunlun/updates/trading-app`); production opens 7780 from the Gateway host to the Middle Office host.
- The `back` network is `internal`, so the Trading Platform host has no external connectivity.

## Differences from `configs/dev/`

| Override | Changed key | Value |
|---|---|---|
| `gateway/gateway.toml` | `[dispatch] addr` | `192.0.2.20:8080` |
| | `[market] quote_addr`, `[redundant_channel.overrides.gateway_quote] slot_count` | `203.0.113.30:9130` (kunlun-quote on the Trading Platform host, subscriber `gateway`), 2 |
| | `[bars] data_addr` | `192.0.2.20:9110` (kunlun-data on the Middle Office host) |
| | `[instruments]` | `enabled = false` (kunlun-data here cannot read the instrument master; instrument requests are answered 4004), `data_addr = "192.0.2.20:9110"` |
| | `[manager] system_addr` | `192.0.2.20:7778` (kunlun-system's manager listener on the Middle Office host) |
| | `[client_update]` | `enabled = false`, `system_addr = "192.0.2.20:7780"` (kunlun-system's client-update listener on the Middle Office host) |
| `data/data.toml` | `[ingest] allowed_peers` | `["127.0.0.1", "192.0.2.10"]` (the gateway may ask for bar pages) |
| | `[bars] source` | `"none"`: kunlun-quote's SQLite file is in kunlun-c, so bar pages are answered `unavailable` |
| | `[instruments] source` | `"none"`, for the same reason: instrument master queries are answered `unavailable` |
| `dispatch/dispatch.toml` | `[relay] allowed_peers` | `["192.0.2.10"]` |
| | `[customer] clients_path` | `configs/dev/clients.toml` |
| `account/account.toml` | `[account] clients`, `instruments` | `../../dev/clients.toml`, `../../dev/instruments.toml` |
| | `[offhours_queue.markets.cna] holidays_file` | the dev file, `../../dev/quote/cna_holidays.txt` |
| | `[calendar] quote_addr` | `203.0.113.30:9130` (kunlun-quote on the Trading Platform host, K30, subscriber `account`) |
| `account/routes.toml` | `[[endpoint]] addr` | `203.0.113.30:9999` |
| `order/order.toml` | `[report] reply_addr` | `203.0.113.20:4880` |
| | `[order] allowed_peers` | `["127.0.0.1", "203.0.113.20"]` (account and kunlun-system on the Middle Office host; any other source is closed before a byte is read) |
| | `[engine.cna] fill_mode` | `"quote_bar"`: A-share orders fill on kunlun-quote's bars (the dev template fills them at once, `instant`) |
| | `[engine.cna.quote_bar] holidays_file` | the dev file, `../../dev/quote/cna_holidays.txt` (the fallback of the trading calendar, `[calendar] source = "quote"` as in dev) |
| `reply/reply.toml` | `[intake] allowed_peers` | `["203.0.113.30"]` |
| `system/system.toml` | `[launcher.*] config` (data, position, account, dispatch, reply) | `configs/compose/<svc>/<svc>.toml` |
| | `[manager] allowed_peers` | `["127.0.0.1", "192.0.2.10"]` (the gateway relays manager-app connections) |
| | `[client_update]` | `enabled = false`, `allowed_peers = ["127.0.0.1", "192.0.2.10"]`, `root = "./updates/trading-app"` (the read-only mount of `./dist/updates`) |
| | `[quote_admin] addr` | `203.0.113.30:9130` (kunlun-quote on the Trading Platform host, K31, client `system`) |
| `position/position.toml` | `[position] instruments`, `[marks] manual_file`, `[quote] file`, `watchlist_file` | the dev files, `../../dev/...` |
| | `[quote] addr` | `203.0.113.30:9130` (kunlun-quote on the Trading Platform host, subscriber `position`; it also carries the trading calendar of the target day, `[calendar] source = "quote"` as in dev) |
| | `[targets] holidays_file` | the dev file, `../../dev/quote/cna_holidays.txt` (the fallback of the trading calendar) |
| | `[order_heartbeat] addr` | `203.0.113.30:9999` |
| `quote/quote.toml` | `[markets.cna.source] kind` | `"file"`: the recorded bars in `quote/bars_fixture/` (the Trading Platform host has no internet access) |
| | `[quote] instruments`, `[markets.cna] holidays_file` | the dev files, `../../dev/...` |
| | `[listener] allowed_peers` | `["127.0.0.1", "203.0.113.20", "203.0.113.10"]` (position, account, and system on the Middle Office host, the gateway on the Gateway host) |
| | `[calendar] crawl` | `false`: the Trading Platform host has no internet access, so the trading calendar imports the dev holiday file and serves it without fetching; a year is added with `POST /admin/calendar/import` |
| | `[markets.cna.instruments]` | `enabled = false`; switched on it reads the recorded lists in `quote/instruments_fixture/` (`source = "file"`, `fallback = "none"`, `exdiv = "file"`, `industries = "file"`, `min_rows = 10` for their 16 shares), because the Trading Platform host has no internet access |

Otherwise `data/data.toml` is the dev file without comments: data, account, and dispatch share the `kunlun-b`
container, so they reach the listener (`0.0.0.0:9110`) on loopback, and account and dispatch report to it with
`[data_log] enabled = true`. Bar pages in compose need kunlun-quote and kunlun-data on one external MySQL instance (the quote
database readable by data's account) and `[bars] source = "mysql_cross_db"`; the instrument master needs the same with
`[instruments] source = "mysql_cross_db"`, quote's `[markets.cna.instruments] enabled = true`, and the gateway's
`[instruments] enabled = true`.
kunlun-position shares the container as well: reply copies every report to it (`127.0.0.1:9120`, `[position_link]`
in `reply/reply.toml`), dispatch sends it client position queries and target changes (`[position_link]` in `dispatch/dispatch.toml`),
it exports positions and PnL to kunlun-data (`[data_export]`), and it reads reply's FIX log under the shared
`/opt/kunlun/logs` (`[reconcile] fix_log_dir = "./logs"`).
`account/account.toml` reads the ClOrdID master key exactly like the dev file: `[clordid] key = "${KUNLUN_CLORDID_KEY}"`.

All other keys match `configs/dev/`. When changing business parameters there, update the corresponding
override in this directory as well.

Container directories:

```text
/opt/kunlun/bin/               All binaries, including kunlun-cli
/opt/kunlun/configs/dev/       ← Host configs/dev (read-only)
/opt/kunlun/configs/compose/   ← Host deploy/compose (read-only)
/opt/kunlun/data/              Named volumes: a-data, b-data, c-data (kunlun-c and kunlun-c-order share c-data)
/opt/kunlun/logs/              Named volumes: a-logs, b-logs, c-logs (kunlun-c and kunlun-c-order share c-logs)
```

## Start and stop

Prerequisite: a `.env` in the repository root with `KUNLUN_CLORDID_KEY` (account `[clordid] key`, the master key
of the server-assigned ClOrdIDs) and `KUNLUN_DB_PASSWORD` (data). Create it once, for example with a locally
built tool, which fills every secret with a fresh value:

```bash
cargo build -p kunlun-secret
target/debug/kunlun-secret env-example --fill --output .env
```

`docker-compose.dev.yml` passes the file to `kunlun-b` with `env_file` (`required: false`, Docker Compose
2.24 or newer), so `KUNLUN_CLORDID_KEY` reaches account only through it. The host variables in it are not used here:
the overrides in this directory hold the fixed container addresses. Its `KUNLUN_DB_*` connection values apply only
with `KUNLUN_COMPOSE_DB_BACKEND=mysql` (see Database of kunlun-data). `kunlun-c` reads the same file for quote's
`KUNLUN_QUOTE_DB_*` values, which apply only with `KUNLUN_COMPOSE_QUOTE_DB_BACKEND=mysql` (see Market data); quote needs
nothing from it with the default SQLite store. Without `.env`, `kunlun-b` stays unhealthy and
its log names the missing variables. Keep the same `KUNLUN_CLORDID_KEY` for the whole trading day; change it only
between trading days, with the stack stopped ([`docs/deployment.md` §2.3](../../docs/deployment.md#23-clordid-master-key)).

```bash
docker compose -f docker-compose.dev.yml up --build -d     # Start order: Trading Platform host (quote, order) → Middle Office host → Gateway host
docker compose -f docker-compose.dev.yml ps
docker compose -f docker-compose.dev.yml logs -f kunlun-b  # Also includes data, position, account, dispatch, and reply output
docker compose -f docker-compose.dev.yml logs -f kunlun-c kunlun-c-order   # quote and order
docker compose -f docker-compose.dev.yml down              # Stop order: Gateway host → Middle Office host → Trading Platform host (order, quote)
docker compose -f docker-compose.dev.yml down -v           # Also reset data/logs, orders, journals, ranges, the data SQLite database and spool, and the quote store
```

Readiness requires ports 9130 (quote) and 9999 (order) on the Trading Platform host, 9110 (data), 9120 (position), 8080, and 4880 on
`kunlun-b`, and 8888 on `kunlun-a` to enter LISTEN state. The first build downloads dependencies and performs a full compile; later builds use
the BuildKit cache.

## Database of kunlun-data

`kunlun-b` runs kunlun-data through the launcher. By default it uses **SQLite** in the `b-data` volume:
`docker-compose.dev.yml` sets `KUNLUN_DB_BACKEND` to `${KUNLUN_COMPOSE_DB_BACKEND:-sqlite}` and pins
`KUNLUN_DB_SQLITE_PATH=./data/data/kunlun.sqlite3`, so the database, spool, and dead letters live under
`/opt/kunlun/data/data/` in the container, whatever the repository `.env` says about the backend.

To use an external MySQL instead (for example the test server of [`deploy/mysql/`](../mysql/README.md)):

```bash
# KUNLUN_DB_HOST, PORT, NAME, USER, PASSWORD, and SSL_MODE come from .env through env_file
KUNLUN_COMPOSE_DB_BACKEND=mysql docker compose -f docker-compose.dev.yml up -d
```

`KUNLUN_COMPOSE_DB_BACKEND` may also be set in `.env`, which Compose reads for variable substitution. It is read only
by Compose, never by a service, and is therefore not listed in `.env.example`. `KUNLUN_DB_PASSWORD` must be set in
`.env` even for SQLite (`kunlun-secret env-example --fill` generates it); without it data exits at startup and
`kunlun-b` stays unhealthy. The MySQL server must be reachable from the container (the `front` network has outbound
access; `back` does not).

Inspect it from the host:

```bash
docker compose -f docker-compose.dev.yml exec kunlun-b bash -c 'exec 3<>/dev/tcp/127.0.0.1/9111; printf "GET /ready HTTP/1.0\r\n\r\n" >&3; cat <&3'
docker compose -f docker-compose.dev.yml exec kunlun-b kunlun-data db-check --config configs/compose/data/data.toml
docker compose -f docker-compose.dev.yml exec kunlun-b bash -c 'exec 3<>/dev/tcp/127.0.0.1/9121; printf "GET /admin/pnl?level=account HTTP/1.0\r\n\r\n" >&3; cat <&3'
```

`down -v` also removes position's WAL, snapshots, and end-of-day exports (`b-data` volume, `data/position`).

## Market data: kunlun-quote in kunlun-c

`kunlun-c` runs kunlun-quote with the **file source**: the back network has no internet access, so the recorded
answers in `quote/bars_fixture/{symbol}.json` (Sina's K-line format; no fallback source; `000001` holds the bars of 2026-10-29 and
2026-10-30) stand for the market data source. Symbols without a file are reported as unknown. Order (`order-cna`),
position (`position`), and the gateway (`gateway`) subscribe as in production; `[listener] allowed_peers` admits
loopback, `kunlun-b`, and `kunlun-a`.

The store is **SQLite** in the `c-data` volume: `docker-compose.dev.yml` sets `KUNLUN_QUOTE_DB_BACKEND` to
`${KUNLUN_COMPOSE_QUOTE_DB_BACKEND:-sqlite}` and pins `KUNLUN_QUOTE_DB_SQLITE_PATH` and `KUNLUN_QUOTE_DB_BUFFER_PATH`
under `/opt/kunlun/data/quote/`, whatever the repository `.env` says. `KUNLUN_COMPOSE_QUOTE_DB_BACKEND=mysql` uses the
`KUNLUN_QUOTE_DB_*` values of `.env` (`kunlun-c` reads it through `env_file`, `required: false`) instead; the server must
then be reachable from the internal back network, otherwise quote keeps running on its local buffer. Like
`KUNLUN_COMPOSE_DB_BACKEND`, the variable is read only by Compose and is not listed in `.env.example`.

Inspect it from the host:

```bash
docker compose -f docker-compose.dev.yml exec kunlun-c bash -c 'exec 3<>/dev/tcp/127.0.0.1/9131; printf "GET /ready HTTP/1.0\r\n\r\n" >&3; cat <&3'
docker compose -f docker-compose.dev.yml exec kunlun-c bash -c 'exec 3<>/dev/tcp/127.0.0.1/9131; printf "GET /admin/subscriptions HTTP/1.0\r\n\r\n" >&3; cat <&3'
docker compose -f docker-compose.dev.yml exec kunlun-c bash -c 'exec 3<>/dev/tcp/127.0.0.1/9131; printf "GET /admin/calendar HTTP/1.0\r\n\r\n" >&3; cat <&3'
docker compose -f docker-compose.dev.yml exec kunlun-c kunlun-quote subs list --config configs/compose/quote/quote.toml
docker compose -f docker-compose.dev.yml exec kunlun-c kunlun-quote db-check --config configs/compose/quote/quote.toml
```

Limits of the simulation:

- A-share orders use `fill_mode = "quote_bar"` and fill only on complete bars of their own trading day that end after
  they were accepted. The fixture holds past days, so A-share limit orders rest and expire at the close; to see bar
  fills, write a fixture with today's bars (Shanghai time, bar ends on the 5-minute grid), or set
  `[engine.cna] fill_mode = "instant"` in `order/order.toml` for the instant simulation.
- With fixture bars of past days only, quote judges a trading day after 09:45 Shanghai time a holiday (no answer shows
  today's bars) and announces `non_trading_day`.
- The trading calendar never crawls (`crawl = false`): it holds the years of the dev holiday file, `GET /admin/calendar`
  shows no run, and next year stays `missing` with its provisional 1 January until a year is imported.
- Market-data subscriptions through the gateway (`kunlun-cli` `md sub 000001`) answer with the newest fixture bar.
  Bar pages (`bars 000001 from=... to=...`) are answered `unavailable`, because kunlun-data in `kunlun-b` cannot read
  quote's SQLite file in `kunlun-c` (`[bars] source = "none"`, see Differences from `configs/dev/`).

## Submit orders with the client tools

### Internet client through the TLS gateway

In development mode, gateway generates a CA and server certificate automatically and writes the CA to
`/opt/kunlun/logs/gateway-dev-ca.pem` in the container.

The simplest approach is to run the client inside the `kunlun-a` container:

```bash
docker compose -f docker-compose.dev.yml exec kunlun-a \
  kunlun-cli --account A0010000002 --addr 127.0.0.1:8888 --ca logs/gateway-dev-ca.pem
```

Alternatively, copy the CA to the host and connect to `127.0.0.1:8888` with a locally built `kunlun-cli`:

```bash
docker compose -f docker-compose.dev.yml cp kunlun-a:/opt/kunlun/logs/gateway-dev-ca.pem ./logs/compose-gateway-ca.pem
kunlun-cli --account A0010000002 --addr 127.0.0.1:8888 --ca ./logs/compose-gateway-ca.pem
```

The password is obtained in this order: `--password`, `KUNLUN_PASSWORD`, then standard input. Use the
password whose hash you stored in `.env`.

To try other client data, leave the samples in `configs/dev/clients.toml` as they are: create a separate
client file and point `[customer] clients_path` (dispatch) and `[account] clients` (account) at it.

### Fixed gateway certificate

The development CA above changes every time `kunlun-a` starts. To run the simulation with a fixed certificate
([`docs/deployment.md` §7](../../docs/deployment.md#7-tls)), issue one that contains the IP addresses and host
names clients put in the gateway address through the port mapping (`127.0.0.1` and `localhost` here; `*.pem`
and `*.key` are excluded by `.gitignore` and `.dockerignore`):

```bash
target/debug/kunlun-secret tls-cert init-ca --name 'kunlun compose CA' --out-dir ./certs/ca
target/debug/kunlun-secret tls-cert issue-server --ca-dir ./certs/ca --san localhost --san 127.0.0.1 --out-dir ./certs/gateway
```

`gateway/gateway.toml` here reads `KUNLUN_TLS_CERT` / `KUNLUN_TLS_KEY` from the container environment;
`kunlun-a` has no `env_file`, so the repository `.env` does not affect it. Mount the files and set the
variables (paths inside the container, relative to `/opt/kunlun`) with an extra compose file, for example
`docker-compose.tls.yml`:

```yaml
services:
  kunlun-a:
    environment:
      KUNLUN_TLS_CERT: configs/tls/server.pem
      KUNLUN_TLS_KEY: configs/tls/server.key
    volumes:
      - ./certs/gateway:/opt/kunlun/configs/tls:ro
```

```bash
docker compose -f docker-compose.dev.yml -f docker-compose.tls.yml up -d
kunlun-cli --account A0010000002 --addr 127.0.0.1:8888 --ca ./certs/ca/ca.pem
```

The container runs as the system user `kunlun`, while `kunlun-secret` creates `server.key` with mode `0600`
for your own user. On a Linux host, make this local test copy readable inside the container (for example
`chmod 0644 certs/gateway/server.key`). The client keeps working across `kunlun-a` restarts and after
re-issuing `server.pem` from the same CA.

## Troubleshooting

- **kunlun-b remains unhealthy:** Use `docker compose logs kunlun-b` to inspect launcher readiness probes and
  child-service errors. A child exits immediately on an unknown configuration key or syntax error.
  `missing environment variables: ...` means `.env` is missing or incomplete (for data: `KUNLUN_DB_PASSWORD`; for
  account: `KUNLUN_CLORDID_KEY`); see Start and stop. `[clordid] key ... must be exactly 64 hex characters` means the
  key in `.env` is malformed; replace it with the output of `kunlun-secret clordid-key`.
- **data `/ready` answers 503:** with `KUNLUN_COMPOSE_DB_BACKEND=mysql`, the MySQL server is unreachable from the
  container or rejects the login; data keeps running and spools until it connects. The reason is in `/ready` and in
  the `data.db:` log lines.
- **Order rejected with 6003 after login:** dispatch has not completed its K4 handshake with account. Retry shortly.
  If it persists, account is not running: `docker compose logs kunlun-b` shows why it stopped, for example a missing
  `KUNLUN_CLORDID_KEY`.
- **kunlun-c remains unhealthy:** `docker compose logs kunlun-c` shows why quote stopped: exit code 2 names the
  configuration error, 6 the store (for example `KUNLUN_COMPOSE_QUOTE_DB_BACKEND=mysql` without `KUNLUN_QUOTE_DB_PASSWORD`
  in `.env`). `kunlun-c-order` and every other container wait for it.
- **A-share order never fills:** see Limits of the simulation in Market data; FX orders are filled at once as before.
- **Reset state:** `down -v` deletes every volume. To reset one simulated host, delete only its `*-data` volume.
