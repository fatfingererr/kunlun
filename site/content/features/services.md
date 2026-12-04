+++
title = "Services and tools"
description = "The nine Rust services, the command-line client, the two SDKs and the secrets tool behind Kunlun."
+++

Kunlun is a set of nine Rust services, a command-line client, two Rust SDKs and a tool for secrets. The services run on three machines, the Gateway host, the Middle Office host and the Trading Platform host; for development all of them run on one machine from the template configuration.

## The nine services

| Service | Host | What it does |
|---|---|---|
| `kunlun-gateway` | Gateway host | The only entry from the Internet: TLS, connection defense, forwarding client connections to dispatch; it also serves market data (subscriptions to 5-minute bars, bar pages and the daily instrument master) |
| `kunlun-dispatch` | Middle Office host | Sessions: login of clients, the order uplink, and the fan-out of reports and status |
| `kunlun-account` | Middle Office host | Accounting: the order intake gate, order IDs, sharded risk control (a daily trading limit per currency and inventory levels per symbol, per market off, shadow or enforce), the order and report cache, the account's tasks, and the off-hours order queue for A-share day limit orders |
| `kunlun-reply` | Middle Office host | Report intake: validates FIX reports, numbers them and forwards them to dispatch |
| `kunlun-system` | Middle Office host | Coordination and the back end of the manager App: number ranges, trading halts, subprocess launch, users, funds, banks, the ledger, risk settings, tasks, the daily publication, announcements and the trading App's signed update releases |
| `kunlun-data` | Middle Office host | The data service and the only one with access to the shared database (MySQL or SQLite): log events, audit records, positions and P&L |
| `kunlun-position` | Middle Office host | Positions and P&L from FIFO lots, per market and currency, maximum drawdown and recovery factor, marks from 5-minute bars |
| `kunlun-order` | Trading Platform host | The order shell: dispatches by market to the simulated FX and A-share matching engines and produces FIX 4.4 reports |
| `kunlun-quote` | Trading Platform host | Market data: A-share 5-minute bars from recorded files (the default) or from HTTP sources you configure, the trading calendar and the daily instrument master |

An order travels client, dispatch, account, order; its reports travel order, reply, dispatch. Every link between two services is a reliable channel with sequence numbers, an outbox and acknowledgements. See {{ link(to="architecture", text="Architecture") }}.

## Simulated matching

The matching engines are libraries (`kunlun-sim-core`, `kunlun-sim-fx`, `kunlun-sim-cna`). FX orders fill at once at any time. A-share orders fill at once, or on 5-minute bars (the touch rule, the limit price or the bar's open when better, quantity capped by the bar's volume), and day limit orders sent outside trading hours wait in the off-hours queue for the next trading day. Kunlun connects to no broker or exchange.

## Tools and SDKs

- **`kunlun-cli`** is the command-line client of the Internet protocol: log in, send and cancel orders, query positions and P&L, subscribe to bars. `kunlun-cli manager` does everything the manager App does.
- **`kunlun-secret`** makes the secrets of a deployment: password hashes, database passwords and the order ID key for `.env`, the gateway's private CA and TLS certificates, and the update signing keys.
- **SDKs**: `kunlun-client` (the trading client protocol) and `kunlun-manager-client` (the manager protocol), Rust libraries with examples.

## Market data

Kunlun ships no data-source address; its defaults read recorded files. It is not affiliated with any website, vendor or exchange. If you configure HTTP sources you must hold the rights to the data and follow the terms of its provider.

## Where to read more

- {{ link(to="reference", text="Reference") }} has the configuration, deployment and development guides and the protocols, in English.
- {{ link(to="getting-started", text="Getting started") }} runs the services on one machine.
