+++
title = "Features"
description = "What Kunlun contains: the trading terminal, the manager App, and the services and tools behind them."
template = "section.html"
+++

Kunlun has three parts that work together. Every part simulates: nothing connects to a broker or an exchange, and no real trade is ever executed.

## The Trading Terminal

{{ link(to="features/trading-terminal", text="The Kunlun Trading Terminal") }} is the desktop App an account holder trades with. It sends limit orders for FX pairs and China A-shares, follows them, shows the positions and their profit and loss, the plan with its targets and risk limits, the account's tasks, and a 5-minute chart of the symbol with the account's own fills on it.

## The Manager

{{ link(to="features/manager", text="Kunlun Manager") }} is the App of the people who run a community: it creates funds, managers and accounts, funds the banks, allocates money to accounts, sets risk limits, defines tasks, follows the funds' daily P&L and announces maintenance.

## Services and tools

{{ link(to="features/services", text="The services and tools") }} are what the Apps talk to: a TLS gateway, session and order routing, accounting with risk control, the simulated matching engines, positions and P&L, market data, and a data service that is the only one to touch the database. The command-line client and two Rust SDKs speak the same protocols as the Apps.

## Where to go next

- See the Apps at work in the {{ link(to="gallery", text="Gallery") }}.
- Run everything on one machine, offline, with {{ link(to="getting-started", text="Getting started") }}.
- Download the Apps from {{ link(to="downloads", text="Downloads") }} (you need a connection pack from the operator of a gateway).
- Read how the pieces fit together in {{ link(to="architecture", text="Architecture") }}.
