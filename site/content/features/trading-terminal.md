+++
title = "Kunlun Trading Terminal"
description = "The desktop trading App: orders, positions and P&L, plan and risk limits, tasks, a 5-minute chart with fills, export and online updates."
+++

Kunlun Trading Terminal (`kunlun-trading-app`) is the desktop order entry for the Kunlun gateway. It is built with egui, runs on Windows and macOS (Linux desktops are experimental), embeds its fonts and needs nothing installed. It ships with `kunlun-cli`, a command-line client for connection checks and scripted orders.

{{ figure(id="T01", alt="The Kunlun Trading Terminal with the order form, a 5-minute chart and the orders tab", caption="The trading terminal.") }}

## Orders

- Every order is a limit order valid for the trading day, so the form asks only for the symbol, side, price and quantity; the market is recognised from the symbol.
- Press **L** to buy and **S** to sell while no text field has the cursor. The order form turns dark red for a buy and dark blue for a sell.
- A-share quantities are entered in lots of 100 shares; under the quantity, shortcut buttons put a share (100%, 50%, 30%, 25%, 20%, 10%) of today's target quantity from the plan into the field.
- Each open order has a **Cancel** and a **Replace** button in its row. A-share exchanges take no replace, so the App cancels the order and sends a new one once the cancel is confirmed; FX orders use a replace request.
- The order list can be narrowed by side, instrument and market, searched by keyword, and shows closed orders on request.
- Instrument names (for example `贵州茅台 (600519)`) come from the daily instrument master, which the App also keeps on disk for the first seconds of the next run.

## Positions and P&L

The **Positions** tab lists every holding with its quantity, average cost, last price and profit and loss, including today's realised and unrealised part, the maximum drawdown and the recovery factor of the position, and a summary row on top. P&L is booked from FIFO lots with their fees and taxes. Rows of different currencies are never added together.

{{ figure(id="T04", alt="The Positions tab with several holdings, their P&L and a summary row", caption="Positions and P&L.") }}

## Plan, risk limits, targets and tasks

- The **Plan** tab shows what the managers set for the account: a target (a quantity or an amount per symbol and day) and the risk limits, such as a daily trading limit per currency and inventory levels per symbol. A field that is limited is tinted red.
- The **Funds** tab shows the cash and the trading limit of each currency.
- The **Tasks** tab of the side panel, next to **Trade**, shows the account's tasks (goals in a symbol by a deadline) with a progress bar, the target, today's progress, the current value and what remains.

{{ figure(id="T05", alt="The Plan tab with risk limits and targets", caption="The plan with risk limits and targets.") }}

## The 5-minute chart

The chart above the tabs follows the symbol of the order form. It shows the last trading days side by side as 5-minute candles with the previous close as a dashed line, a volume profile, the price of your orders as lines, and an arrow for every fill (red up for a buy, blue down for a sell) with the full history of fills. Drag to move through time and prices, turn the wheel to zoom, drag the price axis to zoom the prices, and press the Left and Right arrow keys to add or remove a day.

{{ figure(id="T03", alt="The 5-minute chart with fill arrows, a volume profile and the previous close", caption="The chart with fills and the volume profile.") }}

## Notifications, announcements, export and screenshots

- **Notifications** list the order events of the session; system announcements of the operator (maintenance and other notices) pop up at the bottom right and, when they are warnings, stay as a banner.
- Each table has **Settings** to choose its columns, and **Export** to save or copy the table as a PNG or a PDF.
- The **Screenshot** menu copies or saves the whole App or the chart as a PNG.

## Language, updates and settings

The interface starts in English; **Settings** switches it to Simplified Chinese. The App updates itself from the gateway it is configured for (Windows and macOS): each update is verified against minisign signatures before it is installed, and it never touches the CA certificate. Your account and password can be remembered on the login panel. Connection settings (`connection.env`) and the CA certificate come from the operator's connection pack; the login window cannot change the server.

## Where to read more

- The full user guide is [`apps/kunlun-trading-app/package/README.md`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-trading-app/package/README.md) in the repository and in every package.
- {{ link(to="getting-started", text="Getting started") }} shows how to run the App against a local gateway and how to use a release package.
- {{ link(to="downloads", text="Downloads") }} lists the packages and how to verify them.
