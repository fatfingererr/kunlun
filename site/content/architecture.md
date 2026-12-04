+++
title = "Architecture"
description = "The three machines, the order path from client to matching engine and back, FIX 4.4 reports, and the reliable channels between services."
+++

Kunlun runs as nine services on three machines. Only the gateway on the Gateway host faces the Internet; the other services talk to one another over a private network. Clients (the two Apps and `kunlun-cli`) connect to the gateway over TLS.

{{ figure(id="D01", alt="Diagram of the three machines and their services: gateway on the Gateway host, dispatch, account, reply, system, data and position on the Middle Office host, order and quote on the Trading Platform host; solid lines for orders and reports, dashed lines for market data and data", caption="The services on three machines. Solid lines carry orders and reports, dashed lines carry market data and data.") }}

## The three machines

| Host | Services | Role |
|---|---|---|
| Gateway host | `kunlun-gateway` | The Internet entry point: TLS termination, connection defense, per-connection market-data subscriptions, bar pages and the instrument master pages |
| Middle Office host | `kunlun-dispatch`, `kunlun-account`, `kunlun-reply`, `kunlun-system`, `kunlun-data`, `kunlun-position` | Sessions, accounting with risk control, report intake, coordination and the manager back end, the database, positions and P&L |
| Trading Platform host | `kunlun-order`, `kunlun-quote` | Simulated matching and market data |

For development all services run on one machine from `configs/dev/`; a three-container simulation with Docker Compose reproduces the three-machine layout.

## The path of an order

1. A client sends an order to the gateway (TLS, port 8888 with backup ports 8889 and 8890).
2. The gateway forwards it to **dispatch**, which owns the sessions and the login.
3. Dispatch passes it to **account**, which assigns the order ID and applies the risk control: the account's daily trading limit per currency and inventory levels per symbol, per market off, shadow or enforce. A-share day limit orders sent outside trading hours wait here in the off-hours queue.
4. Account sends it to **order**, which dispatches by market to the simulated FX or A-share matching engine.
5. The engine's result comes back as a **FIX 4.4 execution report** to **reply**, which validates it, numbers it and forwards it to dispatch.
6. Dispatch pushes the report to every session of the account and forwards a copy to account; **position** receives a copy of every report from reply and books it into FIFO lots.

{{ figure(id="D02", alt="Diagram of one order's journey from the client through gateway, dispatch, account and order, and back as a FIX report through reply and dispatch", caption="The journey of an order and its reports.") }}

## Reliability

Every link between two services is a reliable channel: messages carry sequence numbers, wait in an outbox until they are acknowledged and are sent again after a reconnect. Each hop commits upstream only after the downstream acknowledgement, so account receives every report at least once and de-duplicates by FIX tags 49, 56 and 34. `kunlun-data` is the only service that connects to the database, and the business path never waits for it: while the database is down it spools.

## Market data

`kunlun-quote` serves 5-minute bars of the A-share symbols its three subscribers declared: order (the symbols of resting orders), position (the symbols it marks) and the gateway (the union of what the connected clients subscribed). By default it reads recorded files; HTTP sources are an option you configure yourself. The gateway answers the clients' market-data requests itself, reading bar pages and the daily instrument master from the data service.

## Positions, P&L and managers

`kunlun-position` books every fill into FIFO lots with fees and taxes and keeps P&L at five levels (total, fund, account, symbol, order) per market and currency, with the maximum drawdown and the recovery factor. `kunlun-system` is the back end of the manager App: funds, managers, accounts, banks and their ledger, risk settings, tasks, the daily publication of the directory to the other services, announcements and the signed update releases of the trading App.

## Read more

- The full connection matrix, the lifecycles and the reliability design are in the {{ link(to="reference/architecture", text="architecture reference", en=true) }} (English).
- {{ link(to="features/services", text="Services and tools") }} lists what each service does.
- {{ link(to="reference", text="Reference") }} indexes the configuration, deployment and protocol documents.
