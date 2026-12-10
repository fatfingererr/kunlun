**English** | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)

<a name="top"></a>

<div align="center">

<h1>
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/brand/logo-mark.svg" alt="" width="120"><br>
  Kunlun
</h1>

<h3>Simulated trading for FX and China A-shares: Rust services, a FIX 4.4 matching simulator and desktop trading and manager Apps.</h3>

[![CI](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml)
[![Audit](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/fatfingererr/kunlun?display_name=tag&sort=semver)](https://github.com/fatfingererr/kunlun/releases/latest)
[![Last commit](https://img.shields.io/github/last-commit/fatfingererr/kunlun)](https://github.com/fatfingererr/kunlun/commits/master)

[![License: MIT](https://img.shields.io/github/license/fatfingererr/kunlun)](LICENSE)
[![Rust 1.94+](https://img.shields.io/badge/rust-1.94%2B-orange?logo=rust)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-blue)](#-downloads)
[![Docs: EN | 简体 | 繁體](https://img.shields.io/badge/docs-EN%20%7C%20%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94-informational)](https://fatfingererr.github.io/kunlun/?lang=en)

[![Documentation site](https://img.shields.io/badge/docs-website-0b7285?logo=readthedocs&logoColor=white)](https://fatfingererr.github.io/kunlun/?lang=en)
[![Getting started](https://img.shields.io/badge/guide-getting%20started-0b7285)](https://fatfingererr.github.io/kunlun/getting-started/)
[![Downloads](https://img.shields.io/github/downloads/fatfingererr/kunlun/total?label=downloads)](https://github.com/fatfingererr/kunlun/releases)
[![Stars](https://img.shields.io/github/stars/fatfingererr/kunlun?style=social)](https://github.com/fatfingererr/kunlun)

<a href="#-highlights">Highlights</a>&nbsp;&bull;&nbsp;<a href="#-see-it-in-action">See it in action</a>&nbsp;&bull;&nbsp;<a href="#-quick-start">Quick start</a>&nbsp;&bull;&nbsp;<a href="#-downloads">Downloads</a>&nbsp;&bull;&nbsp;<a href="#-architecture">Architecture</a>&nbsp;&bull;&nbsp;<a href="#-documentation">Documentation</a>&nbsp;&bull;&nbsp;<a href="#-contributing-and-security">Contributing</a>

<img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-overview-dark-en.png" alt="Kunlun Trading Terminal: order form, 5-minute chart with fills and price lines, and the order list" width="860">

</div>

> [!IMPORTANT]
> **Disclaimer.** Kunlun is for learning, research and simulation only. Its matching engines are simulators: it
> connects to no broker or exchange and executes no real trade. Nothing it shows is investment advice, and prices,
> bars and P&L may be delayed, wrong or incomplete. It is provided "as is" under the MIT License, must not be used to
> manage other people's money or run a regulated business, and is not affiliated with any exchange, data provider or
> financial institution (including Bank of Kunlun). Read [DISCLAIMER.md](DISCLAIMER.md).

## ✨ Highlights

- **Two markets, one platform:** FX and China A-shares (SSE, SZSE) behind one TLS gateway; an order travels client → dispatch → account → order, and its FIX 4.4 execution reports travel back.
- **Simulated matching, nothing real:** FX and A-share engines; A-share orders fill at once or on 5-minute bars (touch rule, quantity capped by the bar's volume). No broker, no exchange.
- **Risk control and an off-hours queue:** daily limits and inventory levels per account, off, shadow or enforce per market; A-share day orders sent after hours wait and leave at 09:29 of the next trading day.
- **Positions and P&L at five levels:** FIFO lots with fees and tax; total, fund, account, symbol and order P&L, max drawdown and recovery factor.
- **Charts with your fills:** 5-minute candles, previous close, volume profile, fill arrows and order price lines in the trading App.
- **Fund management:** funds, managers, accounts, banks, transfers, ledger, tasks with goals and deadlines, a daily P&L dashboard and announcements, in the Manager App.
- **Runs offline in minutes:** the template configuration in `configs/dev/` reads recorded bars and keeps every store in SQLite; no network, no data vendor.

<table>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-overview-en.png" alt="Trading Terminal" width="260"></a><br><b>Trading Terminal</b><br>Order form, 5-minute chart, orders</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-order-entry-en.png" alt="Order entry" width="260"></a><br><b>Order entry</b><br>A price from the chart, L to buy</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#chart"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-chart-fills-en.png" alt="Chart with your fills" width="260"></a><br><b>Chart with your fills</b><br>Fill arrows, volume profile, price lines</td>
  </tr>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#positions"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-positions-en.png" alt="Positions and P&amp;L" width="260"></a><br><b>Positions and P&amp;L</b><br>FIFO lots, drawdown, recovery factor</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#plan"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-plan-en.png" alt="Plan and risk limits" width="260"></a><br><b>Plan and risk limits</b><br>Targets and the day's limits</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/gallery/#manager"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/manager-overview-en.png" alt="Kunlun Manager" width="260"></a><br><b>Kunlun Manager</b><br>Funds, banks, risk control, tasks, daily P&amp;L</td>
  </tr>
</table>

<p align="right"><a href="#top">Back to top</a></p>

## 🎬 See it in action

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-order-entry-en.gif" alt="Taking a price from the chart, sending orders with the keyboard and watching the order list (simulated trading)" width="860">
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/manager/manager-risk-en.gif" alt="Setting an account's daily trading limit and inventory levels in Kunlun Manager" width="860">
</p>

<sub>All orders, fills, positions, funds and accounts in the screenshots and recordings are simulated.</sub> More of them are in the [gallery](https://fatfingererr.github.io/kunlun/gallery/).

<p align="right"><a href="#top">Back to top</a></p>

## ⚡ Quick start

On one machine, offline: the template configuration `configs/dev/` reads recorded market data, fills orders in the
simulated engines and keeps every store in SQLite. Requirements: Rust 1.94 or newer; on Windows the MSVC build tools,
with cargo run from PowerShell.

```powershell
# Windows (PowerShell)
cargo build --workspace --bins
.\target\debug\kunlun-secret.exe env-example --fill --output .env    # the password you enter is the admin's
.\scripts\dev\start-all.ps1
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

<details>
<summary>Linux</summary>

```bash
# Linux
cargo build --workspace --bins
target/debug/kunlun-secret env-example --fill --output .env          # the password you enter is the admin's
scripts/dev/start-all.sh
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

</details>

Log in with `trader-pass-1` and type `buy EURUSD 100000 1.08345`: the simulated FX engine fills it at once, at any
time. A-share orders (`buy 600519 100 1688.00`) fill between 09:29 and 14:55 Shanghai time on trading days and wait in
the off-hours queue otherwise. This is the short outline; the [full guide](https://fatfingererr.github.io/kunlun/getting-started/)
([docs/getting-started.md](docs/getting-started.md)) walks through every step, the trading App, the manager App,
charts, tests and the three-host simulation.

<details>
<summary>Market data sources</summary>

Kunlun ships no data-source address; its defaults read recorded files. It is not affiliated with any website, vendor
or exchange. Third-party endpoints are not public APIs and may change or refuse access at any time; you must obtain
the rights to the data and follow each site's terms. Data comes without any warranty of accuracy, timeliness or
completeness. [configs/examples/quote-cn-vendors.toml](configs/examples/quote-cn-vendors.toml) shows the configuration
of HTTP sources with placeholders; the vendor adapters are compiled only with the cargo feature
`kunlun-quote/cn-vendor-sources`.

</details>

<p align="right"><a href="#top">Back to top</a></p>

## 📥 Downloads

Every release on [GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest) carries portable packages of
both Apps for Windows (x86_64), macOS (universal, Intel and Apple silicon) and Linux (x86_64). The packages contain no
connection settings: the operator of the gateway you connect to gives you a connection pack and an account.

| | Windows x64 | macOS (Intel and Apple silicon) | Linux x86_64 |
|---|---|---|---|
| Trading Terminal | supported | supported | experimental |
| Manager | supported (installer included) | experimental | experimental |

The services and the command-line tools (`kunlun-cli`, `kunlun-secret`) run on Linux, deployed with systemd, and on
Windows for development.

- **Verify before you run:** each release has a signed `SHA256SUMS` and build provenance
  ([how to verify](docs/getting-started.md#using-the-release-packages)).
- **Not code-signed:** Windows SmartScreen and macOS Gatekeeper may warn on first start; the checks above are the way to
  know that a file is the one the release published.

## 🧭 Architecture

```mermaid
flowchart LR
  CL(["Clients<br/>Apps · kunlun-cli · SDK"]) -- "TLS :8888" --> GW
  subgraph A["Gateway host"]
    GW["kunlun-gateway"]
  end
  subgraph B["Middle Office host"]
    DP["kunlun-dispatch"] --> AC["kunlun-account<br/>risk control · off-hours queue"]
    AC --> SY["kunlun-system<br/>manager back end"]
    RP["kunlun-reply"] --> DP
    PO["kunlun-position<br/>positions and P&L"]
    DA[("kunlun-data<br/>MySQL or SQLite")]
  end
  subgraph C["Trading Platform host"]
    OR["kunlun-order<br/>FX and A-share engines"]
    QU["kunlun-quote<br/>5-minute bars"]
  end
  GW --> DP
  AC -- orders --> OR
  OR -- "FIX 4.4 reports" --> RP
  RP -. copy .-> PO
  QU -. bars .-> OR
  QU -. bars .-> PO
  QU -. bars .-> GW
  SY -.-> DA
  PO -.-> DA
```

*Fig. 1: Services and their main links (simplified; data and quote links are dotted). The full connection matrix K1–K31 and the lifecycles are in [docs/architecture.md](docs/architecture.md).*

<details>
<summary>Full topology (ASCII) and notes</summary>

```text
        Internet clients (TLS)
               │ K1 :8888
   ┌── Gateway host ───┐
   │  kunlun-gateway   │
   └────────┬──────────┘
            │ K2 :8080 relay
 ┌──────────▼──────────────────────── Middle Office host ───────────────────────┐
 │  kunlun-dispatch ──K4 127.0.0.1:9101──► kunlun-account ──K7──► kunlun-system │
 │        ▲                                      │                    ▲         │
 │        │ K6b 127.0.0.1:9102                   │                    │ K10     │
 │  kunlun-reply :4880 ───────────────────────────┼────────────────────┘         │
 └────────▲──────────────────────────────────────┼───────────────────────────────┘
          │ K6a FIX 4.4 reports                   │ K5 :9999 orders (K8 heartbeat on the same port)
 ┌────────┴────── Trading Platform host ─────────▼───────────────────────────────┐
 │  kunlun-order :9999   market resolver → { FX engine, A-share engine } → FIX   │
 │        │ K19 127.0.0.1:9130 bars of the symbols with resting A-share orders   │
 │        ▼                                                                      │
 │  kunlun-quote :9130   5-minute bars → order, position (K18), gateway (K22)    │
 └────────┬──────────────────────────────────────────────────────────────────────┘
          │ K21
          ▼ recorded bar files (default), or the HTTP sources you configure
```

- An order travels client → dispatch → account → order; its reports travel order → reply → dispatch, which pushes
  them to every session of the account and forwards them to account.
- Every inter-service link uses `RedundantChannel` (sequence numbers, outbox, ack/nack, resend on reconnect); each
  hop commits upstream only after the downstream ack, so account receives every report at least once and
  de-duplicates by FIX tags (49, 56, 34).
- Reports are always FIX 4.4; accounts are identified by a 4-character fund code plus a 7-digit account number.
- On the Middle Office host, `kunlun-data` (K11 `127.0.0.1:9110`, not drawn) stores the log events and audit records that account
  and dispatch report; system launches it first. It is the only service that connects to the database, and the
  business path never waits for it.
- Also on the Middle Office host (not drawn), `kunlun-position` (`127.0.0.1:9120`) receives a copy of every report from reply (K14,
  never delaying it), recovers missed copies from reply's FIX log, keeps positions and P&L, sends them to kunlun-data
  (K17), and answers clients' position, account-P&L, and order-P&L queries, which dispatch routes to it (K15). Its
  marks come from the bars kunlun-quote pushes (K18, Middle Office host → Trading Platform host `:9130`).
- On the Trading Platform host, `kunlun-quote` serves 5-minute bars of the A-share symbols its three subscribers declared: order (K19,
  the symbols of resting orders), position (K18, the symbols it marks), and the gateway (K22, Gateway host → Trading Platform host `:9130`,
  the union of what the connected clients subscribed). A subscription lasts until the subscriber removes it.
- The gateway answers the clients' market-data family itself: subscriptions belong to the connection; bar pages and
  the daily instrument master's pages come from kunlun-data (K23, Gateway host → Middle Office host `:9110`), which reads kunlun-quote's
  tables read-only.

</details>

## 🧩 Components

| Component | What it is | Guide |
|---|---|---|
| Kunlun Trading Terminal | Desktop trading App (egui): orders, positions, plan, tasks, 5-minute chart with fills, signed online updates | [package README](apps/kunlun-trading-app/package/README.md) |
| Kunlun Manager | Desktop manager App (Tauri and React): funds, managers, accounts, banks, risk control, tasks, announcements | [package README](apps/kunlun-manager-app/package/README.md) ([简体中文](apps/kunlun-manager-app/package/README.zh-CN.md)) |
| Kunlun-chan (昆仑酱) | AI trading partner (egui): the trading App's chart, order forms and tables around a character who talks, draws, explains on the chart and trades the account with the model you connect; run from source | [README](apps/kunlun-chan/README.md) |
| `kunlun-cli`, `kunlun-secret` | Command-line client; passwords, certificates and update signing | [docs/development.md](docs/development.md) |
| SDKs | `kunlun-client` (trading), `kunlun-manager-client` (manager) | [client](sdk/client/rust/README.md), [manager](sdk/manager/rust/README.md) |

Built with Rust 2021 (MSRV 1.94), egui, Tauri 2, React 19 and MySQL 8.4 or SQLite.

<details>
<summary>Services and libraries (nine services)</summary>

| Service | Host | Responsibility |
|---|---|---|
| `kunlun-gateway` | Gateway host | Internet client entry point: TLS termination, connection defense, forwarding client connections to dispatch; serves market data itself: per-connection subscriptions to 5-minute bars (from kunlun-quote), bar pages and pages of the daily instrument master (from kunlun-data), and the notice of each new instrument master version |
| `kunlun-dispatch` | Middle Office host | Session management: login of Internet clients (via gateway), order uplink, report and status fan-out |
| `kunlun-account` | Middle Office host | Accounting: order intake gate, order ID assignment, sharded risk control (per account a daily trading limit per currency and inventory levels per symbol, set by managers; per market off, shadow, or enforce), order and report cache (WAL), the account's tasks from the daily directory (query and change notification); off-hours order queue: A-share day limit orders sent outside trading hours wait in account and leave in arrival order at 09:29 of the next trading day |
| `kunlun-reply` | Middle Office host | Report intake: validates FIX reports, assigns reply_seq, forwards to dispatch |
| `kunlun-system` | Middle Office host | Coordination: order ID and reply_seq number ranges, per-market trading halt, order heartbeat, subprocess launch (restarting kunlun-data after a crash); back end of the manager App: users, funds, accounts, fund banks and their ledger, the accounts' risk settings and the daily risk baseline, the funds' tasks (goals per account and symbol by a deadline, judged every day at 08:00), the daily directory publication to dispatch, account and position, fund P&L, the instrument master read from kunlun-data, emergency account suspension, system announcements, and the trading App's signed update releases; its data is stored by kunlun-data |
| `kunlun-data` | Middle Office host | Data service, the only one with access to the shared `kunlun` database (MySQL or SQLite): stores business log events, audit records, and positions and P&L, spools while the database is down; answers the gateway's bar pages from kunlun-quote's bars and the instrument master queries from kunlun-quote's instrument tables (read-only) |
| `kunlun-position` | Middle Office host | Positions and P&L: books every fill into FIFO lots with their fee and tax, P&L at five levels (total, fund, account, symbol, order) per market and currency, max drawdown and recovery factor, marks from the bars kunlun-quote pushes, export to kunlun-data, client position queries |
| `kunlun-order` | Trading Platform host | Order shell: dispatches by market to the FX / A-share simulated matching engines, produces FIX 4.4 reports; A-share orders fill at once (`instant`) or on 5-minute bars from kunlun-quote (`quote_bar`: touch rule, at the limit or the bar's open when better, quantity capped by the bar's volume) |
| `kunlun-quote` | Trading Platform host | Market data: reads A-share 5-minute bars from recorded files (the default) or from the HTTP sources you configure, on a schedule for the symbols its subscribers (order, position, gateway) declared, and pushes every new or changed bar to them; keeps the A-share trading calendar; builds the daily A-share instrument master (商品档: names, status, previous close, price limits) on trading days at 08:00 and confirms it at 09:20; own store (MySQL database `kunlun_quote` or SQLite) |

There are also the simulated matching engine libraries (`kunlun-sim-core` with the market rules in `kunlun-sim-fx`
and `kunlun-sim-cna`, and the bar matching of A-share orders), the database library `kunlun-db` shared by
kunlun-data and kunlun-quote, the risk engine library `kunlun-risk` (used by kunlun-account, with the `risk-wal` log
tool), the schema of kunlun-system's database `kunlun-system-schema`, three desktop Apps, two Rust SDKs, and two
command-line tools:

- **Kunlun Trading Terminal** (`kunlun-trading-app`, egui): orders, positions with their P&L, the plan with targets
  and the day's risk limits, the account's tasks, the 5-minute chart of the order's symbol with the account's fills,
  instrument names from the instrument master, signed online updates.
- **Kunlun Manager** (`kunlun-manager-app`, Tauri and React): funds, managers, accounts, banks, transfers, ledger,
  P&L, risk control, tasks, the instrument master, announcements; it reaches kunlun-system through the gateway.
- **Kunlun-chan** (`kunlun-chan`, egui, 昆仑酱): an AI trading partner built from the trading App's chart, order forms
  and tables; the model is an agent of the Agent Client Protocol or an OpenAI-compatible API of yours.
- **SDKs**: `kunlun-client` (the trading client protocol) and `kunlun-manager-client` (the manager protocol).
- **Tools**: `kunlun-cli` (Internet client, including `kunlun-cli manager`) and `kunlun-secret` (password hashes,
  database passwords and the ClOrdID key for `.env`, the gateway's private CA and TLS certificates, update signing).

</details>

<details>
<summary>Directory layout</summary>

```text
common/                 kunlun-common: wire protocol, FIX report dialect, market and account models,
                        reliable channels, stub interfaces
services/               gateway, dispatch, account, order, reply, system, data, position, quote
libs/                   simulated matching engines (kunlun-sim-core, kunlun-sim-fx, kunlun-sim-cna), database
                        library (kunlun-db), risk engine (kunlun-risk), kunlun-system's database schema
                        (kunlun-system-schema)
apps/                   kunlun-trading-app (desktop trading App), kunlun-manager-app (desktop manager App),
                        kunlun-chan (AI trading partner)
tools/                  kunlun-cli (command-line client), kunlun-secret (secrets, certificates, signing keys)
sdk/                    kunlun-client (trading SDK), kunlun-manager-client (manager SDK)
tests/e2e/              kunlun-e2e: end-to-end tests that start the real service binaries
configs/dev/            offline template configuration and shared sample data (no addresses or secrets)
configs/examples/       configuration examples (HTTP market-data sources, with placeholders)
configs/app-connection/ connection profiles of the desktop Apps (dev: local gateway; release: packaged into releases)
.env.example            template of the git-ignored .env with host addresses, secrets, and database settings
deploy/systemd/         systemd units for the nine services
deploy/compose/         configuration overrides for docker-compose.dev.yml
deploy/mysql/           MySQL 8.4 test server (Docker Compose)
deploy/README.md        three-machine installation guide
scripts/dev/            start and stop (start-all, stop-all, and the per-host prepare-host, start-gateway-host,
                        start-proxy-host), build-release, pack-client, pack-manager, run-client, run-manager,
                        new-gateway-ca, publish-update, announce, check-versions, third-party-licenses
scripts/ci/             repository checks of CI: links, translation headers, machine-specific strings
.github/                CI workflows, Dependabot, issue and pull request templates
docs/                   documentation
Dockerfile              builder and runtime image used by docker-compose.dev.yml
docker-compose.dev.yml  three-machine simulation
```

</details>

<p align="right"><a href="#top">Back to top</a></p>

## 📚 Documentation

The documentation site, [fatfingererr.github.io/kunlun](https://fatfingererr.github.io/kunlun/?lang=en), is available in English, 简体中文 and 繁體中文.
English is the original of every document.

| Start here | Site | Repository |
|---|---|---|
| Getting started | [site](https://fatfingererr.github.io/kunlun/getting-started/) | [docs/getting-started.md](docs/getting-started.md) |
| Using the release packages | [site](https://fatfingererr.github.io/kunlun/downloads/) | [docs/getting-started.md](docs/getting-started.md#using-the-release-packages) |
| Trading Terminal guide | [site](https://fatfingererr.github.io/kunlun/features/trading-terminal/) | [package README](apps/kunlun-trading-app/package/README.md) |
| Manager guide | [site](https://fatfingererr.github.io/kunlun/features/manager/) | [package README](apps/kunlun-manager-app/package/README.md) |
| Architecture | [site](https://fatfingererr.github.io/kunlun/architecture/) | [docs/architecture.md](docs/architecture.md) |
| Configuration | [site](https://fatfingererr.github.io/kunlun/reference/configuration/) | [docs/configuration.md](docs/configuration.md) |
| Protocols | [site](https://fatfingererr.github.io/kunlun/reference/) | [docs/protocols/](docs/protocols/client-v1.md) |
| Glossary | [site](https://fatfingererr.github.io/kunlun/glossary/) | [docs/glossary.md](docs/glossary.md) |

<details>
<summary>All documents</summary>

English is the original of every document. The documents marked 简体中文 or 繁體中文 also have a Simplified or a Traditional Chinese translation;
the deep references (configuration, protocols, architecture) are in English.

| Document | Content |
|---|---|
| [docs/getting-started.md](docs/getting-started.md) | From a fresh clone to an order in the trading App, offline ([简体中文](docs/getting-started.zh-CN.md), [繁體中文](docs/getting-started.zh-TW.md)) |
| [docs/architecture.md](docs/architecture.md) | Services, topology, connection matrix K1–K31, order and report lifecycle, positions and P&L, market data, manager functions, risk control, tasks, the daily instrument master, reliability |
| [docs/development.md](docs/development.md) | Building, testing, running everything locally, the CLI tools, the SDK examples |
| [docs/configuration.md](docs/configuration.md) | Every configuration section and key, `clients.toml`, `instruments.toml`, the Apps' `connection.env` and `.env` |
| [docs/deployment.md](docs/deployment.md) | Deployment model, ports and firewall, start-up order, NTP, TLS, persistent data, monitoring, rollout of each function |
| [deploy/README.md](deploy/README.md) | Step-by-step installation on three machines with systemd |
| [docs/operations/release-trading-app.md](docs/operations/release-trading-app.md) | Releasing a trading App version for online update ([简体中文](docs/operations/release-trading-app.zh-CN.md)) |
| [docs/operations/release-github.md](docs/operations/release-github.md) | Publishing the packages of a version on GitHub Releases, the connection pack, onboarding a user ([简体中文](docs/operations/release-github.zh-CN.md)) |
| [docs/protocols/client-v1.md](docs/protocols/client-v1.md) | Client frame v1: login, messages, market data, bar and instrument master pages, targets, the risk plan, tasks, the manager protocol |
| [docs/protocols/update-v1.md](docs/protocols/update-v1.md) | Trading App update protocol: releases, manifest and signature, file downloads |
| [docs/protocols/fix-dialect.md](docs/protocols/fix-dialect.md) | Kunlun's FIX 4.4 execution-report dialect |
| [docs/protocols/internal.md](docs/protocols/internal.md) | Internal protocols K2, K4–K19, K22–K28, K30, K31 |
| [services/system/PROTOCOL.md](services/system/PROTOCOL.md) | kunlun-system: ranges, control, daily directory, launcher, emergency channel, administration interface |
| [docs/error-codes.md](docs/error-codes.md) | Reject codes and the error catalog |
| [docs/glossary.md](docs/glossary.md) | Glossary, with the Chinese terms of the Apps |
| [configs/README.md](configs/README.md) | Configuration files and lookup rules |
| [apps/kunlun-trading-app/package/README.md](apps/kunlun-trading-app/package/README.md) | User guide of Kunlun Trading Terminal (a Simplified Chinese version is in preparation) |
| [apps/kunlun-manager-app/package/README.md](apps/kunlun-manager-app/package/README.md) | User guide of Kunlun Manager ([简体中文](apps/kunlun-manager-app/package/README.zh-CN.md)) |
| [apps/kunlun-chan/README.md](apps/kunlun-chan/README.md) | Kunlun-chan: running it, connecting a model, its files and its source |
| [sdk/client/rust/README.md](sdk/client/rust/README.md) | Trading client SDK `kunlun-client` ([简体中文](sdk/client/rust/README.zh-CN.md), partly translated) |
| [sdk/manager/rust/README.md](sdk/manager/rust/README.md) | Manager SDK `kunlun-manager-client` |
| [CONTRIBUTING.md](CONTRIBUTING.md) | Building, testing, commit and sign-off rules, translations ([简体中文](CONTRIBUTING.zh-CN.md)) |
| [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) | Contributor Covenant 2.1 ([简体中文](CODE_OF_CONDUCT.zh-CN.md)) |
| [SECURITY.md](SECURITY.md) | Reporting vulnerabilities, threat model, update signing keys ([简体中文](SECURITY.zh-CN.md)) |
| [DISCLAIMER.md](DISCLAIMER.md) | Terms on simulation, investment advice, regulated use and market data ([简体中文](DISCLAIMER.zh-CN.md), [繁體中文](DISCLAIMER.zh-TW.md)) |
| [NOTICE](NOTICE) | Third-party assets, recorded test data, names and affiliation |
| [CHANGELOG.md](CHANGELOG.md) | Changes per version |

</details>

## 🚧 Project status

Kunlun is at version 0.x and has a single maintainer, who maintains it on a best-effort basis: there is no commitment
to response times for issues, pull requests or questions. Until 1.0, protocols, configuration keys, storage formats
and APIs may change in incompatible ways between minor versions; [CHANGELOG.md](CHANGELOG.md) lists the changes.

## 🤝 Contributing and security

Bug reports, questions and pull requests are welcome; read [CONTRIBUTING.md](CONTRIBUTING.md) first, and open an issue
before a larger change. Every pull request commit carries a DCO `Signed-off-by` line. Report vulnerabilities privately
through GitHub's [private vulnerability reporting](https://github.com/fatfingererr/kunlun/security/advisories/new),
never in a public issue ([SECURITY.md](SECURITY.md)). Kunlun is developed with the help of AI coding assistants, mainly
Claude Code; the maintainer reviews every change before it is merged, and commits made with an assistant name it in a
`Co-Authored-By` trailer ([rules for AI-assisted contributions](CONTRIBUTING.md#ai-assisted-contributions)). Everyone
taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md).

## 📃 License

MIT; see [LICENSE](LICENSE). Third-party assets and their licenses are listed in [NOTICE](NOTICE). Kunlun is a
simulator: read the [Disclaimer](DISCLAIMER.md) before you use it.

<p align="right"><a href="#top">Back to top</a></p>
