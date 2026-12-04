+++
title = "Kunlun Manager"
description = "The desktop App for running a community: funds, managers, accounts, banks, transfers, risk control, tasks, P&L and announcements."
+++

Kunlun Manager (`kunlun-manager-app`) is the desktop App of the people who run a community of funds. It is built with Tauri and React, runs on Windows (macOS and Linux desktops are experimental) and reaches kunlun-system through the gateway. A manager sees the funds assigned to that manager only.

{{ figure(id="M02", alt="The Funds page of Kunlun Manager with a test fund, its manager, its number of accounts and the next account number", caption="The Funds page.") }}

## What you can do

| Area | Pages |
|---|---|
| General | **Dashboard** (the daily P&L trend of each fund, in percent of the starting capital), **Funds**, **Managers**, **Accounts**, **Tasks** |
| Money | **Bank**, **Transfers**, **Risk control**, **Ledger**, **P&L** |
| System | **Publication**, **Trading calendar**, **Instrument master**, **Quote subscriptions**, **Audit**, **System announcements** |

- **Funds, managers and accounts.** Create a fund (a four-character code), its managers and its trading accounts (a seven-digit number under the fund code); reset passwords; suspend an account. An administrator can suspend an account at once from **Accounts** with the emergency suspension, even while the data service is restarting.
- **Banks and transfers.** Every fund has a bank per currency. Fund and defund move money between the outside and a bank; allocation and recall move it between a bank and an account. Every movement is written to the **Ledger**.
- **Risk control.** Per account, a card per currency shows the cash at the day's baseline, the day's trading limit and its estimated use; the percent and amount fields are linked. One tab per market holds the inventory levels of each symbol. A change takes effect at once and is kept in the adjustment log.
- **Tasks.** Ask the accounts of a fund to reach a quantity, a market value or an average cost in one A-share symbol by a deadline. The system judges each account every morning at 08:00 from its position at the previous close; the detail page shows each account's live value and gap, the last verdict and the daily progress. The trading terminal shows every account its own tasks.
- **P&L.** Profit and loss per fund and per account, with the price time of each mark on hover, and the dashboard's daily trend.
- **Instrument master and quote subscriptions.** The daily A-share instrument master and which symbols the market-data service serves.
- **System announcements.** Maintenance and other notices pop up at the bottom right; warnings stay as a banner on top of every page until they end.
- **Pending.** When the system cannot take a change at the moment, the App sends it again by itself for up to ten minutes and lists it in the **Pending** panel.

Amounts are shown in the units of their currency, aligned right, and rows of different currencies are never added up or converted. The interface is in English or Simplified Chinese.

## Where to read more

- The user guide is [`apps/kunlun-manager-app/package/README.md`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-manager-app/package/README.md) in the repository and in every package.
- Everything the App does is also available from `kunlun-cli manager`.
- {{ link(to="downloads", text="Downloads") }} lists the packages; you need a connection pack from the operator of the gateway.
