**English** | [简体中文](getting-started.zh-CN.md) | [繁體中文](getting-started.zh-TW.md)

# Getting started

This guide takes you from a fresh clone to an order filled in the desktop trading App, on one machine and without
any network access: the template configuration in `configs/dev/` reads recorded market data, fills orders in its
simulated matching engines, and keeps every store in local SQLite files. Each step has the commands for Windows
(PowerShell) and for Linux (bash).

Kunlun is a simulated trading system for learning, research and simulation; read [DISCLAIMER.md](../DISCLAIMER.md)
first. The deeper references are [development.md](development.md) (building, testing, the CLI tools),
[configuration.md](configuration.md) (every key) and [architecture.md](architecture.md).

To use a ready-made trading or manager App against somebody's running gateway instead of building everything, see
[Using the release packages](#using-the-release-packages).

## 1. Prerequisites

| Item | Windows | Linux |
|---|---|---|
| Rust | Stable 1.94 or newer ([rustup](https://rustup.rs/)) | Same |
| C toolchain | Visual Studio Build Tools with "Desktop development with C++" (MSVC `link.exe`) | gcc (`build-essential` or the distribution's equivalent) |
| Shell | PowerShell 5.1 or newer | bash, with `ss` or `lsof` (the start scripts wait for ports with them) |
| Git | Git for Windows | git |

Optional, for later steps:

- **Manager App** (step 10): Node.js 22.12 or newer, pnpm 9, `tauri-cli` 2 (`cargo install tauri-cli --version "^2"
  --locked`) and Microsoft Edge WebView2 (built into Windows 11).
- **Three-host simulation** (step 12): Docker with Compose 2.24 or newer.

On Windows, **run cargo in PowerShell (or cmd), not in Git Bash**: Git Bash's `/usr/bin/link` shadows the MSVC
linker. The first time the services listen, Windows Defender Firewall may ask; denying access does not affect the
local connections this guide uses.

Supported platforms: the servers run on Linux (deployed with systemd) and on Windows for development; the trading
App runs on Windows and macOS; the manager App runs on Windows. The trading App on Linux desktops and the manager App
on macOS and Linux are experimental: the GitHub releases carry packages for them, but they are less tested.

## 2. Clone

```bash
git clone https://github.com/fatfingererr/kunlun.git
cd kunlun
```

## 3. Build

```powershell
# Windows (PowerShell)
cargo build --workspace --bins
```

```bash
# Linux
cargo build --workspace --bins
```

This builds the nine services, `kunlun-cli`, `kunlun-secret` and the trading App into `target/debug/` (or
`$CARGO_TARGET_DIR/debug/` when that variable is set; use that folder in the commands below). The first build
downloads the dependencies and takes a while.

## 4. Create `.env`

Secrets and host addresses live in a git-ignored `.env` in the repository root, never in `configs/`. Let
`kunlun-secret` write it:

```powershell
.\target\debug\kunlun-secret.exe env-example --fill --output .env
```

```bash
target/debug/kunlun-secret env-example --fill --output .env
```

It asks for one password, twice and without echo. **That password is the password of the first manager admin,
`admin`**; you need it in step 6. The tool also generates the database passwords and the ClOrdID key. The template
selects SQLite (`KUNLUN_DB_BACKEND=sqlite`) and every host address defaults to `127.0.0.1`, so nothing else is
needed on one machine.

## 5. Start the services

```powershell
.\scripts\dev\start-all.ps1
```

```bash
scripts/dev/start-all.sh
```

The script starts the services in order and waits for their ports; it ends once the gateway listens on 8888, 8889
and 8890. Logs are in `logs/` (`logs/system.log` holds data, position, account, dispatch and reply, which
kunlun-system launches), persistent state in `data/`. The gateway writes a development CA certificate to
`logs/gateway-dev-ca.pem` at every start; the clients below trust it.

Stop everything with `.\scripts\dev\stop-all.ps1` or `scripts/dev/stop-all.sh`. To start over from nothing, stop
the services and delete the whole `data/` directory (never only part of it).

## 6. Give a sample account a password

`configs/dev/clients.toml` holds five sample accounts (`A0010000001` … `A0010000005`) **without passwords**. Set one
as the admin, directly on kunlun-system's manager listener; the CLI asks for the admin password of step 4:

```powershell
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

```bash
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

A password has at least 10 characters. `A0010000002` trades FX and China A-shares; `A0010000005` is suspended on
purpose (its logins are refused with `2201`). The sample accounts are for local development only.

## 7. First orders with the CLI

```powershell
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

```bash
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

Enter the password of step 6 (or set it beforehand in `KUNLUN_PASSWORD`). Then send an **FX** limit order, which the
simulated FX engine fills at once, at any time of day and on any day of the week:

```text
buy EURUSD 100000 1.08345
```

```text
<< STATUS account=A0010000002 ref=1 order_id=1 clordid=N... 39=0 code=0 ...
<< EXEC reply_seq=1 fund=A001 account=0000002 34=1 150=F 39=2 order_id=1 ... EURUSD 1 qty=100000 ...
```

`39=0` is the acceptance and `150=F 39=2` the fill. `positions` and `pnl` show the position and its profit and loss,
`query orders` the day's orders, and `help` every command; `quit` leaves.

**China A-shares** follow the Shanghai trading hours. A day limit order such as

```text
buy 600519 100 1688.00
```

fills at once at its limit price when it is sent between 09:29 and 14:55 Shanghai time on a trading day. At any other
time (evenings, weekends and holidays included) account's off-hours queue keeps it and answers

```text
<< STATUS [QUEUED until 2026-12-02 09:29:00 +08:00 (day 20261202)] ... 39=A
```

and sends it on at 09:29 of the next trading day, if the services are still running, where it fills. A queued order
can be canceled with `cancel <order_id>`. Only day limit orders wait; market, IOC and FOK orders are refused outside
those hours. A market order needs a reference price in this template and is refused without one, so use limit orders.
The holidays come from `configs/dev/quote/cna_holidays.txt`.

## 8. The trading App

The run script puts the connection profile (`connection.env`) and the gateway's CA (`certs/ca.pem`) next to the
executable, then starts the App with cargo. Make the local profile once from its template:

```powershell
Copy-Item configs\app-connection\dev.env.example configs\app-connection\dev.env
.\scripts\dev\run-client.ps1 -Profile dev
```

```bash
cp configs/app-connection/dev.env.example configs/app-connection/dev.env
scripts/dev/run-client.sh --profile dev
```

Log in with `A0010000002` and the password of step 6. The interface starts in English; **Settings** switches it to
Simplified Chinese. Type a symbol (`EURUSD`, `600519`) into the order form, send an order, and follow it on the
**Orders** and **Positions** tabs. The CA changes at every start of the local gateway: after restarting the services,
run the script again.

## 9. Charts and instruments

The template's market data are recorded files: `configs/dev/quote/bars_fixture/` holds the 5-minute bars of
`000001` on 2026-10-29 and 2026-10-30, and `configs/dev/quote/instruments_fixture/` the daily instrument master of a
few A-shares (`600519` and `000001` among them). In the CLI:

```text
md sub 000001
bars 000001 from="2026-10-29 09:30" to="2026-10-30 15:00"
instruments 600
```

The trading App's chart of `000001` reads the same bars; other symbols have none. On trading days kunlun-quote
publishes the instrument master at 08:00 (at once when it starts later), and the App then shows names such as
`贵州茅台 (600519)`. On a weekend or holiday, publish one by hand while the services run:

```powershell
.\target\debug\kunlun-quote.exe instruments fetch --force
```

```bash
target/debug/kunlun-quote instruments fetch --force
```

## 10. The manager App (optional, Windows)

The manager App manages funds, managers, accounts, fund banks, transfers, risk control and tasks, and shows profit
and loss. With the prerequisites of step 1:

```powershell
cd apps\kunlun-manager-app
pnpm install
cd ..\..
.\scripts\dev\run-manager.ps1 -Profile dev
```

Sign in as `admin` with the password of step 4. Everything it does is also available from `kunlun-cli manager`
([development.md §4.6](development.md#46-manager-functions-locally)). A new account trades after the next daily
publication (08:00 Shanghai time, or at once with **Publish now**).

## 11. Tests

```bash
cargo test --workspace
```

No test reaches the Internet. On machines with little memory add `-j 4`. The MySQL tests are ignored by default;
[CONTRIBUTING.md](../CONTRIBUTING.md) shows how to run them against a disposable MySQL container.

## 12. Three hosts with Docker Compose

```bash
docker compose -f docker-compose.dev.yml up --build -d
```

The compose file runs the Gateway host (gateway), the Middle Office host (dispatch, account, reply, system, data, position) and the Trading Platform host (order,
quote) as three containers with the overrides of `deploy/compose/`, reading the same `.env`. See
[deploy/compose/README.md](../deploy/compose/README.md).

## Using the release packages

The GitHub Releases page carries a package of each App for Windows (x86_64), macOS (Intel and Apple silicon) and Linux
(x86_64; Ubuntu 22.04 or a distribution at least as recent). The packages hold no connection settings: your operator, the
person who runs the gateway, gives you a connection pack and an account. The Linux trading App and the manager App on
macOS and Linux are experimental.

1. **Download** the package of your system and `SHA256SUMS` from the Releases page into one folder. The trading App
   packages are `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip`,
   `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` and
   `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz`; the manager App's are named `kunlun-manager-app-…`
   alike, and Windows also has the installer `kunlun-manager-app_<version>_x64-setup.exe`.
2. **Verify** the download. The SHA-256 of the file must equal its line in `SHA256SUMS`:

   ```powershell
   (Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()
   ```

   ```bash
   grep " <file>$" SHA256SUMS | shasum -a 256 --check      # macOS
   grep " <file>$" SHA256SUMS | sha256sum --check          # Linux
   ```

   Optionally check the maintainer's signature of `SHA256SUMS` with [minisign](https://jedisct1.github.io/minisign/),
   using `apps/kunlun-trading-app/update-keys/update.pub` of this repository (`minisign -Vm SHA256SUMS -p update.pub`),
   and where the file was built with the [GitHub CLI](https://cli.github.com/)
   (`gh attestation verify <file> -R fatfingererr/kunlun`).
3. **Unpack** it into a folder you can write to, such as `Documents\kunlun` or `~/kunlun`, never into
   `C:\Program Files` or `/Applications`: the App keeps its settings, logs and cache next to the executable, and the
   trading App updates itself there.
4. **Add the connection.** From the operator's connection pack, copy `connection.env` next to the executable and
   `certs/ca.pem` to `certs/ca.pem` of the unpacked folder (the `certs` folder is there). Compute the SHA-256 of
   `certs/ca.pem` and confirm it with the operator, by phone or in person and not through the channel that carried
   the pack; do not use a CA file whose hash differs.
5. **Start it.** Windows: double-click `kunlun-trading-app.exe` (`kunlun-manager-app.exe`); when SmartScreen says
   "Windows protected your PC", choose "More info", then "Run anyway". macOS: remove the quarantine mark from the
   unpacked folder once, `xattr -dr com.apple.quarantine <folder>`, then start the program. Linux:
   `./kunlun-trading-app` needs an X11 or Wayland desktop with OpenGL; the manager App needs WebKitGTK 4.1 and GTK 3.
6. **Log in** with the account and password the operator gives you. The login window cannot change the server or the
   CA: they come from `connection.env` and `certs/ca.pem`, and **About** shows the ones in use.

**Updates.** The trading App on Windows and macOS checks for a new version at start-up, against the gateway it is
configured for (**Settings**, **About…**, **Check for updates**); an update replaces `connection.env` with the one of
that gateway and never touches `certs/ca.pem`. For the Linux trading App and for the manager App on every system,
download the new package, unpack it into a new folder and copy `connection.env` and `certs/` from the old one (the
trading App also `.env` and `cache/`). When the operator sends a new connection pack (new address or new CA), repeat
step 4, including the hash check.

## Troubleshooting

| Symptom | What to do |
|---|---|
| A start script reports an occupied port | Run `stop-all`; if the port stays occupied, find its process (`Get-NetTCPConnection -LocalPort <port>` on Windows, `ss -ltnp` on Linux) |
| account or data stops at start with `missing environment variables` | `.env` is missing or incomplete: create it as in step 4 |
| Login refused with `2200` | Wrong account or password, or no password set yet (step 6) |
| The CLI or the App fails the TLS check | The local gateway made a new CA at its last start: pass the current `logs/gateway-dev-ca.pem`, or run `run-client` again |
| An A-share order shows `39=A` | It waits in the off-hours queue until 09:29 of the next trading day (step 7) |
| An A-share order is refused with `6000` `risk engine not ready` | Right after the first start kunlun-system has not published the day's risk baseline yet; try again a little later |

More: [development.md §8](development.md#8-troubleshooting).

## Advanced: MySQL and live market data

The template is offline on purpose. Both of the following are changes you make in a configuration directory of
your own:

1. Copy `configs/dev` to a directory of your own and set `KUNLUN_CONFIG_DIR` to it in `.env`; the start scripts then
   pass `<dir>/<service>/<service>.toml` to every service.
2. **MySQL.** Set `KUNLUN_DB_BACKEND=mysql` and the `KUNLUN_DB_*` connection in `.env` for kunlun-data, and
   `KUNLUN_QUOTE_DB_BACKEND=mysql` with `KUNLUN_QUOTE_DB_*` for kunlun-quote. [deploy/mysql/](../deploy/mysql/README.md)
   runs a MySQL 8.4 test server with Docker Compose. With both stores on one MySQL server, set `[bars]` and
   `[instruments] source = "mysql_cross_db"` in your `data/data.toml`
   ([configuration.md §12](configuration.md#12-data-datatoml)).
3. **Live market data.** [configs/examples/quote-cn-vendors.toml](../configs/examples/quote-cn-vendors.toml) shows
   the sections of HTTP market-data sources. Every endpoint in it is a placeholder: Kunlun ships no data-source
   address, and you obtain the endpoints yourself. Before you use one, check the terms of use of the site that serves
   it and make sure you hold the rights to the data. The vendor adapters are compiled only with the cargo feature
   `cn-vendor-sources`: set `KUNLUN_CARGO_FEATURES=kunlun-quote/cn-vendor-sources` in `.env` and start with
   `start-all.ps1 -Build` (or `start-all.sh --build`), or build with
   `cargo build -p kunlun-quote --features cn-vendor-sources`. With live bars, set `[engine.cna] fill_mode = "quote_bar"`
   in your `order/order.toml` so that A-share orders fill on the bars that reach their price.

Production deployment on three hosts: [deploy/README.md](../deploy/README.md) and [deployment.md](deployment.md).
