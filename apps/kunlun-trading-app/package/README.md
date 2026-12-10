# Kunlun Trading Terminal

A Simplified Chinese version of this guide (简体中文版) is in preparation.

Kunlun Trading Terminal (昆仑交易终端, `kunlun-trading-app`) is the desktop order entry for the
Kunlun trading gateway, together with `kunlun-cli`, a command-line client for connection checks.
Kunlun is a simulated trading system for learning, research and simulation; nothing in the App is
investment advice. **Settings** > **About…** shows the whole disclaimer.

## Contents

| File | Purpose |
|---|---|
| `kunlun-trading-app.exe` (Linux and macOS: `kunlun-trading-app`) | The trading App. Fonts are built in; nothing has to be installed |
| `kunlun-cli.exe` (Linux and macOS: `kunlun-cli`) | Command-line client for troubleshooting and scripted orders |
| `.env` | Your own settings (account, language, time zone, chart); only in a package prepared for you, or created by the App to keep the language you pick |
| `.env.example` | Template that lists every setting of `.env` |
| `connection.env` | Connection settings: the server address, its backup ports and where the CA certificate is. A package from your operator and every update provide it, and an update replaces it; do not edit it. A package downloaded from GitHub has none: see [A package without connection settings](#a-package-without-connection-settings) |
| `connection.env.example` | Only in a package downloaded from GitHub: the keys of `connection.env` with a placeholder address; the App does not read it |
| `certs/ca.pem` | Certificate of the gateway's certificate authority (CA); in a package prepared by your operator, or put there from your operator's connection pack. Updates never touch it |
| `certs/README.md` | What to do when the CA certificate is missing or cannot be used |
| `docs/` | Client protocol, FIX report dialect, error codes |
| `SHA256SUMS` | SHA-256 checksums of the App's files in this package; `.env` (your own settings) and the CA certificate (`certs/ca.pem`) are not listed, because they are not part of the App and updates never touch them. The list is the same as in the App's online update |
| `update-manifest.json` | In a release package: list of the App's files with their sizes and SHA-256 checksums; an update uses it to know which files belong to the App. After an update `update-manifest.json.minisig`, its signature, is there too |
| `.update/` | Created by the App: downloads, the backup and the state of [updates](#updates) |
| `cache/columns.json` | Created by the App: the columns each account hides in the tabs (see [Columns](#columns)) |
| `cache/instruments.json` | Created by the App: the codes, names and industries of the last instrument master read, for the first seconds of the next run (see [Instrument master](#instrument-master)) |
| `cache/price_steps.json` | Created by the App: the step of the arrows beside a price, one per market (see [Orders](#orders)) |
| `exports/` | Created by the App: the tables you save from a tab's **Export** menu, as PNG or PDF (see [Export](#export)) |
| `LICENSE`, `NOTICE`, `licenses/` | License of the App (MIT) and the third-party notices; `licenses/OFL.txt` is the license of the embedded fonts (SIL Open Font License 1.1), `licenses/THIRD_PARTY_LICENSES.html` the license texts of the Rust crates the App is built from |

The package contains no private key. It contains a password only when the person who prepared it
added one to `.env` on purpose (see `KUNLUN_PASSWORD` below).

## Start

1. Extract the whole archive into a folder of your choice, for example `C:\kunlun`. Do not start the
   App from inside the zip file: it would not find `connection.env`, `certs/ca.pem` and `.env`.
2. Windows: double-click `kunlun-trading-app.exe`. Linux: run `./kunlun-trading-app` (first run
   `chmod +x kunlun-trading-app kunlun-cli` if the files are not executable). macOS: run
   `./kunlun-trading-app` in Terminal, or double-click it in Finder, which runs it in a Terminal
   window.
3. The login panel asks only for the account and the password; the account, and the password when
   `.env` has one, are filled in from `.env`. Enter your password if it is empty and click **Log in**.
   The line under the panel says what the App is for; its **Disclaimer** link (`免责声明`) opens the
   About window with the whole disclaimer.
4. **Remember account and password** (`记住账户密码`) under the password: ticked, a successful
   login saves its account and password in `.env` next to the executable (`KUNLUN_ACCOUNT`,
   `KUNLUN_PASSWORD`; the file is created when there is none), so the next start fills both in.
   The password is stored in **plain text**: anyone who can read that file can log in, so tick it
   only on your own computer. Unticked, the next successful login removes the saved password and
   keeps the account. A failed login saves nothing. The box starts ticked when `.env` holds a
   password, and is disabled when the App reads its settings from a `.env` it does not write (one
   named by `--env-file` or `KUNLUN_ENV_FILE`, or one in the working directory).

The server and the CA certificate are not set in the login panel: the App takes them from
`connection.env` and `certs/ca.pem` (see [Connection settings](#connection-settings-connectionenv)).
It always reads `.env`, `connection.env` and the CA certificate from the folder that contains the
executable, so it also works from a shortcut or after the folder was moved.

### When logging in does not work

The App checks the connection settings and the CA certificate when it starts, and the CA certificate
again each time you click **Log in**. The login panel then says what is wrong, and every message that
asks you to contact your operator names the log file (`日志：…`) to send along. The link under it,
**Open the log folder** (`打开日志目录`), opens the log's folder with the file selected (Windows), or
shows it in Finder (macOS), ready to attach to a message:

| Message (Chinese interface) | What to do |
|---|---|
| `连接设置无效（<file>：<key>）。请联系管理员重新安装。` | `connection.env` cannot be used; **Log in** stays disabled. Ask your operator for a new package |
| `无法登录：目录下找不到连接服务器所需的证书文件 (ca.pem)` | The CA certificate is missing. Ask your operator for it and save it as `certs/ca.pem` (see `certs/README.md`); the next **Log in** uses it without a restart |
| `CA 证书文件无法使用（<path>）：<reason>。请联系管理员。` | The file is not a CA certificate (for example a server certificate, or a file with a private key). Ask your operator for the right one |
| `CA 证书已于 <date> 过期，无法连接服务器。…` | The CA certificate has expired (by this computer's clock). Ask your operator for a new one |
| `CA 证书将于 <date> 到期，请提前联系管理员。` | A reminder from 14 days before the end; logging in still works |
| `无法验证服务器证书：CA 证书与服务器不符，或服务器证书已过期。请联系管理员。` | The server's certificate does not match your CA certificate, or has expired. It shows when you click **Log in** (the quiet update check at start does not show it); **Log in** and **Check for updates** then pause for 20 seconds and count down, so that repeated tries do not get your computer blocked by the server |
| `无法连接服务器 <address>（含备用端口 8889,8890）。…` | Nothing answered at the address or its backup ports. Check the network (for example a VPN or similar network) and try again |

You receive your password from your operator through a separate channel. The App stores a password
typed in the login panel only when **Remember account and password** is ticked (see [Start](#start)). A
password in `.env` is kept there in plain text: anyone who can read the folder can log in with it, so
keep one only on your own computer or for testing, and do not pass such a folder on.

### Windows SmartScreen

The executables are not code-signed, so the first start may show "Windows protected your PC". Check
the file first in PowerShell:

```powershell
Get-FileHash .\kunlun-trading-app.exe -Algorithm SHA256
```

The hash must match the `kunlun-trading-app.exe` line in `SHA256SUMS` (on Linux: `sha256sum -c SHA256SUMS`).
If it matches, click **More info**, then **Run anyway**.

### A package without connection settings

The packages on the GitHub Releases page carry no `connection.env` and no `certs/ca.pem`; they cannot log in until
you add the two files your operator gives you in a connection pack:

1. Unpack the package into a folder you can write to (not `C:\Program Files` or `/Applications`).
2. Copy the pack's `connection.env` next to the executable and its `certs/ca.pem` to `certs/ca.pem` of the folder.
3. Compute the SHA-256 of `certs/ca.pem` (`Get-FileHash .\certs\ca.pem -Algorithm SHA256`,
   `shasum -a 256 certs/ca.pem` or `sha256sum certs/ca.pem`) and confirm it with your operator by phone or in person.
   Do not use a CA file whose hash differs.
4. Start the App and log in with the account and password your operator gives you separately.

The `SHA256SUMS` of such a package covers every file it ships; the two files you add are not part of it, so adding them
does not break a check. A new package (for example on Linux, which has no online update) needs the same two files:
copy them, with `.env` and `cache/`, from the old folder.

### macOS

The executables are not signed or notarized, and a downloaded archive carries the quarantine mark, so Gatekeeper may
refuse the first start ("cannot be opened because the developer cannot be verified", or "is damaged"). After unpacking,
remove the mark from the whole folder once, then start the App:

```bash
xattr -dr com.apple.quarantine <folder>
./kunlun-trading-app
```

### Requirements

- Windows 10 or 11 (x64), macOS on Apple silicon or Intel, or Linux x86_64 (experimental, built on Ubuntu 22.04: glibc 2.35 or newer)
  with a desktop session (X11 or Wayland).
- OpenGL 2.0 or later. Some virtual machines without a graphics driver and some remote-desktop
  sessions offer only OpenGL 1.1; the window then does not open and the log file says why.

## Orders

- Every order is a limit order valid for the trading day (ROD), so the form asks only for the
  symbol, side, price and quantity; the market is recognised from the symbol.
- **Side**: the new order form sits on a dark red background for **Buy** and a dark blue one for
  **Sell** (pale red and pale blue with a light system theme), and the two sides are written in bold
  bright red and bright blue. Press **L** for buy and **S** for sell (long / sell) whenever no text
  field has the cursor; the key also opens the **Trade** tab. Typed into a field, the letters are
  just text, and with Ctrl or Alt held they do nothing.
- **Price arrows**: right of the price stand `▲ 0.01 ▼`. The arrows move the price by the number
  between them; with the field empty the first click puts the latest price into it. Type another
  number to change the step. It is a whole number of price ticks: a smaller one becomes one tick
  (0.01 for A-shares; for FX 0.00001, or 0.001 for JPY pairs) and a larger one 1,000 ticks (10.00 for
  A-shares). A-shares and FX keep a step each, which the field shows when the market of the symbol
  changes, and both are there again after a restart (`cache/price_steps.json`). The **Replace Order**
  panel has the same arrows on its new price; they start from the price of the order.
- **Quantity shortcuts**: under the quantity of an A-share symbol, **100%**, **50%**, **30%**,
  **25%**, **20%** and **10%** put that share of the symbol's target quantity for today (the
  **Plan** tab's `目标数量`, the target amount over the value of a lot at the previous close, see
  [Plan](#plan)) into the field, in whole lots cut down: with a target of 18 lots, 30% gives 5
  lots. Hovering a button names the base (`按今日计划的目标数量 18 手计算，无条件舍去`). Without a
  plan for today (none, or one for tomorrow), or without any price, the buttons are greyed out and
  say why. The **Replace Order** panel has them too under the new quantity of an A-share order, where
  they give the new total quantity.
- A-share quantities are shown and entered in lots (1 lot = 100 shares), as bare numbers
  without a unit. The quantity field of an A-share symbol takes a positive whole number of lots
  (`5` sends 500 shares). The order list (quantity), the **Replace Order** and
  **Cancel Order** panels (also a new quantity, a whole number of lots) and the chart's volume
  use lots too, written as a whole number when the shares are a multiple of 100 and as the exact
  decimal otherwise (`2`, `1.5`, `0.01`). FX quantities stay in units of the base currency. When another symbol is recognised in the
  symbol field, the quantity typed so far is cleared, so that a quantity meant for one instrument is
  never sent for the next. The server, kunlun-cli and the System tab's log keep
  counting in shares (the log adds the lots of A-share orders).
- The server assigns every order its client order ID (ClOrdID, FIX tag 11: `N` followed by 11
  letters and digits), the ID the order list shows. After **Send order** the order is listed at once
  and receives its ClOrdID when the server answers. Until then it is known by its request number
  (`client_ref`), which the form shows after sending and the order list shows when you hover over
  the order's ClOrdID.
- Click an order's instrument (`贵州茅台 (600519)`, see [Instrument master](#instrument-master)) in
  the order list to fill its code into the new order form.
- Click an order's ClOrdID in the order list to fill it into both the **Replace Order** and the
  **Cancel Order** panel; the **Trade** tab opens. Each panel looks the ClOrdID up in the order list
  and shows the order as side, symbol, quantity and price, so only an open order listed there can be
  replaced or cancelled.
- **Replacing an A-share order**: the exchanges take no replace, so the App does it as a cancel and
  a new order. **Send replace** first sends only the cancel; once the server confirms the order is
  cancelled, the App sends the order again with the same symbol, side and terms, and the one thing
  changed: the new price with the old quantity, or the old price with the new quantity. The new
  quantity is the total, so what the old order filled counts: the new order is the total less the
  filled quantity (a buy cut to whole lots). The panel follows the steps (`改单中：删单已发送，等待确认…`,
  `改单中：已删单，新单已发送（卖出 2 手 @ 1690.00）`, `改单完成：新委托编号 N…`), and once done the
  new order's ClOrdID replaces the old one in both panels, so you can change it again at once. When
  the order filled completely, the cancel is refused, or no confirmation comes within 15 seconds, no
  new order is sent and the panel says why. While a replace runs, **Send replace** and the order's
  `改` are greyed out. FX orders are replaced with a replace request as before.
- Each open order in the list has two one-character buttons, **Cancel** and **Replace** (`删` and
  `改` in Chinese); hovering names what they do. **Cancel** sends the cancel at once and then stays
  greyed out, with the same text, until the server answers it (or for 3 seconds without an
  answer), so the table does not change its width. **Replace** fills the order into both panels
  like a click on its ClOrdID (the **Trade** tab opens), and stays greyed out while the **Replace
  Order** panel names that order or a replace of it waits for its answer. Hovering a greyed-out
  button says why.
- "Order sent", "Replace sent" and "Cancel sent" stay until the server answers the last request
  sent from that form, whether it accepts or rejects it.
- The order list shows open orders; tick **Closed** (`已结束`) to list filled, cancelled and
  rejected ones too. Above the list, three drop-downs narrow it to one **Side** (all, buy, sell),
  one **Instrument** (all, or one of the symbols listed) and one **Market** (all, A-shares, FX), and
  **Keyword** (`关键字`) finds orders by any column shown as the list shows it (status, name or
  code, side, price, quantity, amount, market, ClOrdID, time; not a column hidden in
  [Settings](#columns)), whatever the case; several words separated by spaces must all be found. A list the filters leave empty says so. Either way the
  orders are listed by their last change (the time column), newest first, and an order that
  changes again (a fill, a cancel, its status) moves to the top. The list has no refresh button:
  reports keep it current, and the App asks for the day's orders again every 60 seconds in the
  background. The **Orders** tab title counts the orders that are not finished yet (no
  number when there are none). Each row shows its quantity as `filled/total`, the filled amount (sum of price x quantity over
  its fills, with the currency, two decimals) and the **Avg fill price** (`成交均价`: filled amount
  divided by the filled quantity; two decimals for A-shares);
  the status is one of accepted, partially filled, filled, or cancelled after a cancel request
  (a pending or rejected cancel or replace leaves the status as it was). As in every table of the
  App, the headers are centred and the numbers (price, quantity, amount, average fill price) are
  right-aligned; side and market are centred, other texts start at the left of their column.
- Outside trading hours (A-shares: before 09:29, from 14:55, and on non-trading days) the
  trading service keeps a day limit order and sends it shortly before the next session opens
  (A-shares: 09:29). Such an order is listed as **Queued** (`中台收单` in Chinese); hover the
  status to see when it is sent, with the full time and the trading day (right after a login the
  list only knows that the order waits, so the hover has no time until the order's next status). A queued order can be cancelled like any open order, and replaced like any A-share
  order (cancelled and sent again). Once it is sent the status becomes accepted and then
  follows the order as usual. An order another terminal of the same account queued appears in
  the list too. Market orders and orders that are not valid for the day are not queued: they are
  rejected outside trading hours.
- **Log out**, next to the connection state, clears the orders, notifications and
  [system announcements](#system-announcements), the price and the
  chart, and resets both forms; the login panel keeps the account. Market data that belongs to no
  account stays for the next login to the same server,
  whichever account it uses: the instrument master, the latest prices (shown as not live until the
  next price arrives) and the bars of closed days. A login to another server starts without them.
- **Connection light**: the status bar names the account but not the server. At its right end, before
  the heartbeat round trip (`35.4 ms`), a light shows how the connection stands: **green** under
  100 ms, **yellow** from 100 ms to under 300 ms, **red** from 300 ms on and while the App is
  reconnecting or the connection is closed, **grey** until the first round trip is measured (about
  15 s after logging in). The round trip is written only while logged in. Hover the light or the
  round trip for the state, the server address (`服务器：100.64.0.7:8888`), the round trip, and what
  the colours mean. The round trip is measured at each heartbeat, sent after 15 s without traffic,
  so the light changes at most that often; a connection that answers nothing for 30 s is reconnected and turns it red.

## Instrument master

Every A-share trading day the server builds the instrument master (`商品档`): the short name,
board, trading status and flags (ST, new listing, ex-dividend, …) of every listed share, with its
previous close and price limits. The App reads it after logging in and holds it in memory.
Logging out keeps it for the next login to the same server, whichever account, so names show at
once while the App reads it again.

- **Kept on this computer**: every time the App has read a complete master, it also saves the part
  that seldom changes, the code, short name, exchange, board, trading unit, listing date and
  industry of every share, to `cache/instruments.json` next to the App. When you start the App and log in, and
  when you log in to another server, it starts with those, so names show and the symbol field's
  search works at once, during the few seconds until the server's master is read, or while it
  cannot be read. The status bar then says `5223 个商品 (更新中)` in grey; hover it for the trading
  day of the master saved and when it was saved. Until the server's master is read there
  is no previous close and no price limit (the plan's `昨收价` and the order form's limit warning wait
  for it), no `ST`, `*ST`, `停牌` or `待上市` badge (an `ST` in the name itself still shows), and no
  `商品档中没有此代码` (the share may be new). The server's master then takes its place and is saved
  in turn. A server without the master forgets the saved names like everything else, and leaves the
  file as it is. Deleting the file only makes the next start show codes until the first reading;
  an update leaves `cache/` as it is.

- **Instrument** (`商品`): wherever a code and its name show together they read `名称 (代码)`, the
  name exactly as the exchange gives it, for example `贵州茅台 (600519)` or `万  科Ａ (000002)`. The
  **Orders**, **Positions** and **Plan** tables head that column **Instrument** (`商品`); positions
  and plan rows add the trade class (`贵州茅台 (600519) 融资`). Task cards and task notifications,
  the order line of a notification and of the **Replace Order** and **Cancel Order** panels
  (`买入 贵州茅台 (600519) 3 @ 1457.00 CNY`), the chart's title and the titles of the target dialog
  and the order windows read the same way. A code the master does not list, an FX pair, or any code
  while no master is held shows the code alone. Clicking an instrument still puts its code into the
  new order form; rows keep their order. A task without a name of its own shows the master's name;
  the task itself is not changed.
- **Status bar**: `5223 个商品 (最新)` says how many instruments the master held lists, once the
  server's master of today is read (`5223 instruments (latest)` in English; on a day without
  trading the newest one is the latest); neither its day nor its revision is shown.
  `5223 个商品 (更新中)`, in grey, shows while the App still holds only the codes and names saved on
  this computer (see above). When the server's master is not today's on a trading day it turns red
  and says why, `5223 个商品 (今日未更新)` while today's is being built (every morning until 08:10)
  or `(今日更新失败)` after the server gave up for the day.
  `商品档读取中…` shows while the first reading runs, `商品档尚未就绪` when the server has none
  ready yet, `商品档读取失败` when the reading failed. Hover it for the trading day (`交易日 11/12`),
  the version (`确认版` or `盘前版`), the number of instruments, when it was published, how today
  stands and why the last reading failed; click it to read it again.
- **When it is read**: right after logging in (and after a reconnect), at 08:10 Shanghai time while
  logged in (a login after 08:10 waits for the next day's), at once when the server announces a new
  version, and when you click the status bar's instrument count (`5223 个商品 (最新)`). While today's is not ready yet, or a reading
  failed, it is asked for again every 2 minutes between 08:10 and 15:00. A new day reads nothing by
  itself: the master held becomes the previous day's until 08:10 brings today's.
- **New order form**: the symbol field still takes a code and keeps its label; with the master it also
  searches. From two digits on it lists the codes they start, from one Chinese character on the names
  it is part of (spaces and full-width letters do not matter; there is no pinyin search), at most 20,
  each as `600519 贵州茅台` with its board; the symbols you hold or have a target for come first. The
  list drops down over the fields below. Up and Down move the highlight, Enter or a click puts the code into
  the field, Escape or a click elsewhere closes the list; `商品档中没有符合的名称` says nothing
  matches. The form does not write the symbol's name, board or market under the field, nor its
  previous close and price limits under the price (the chart's title names the symbol). Only
  warnings show there: red badges for `ST`, `*ST`, `停牌`, `待上市`, `退市整理` and `暂不支持交易` (a
  board this system does not trade), `商品档中没有此代码` for a code the master does not list, and,
  under the price, `超出涨跌停，交易所将拒单` for a limit price outside today's limits (not while the
  master held is not today's on a trading day). They are warnings only: no order is blocked by
  them.
- **Find** (`查询`), the button beside the symbol field, opens a window with every instrument of the
  master: type a code or a part of a name, pick a board, or pick a group of industries at the left,
  each with the number of instruments in it; a picked group opens to its industries. Click a row to
  put its code into the form; Enter takes the first one, Escape closes the window. The industries
  come from the server with the master and are kept with the codes and names in
  `cache/instruments.json`; with a server that sends none the list says so
  (`服务器未提供产业资料`), and the window works by code, name and board.
- **A server without the instrument master**: the status bar says `服务器未提供商品档` in grey,
  every place shows codes alone, no notification is added, and everything else works as before. The
  App asks again after the next login or reconnect, or when you click the status bar.
- A name with characters outside the built-in font shows `◻` for them; the font covers the
  characters of GB2312.

## Positions

The **Positions** tab (`持仓`), right of **Orders**, lists the account's positions with their profit
and loss, and the account's cash, as the server's position service keeps them. Its title counts the
positions held (`Positions (2)`). A server without the position service is named above the summary
(`The server does not provide positions`, `服务器未提供仓位服务`), as is any other reason the last
answer brought no data.

- **Summary**: a small table above the positions gives the account's figures in CNY, each label
  centred above its right-aligned value: **Funds** (`资金`), **Market value** (`总市值`),
  **Exposure** (`持仓占比`), **Equity** (`总资产`), **Unrealized to yesterday** (`至昨未实现`),
  **Baseline P&L** (`基准损益`), **Realized to yesterday** (`至昨已实现`), **Today unrealized**
  (`今日未实现`), **Today realized** (`今日已实现`), **Fees and taxes** (`费税`), **Trading P&L**
  (`交易损益`), **Today's P&L** (`今日盈亏`), **P&L to date** (`至今盈亏`), `%`, **Max drawdown**
  (`最大回撤`) and **Recovery factor** (`恢复因子`). The figures add up every position, those closed
  today included, a position without a live price at the server's mark. A sum that leaves out
  positions whose figure is not known (see **P&L columns** below) has `*` after it and says
  `部分代码尚未获取当日成交数据` (today's fills of some symbols are not known yet) on hover. The
  [Plan](#plan) tab has no summary. Hover a label for the formula of its figure;
  the P&L labels show the formulas of the P&L columns:

  | Figure | Hover |
  |---|---|
  | **Funds** | `初始资金 + 已实现损益 – 持仓成本` (deposits + realized P&L – cost of open positions) |
  | **Market value** | `(数量 × 标价) 总和` (sum of (quantity × mark)) |
  | **Exposure** | `总市值 ÷ 总资产` (market value ÷ equity) |
  | **Equity** | `资金 + 总市值` (funds + market value); shown below zero too |
  | `%` | `至今盈亏 ÷ 初始资金` (P&L to date ÷ deposits): the funds put in, the net of the allocations and recalls |
  | **Max drawdown** | `至今盈亏自高点的最大回落 ÷ 初始资金` (largest fall of the P&L to date from its high ÷ deposits) |
  | **Recovery factor** | `区间盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00` (P&L since the start day ÷ max drawdown amount; 0.00 without a drawdown) |

  **Exposure** and `%` are in percent with two decimals (`0.07418` shows `7.42%`); hover them for
  their figures (`4,788,000.00 ÷ 5,988,000.00 = 79.96%`). Unlike the last `%` of the rows, which
  divides by the **Funds**, the summary's `%` divides by what was put in, so it does not move as the
  P&L turns into cash. Without a cash answer **Funds**, **Exposure**, **Equity** and `%` show `—`
  (as do the two shares without an equity or deposits above zero); the other figures stay. Profits
  are red and losses green, the `%` with them. **Max drawdown** and **Recovery factor** are the
  account's, over its A-share positions in CNY (see **Max drawdown and recovery factor** below).
- **When it is read**: right after logging in, 1.5 and 5 seconds after a fill, every minute, and at
  00:06 Shanghai time (after the server started the new trading day); there is no refresh button.
  Positions, targets, cash and the account's P&L are asked for together. An answer that does not come within 15 seconds
  shows `Position query timed out` (`持仓查询超时`); the figures shown stay, and a query that failed or
  timed out is asked again at the next of these occasions.
- **Rows**: one per position with a quantity (symbol and trade class; a margin-buy or short-sell
  position has `融资` or `融券` after its instrument), then the positions closed today whose **Today
  unrealized**, **Today realized** or **Fees and taxes** is not zero (or not known yet), or whose
  round ended today (see **Established cost and liquidation cost** below): they stay until the server starts
  the next trading day (A-shares: just after midnight Shanghai time, read at 00:06) and their figures
  of the day go back to zero. The tab's title counts the rows listed. A symbol
  with a target but no position is listed on the [Plan](#plan) tab only. Click an instrument to fill
  its code into the new order form. Columns: the three action buttons, **Instrument** (`商品`:
  `贵州茅台 (600519)`, `融资` or `融券` after it for a margin class), **Qty** (lots for A-shares,
  negative for a short position), **Weight** (`贡献比率`), **Value** (`市值`), **Established cost**
  (`建仓成本`: the server's FIFO cost of the position left including fee and tax, also drawn on the
  chart), **Liquidation cost** (`平仓成本`), **Mark** (`标价`), `%` (the
  mark's change from the established cost, `(标价 – 建仓成本) ÷ 建仓成本`, each rounded to cents for
  A-shares, in percent with two decimals, `1.87%`; red when it is in the position's favour, above
  zero for a long position and below zero for a short one, green when against it; hover it for the
  figures, `(1710.00 – 1678.57) ÷ 1678.57 = 1.87%`), then the nine P&L columns below and a last `%`:
  **P&L to date** over the account's deposits (`至今盈亏 ÷ 初始资金`, the divisor of the summary's
  `%` and of **Max drawdown**, two decimals, coloured like the P&L; `—` without deposits above zero;
  hover it for `88,000.00 ÷ 1,200,000.00 = 7.33%`), then
  **Max drawdown** (`最大回撤`) and **Recovery factor** (`恢复因子`) of the position's round (see
  **Max drawdown and recovery factor** below). Headers are centred and numbers right-aligned. Profits are red and losses green.
  Hover a cell for details: the quantity in shares, at the open, sellable today (`可卖`) or, for a
  short position, the lots to buy back (`可买回`), and working; the server's own value and average
  price. Hover a header for its formula: **Weight** `|市值| ÷ 各持仓 |市值| 总和`, **Value**
  `数量 × 标价`, **Established cost** `FIFO 剩余持仓成本（含费税）÷ 数量`, **Liquidation cost**
  `本轮平仓成交（扣费税）÷ 平仓数量，持仓归零后重新起算`, **Mark** `最新 5 分钟 K 线收盘价；没有时为服务器标价`, the first `%` `(标价 – 建仓成本) ÷ 建仓成本`, the last `%`
  `至今盈亏 ÷ 初始资金`, **Max drawdown** `本轮盈亏自高点的最大回落 ÷ 初始资金；持仓归零后重新起算`,
  **Recovery factor** `本轮盈亏 ÷ 最大回撤金额；最大回撤为 0 时为 0.00`.
- **Established cost and liquidation cost**: a round is the position since it last left zero; once
  the position is back to zero the round ends and the next fill that opens a position starts a new
  one. **Established cost** (`建仓成本`) is the FIFO cost of the shares left, fees and taxes included,
  per share; hover it for the average price without charges and the start day of the round
  (`起算日 2026-10-30`, or `上线前持仓` for a position already held when the server started tracking
  rounds). **Liquidation cost** (`平仓成本`) is what the round's closes brought per share closed:
  their fill prices less their fees and taxes for a long position (plus them for a short one), two
  decimals for A-shares; it shows `0.00` while the round has closed nothing, and so does the
  established cost of a row without a position. Hover it for the lots
  closed, their average fill price without charges and the start day
  (`平仓 3 手 · 成交均价（不含费税） 1704.67 · 起算日 2026-10-20`). A position sold out today stays
  listed until the next trading day starts, with the liquidation cost of the round that ended in
  grey (hover: `今日结束的一轮 · 平仓 25 手`); a position that crossed zero today shows the new
  round, and its hover adds the round that ended (`今日结束的上一轮 13.80`). The established cost and
  the liquidation cost are different measures: (liquidation cost – established cost) × quantity is
  not the realized P&L. Shares the fund allocates to the account come in at their cost basis
  (`成本计价`, no fees or taxes), which is then their established cost; shares the fund recalls
  leave the oldest lots at their cost basis like a sale without charges, enter the liquidation cost,
  and their realized P&L shows in **Realized to yesterday**. A server that predates rounds shows **Liquidation cost** as `0.00` and leaves
  the start day out of the hover; everything else shows as usual.
- **P&L columns**: **Today unrealized** + **Today realized** + **Fees and taxes** = **Trading P&L**;
  **Baseline P&L** + **Trading P&L** = **Today's P&L**; **Realized to yesterday** + **Unrealized to
  yesterday** + **Today's P&L** = **P&L to date**, which is everything the position realized since
  it was opened plus its unrealized P&L at the mark. Hover a header for the formula; hover a cell for
  the same formula with the row's numbers in it, on one line, terms worth zero left out
  (`50 × (15.00 – 13.00) = 100.00`, `-72.00 + (-12.90) = -84.90`). The English interface shows the
  same formulas in words.

  | Column | Header's hover | What it is |
  |---|---|---|
  | **Unrealized to yesterday** (`至昨未实现`) | `日初持仓 × (昨收 – 日初成本)` | the server's unrealized P&L plus today's realized P&L less today's net P&L; the price leaves it as it is |
  | **Realized to yesterday** (`至昨已实现`) | `开仓以来已实现损益 (含费税)，不含今日` | what the position realized before today, fees and taxes included (the server's figure) |
  | **Baseline P&L** (`基准损益`) | `日初持仓 × (标价 – 昨收)` | what the position held at the open would have made without a trade |
  | **Today unrealized** (`今日未实现`) | `当日未配对数量 × (标价 – 未配对成交均价)` | today's fills left unmatched (all of one side) against the mark; negative shares for shares sold |
  | **Today realized** (`今日已实现`) | `当日回转数量 × (回转卖出均价 – 回转买入均价)` | today's round trips, before fees and taxes; no price moves it |
  | **Fees and taxes** (`费税`) | `– 今日手续费 – 今日税` | the day's fees and taxes, as a negative amount |
  | **Trading P&L** (`交易损益`) | `今日未实现 + 今日已实现 + 费税` | what today's trades made after the day's fees and taxes, against keeping the position of the open; zero without trades |
  | **Today's P&L** (`今日盈亏`) | `基准损益 + 交易损益` | the position's net P&L of the day |
  | **P&L to date** (`至今盈亏`) | `至昨已实现 + 至昨未实现 + 今日盈亏` | the sum of the three |

  The server matches the day's fills of each position against each other, first in, first out, in
  the order they were filled, whatever the position held at the open: a sell takes the day's oldest
  unmatched buys, a buy the oldest unmatched sells. The matched shares are the day's round trips
  (`当日回转数量`), measured by their own sell and buy prices; the rest of the day's fills is all of
  one side and stays in **Today unrealized** against the mark, also when it sold shares held at the
  open. So a day trader's day is **Today realized** + **Fees and taxes**, and once a position is sold
  out its **Baseline P&L** and **Today unrealized** move the other way with the mark while
  **Today's P&L** stays. The server also stores these figures every day. A server that predates them
  sends the positions alone: a position that clearly did not trade (the quantity of the open, no
  fees, no trading P&L) then shows zero for **Today unrealized** and **Today realized**; any other
  leaves both empty and says `尚未获取当日成交数据` (today's fills are not known yet) on hover, while
  the other columns still show. A position held at the open without a previous close shows `—` for
  **Baseline P&L** and **Today's P&L**.
- **Max drawdown and recovery factor**: the server follows each position's **P&L to date** over its
  round, from the moment the position left zero until it is back at zero, taking it at every close
  and at the round's end. Each day it also takes, before the close, the position at the day's low
  for a long position and at the day's high for a short one (with the quantity held at the close),
  which can deepen the fall but never raises the high; the day's low and high are those of its
  5-minute bars. **Max drawdown** (`最大回撤`) is the largest fall of the round's P&L from
  its high so far, the mark of now included, over the account's deposits (`初始资金`, the divisor of
  the row's `%` and of the summary's), in percent with two decimals (`0.65%`), in
  the default colour. **Recovery factor** (`恢复因子`) is the round's P&L (`本轮盈亏`: the P&L to
  date now less the one when the round started) over the max drawdown amount, two decimals
  (`-0.16`), red above zero and green below, `0.00` without a drawdown. Hover **Max drawdown** for
  the round's high and its P&L now, the start day with the max drawdown the server has counted
  (`已计入最大回撤`: the closes and each day's low or high, today's low or high so far included), and
  what it is divided by; hover **Recovery factor** for its division:

  ```text
  最大回撤  高点 5,459.10 · 当前 -1,040.90 · 回撤 6,500.00 ÷ 1,000,000.00 = 0.65%
            起算日 2026-11-19 · 已计入最大回撤 6,000.00
            分母为初始资金
  恢复因子  本轮盈亏 -1,040.90 ÷ 最大回撤 6,500.00 = -0.16
  ```

  Both move with the mark: when the price climbs back after a fall today, **Max drawdown** goes back
  down to the value the server has counted, which keeps today's low so far once the server has
  answered after it (the App asks every minute); selling part of the position leaves it as it is. A
  position sold out today shows `0.00%` and `0.00`, with the round that ended on hover
  (`今日结束的一轮 · 最大回撤 0.60% · 恢复因子 0.24`), until the next trading day starts; a position
  bought again, or turned short, the same day starts a new round from zero and keeps the round that
  ended as the last line of its hovers. A round opened today counts the whole day's low (or high),
  also one before the opening fill, so buying above the day's low so far shows that fall at once.
  A max drawdown that rounds to `0.00%` (such as the fees of a position just opened) shows a
  **Recovery factor** of `0.00` as well and says so on hover
  (`最大回撤 3.03 不足 0.01%，恢复因子记为 0.00`). A position held from before the server measured
  drawdowns shows `—` in both, with `下次收盘后开始计算` (starts at the next close) on hover, until
  its next close. Without a cash answer or deposits above zero, and for a position in another
  currency, **Max drawdown** shows `—` and **Recovery factor** comes from the amounts; a server
  that does not measure drawdowns shows `—` in both. Neither turns grey with a stale mark.

  The summary's **Max drawdown** and **Recovery factor** are the account's, of its A-share positions
  in CNY together, from its start day (its first close measured) on; unlike a position's round,
  this window never starts again, so the summary and a row bought again today differ. Its low
  point of a day is the sum of its positions at their day's low or high, a cautious figure: the
  positions need not have touched their lows at the same time. Its recovery factor takes the P&L
  since the start day (`区间盈亏`: the **P&L to date** of the account's A-share positions now less the
  one at the start day's close):

  ```text
  最大回撤  高点 5,459.10 · 当前 1,126.07 · 回撤 6,000.00 ÷ 1,000,000.00 = 0.60%
            起算日 2026-11-19 · 已计入最大回撤 6,000.00
            分母为初始资金
  恢复因子  区间盈亏 1,126.07 ÷ 最大回撤 6,000.00 = 0.19
            区间盈亏 = 至今盈亏 – 起算日 2026-11-19 的至今盈亏
  ```

  The summary shows `—` in both until the account's first close (`下次收盘后开始计算` on hover). The
  English interface words the hovers in English (`High 5,459.10 · Now -1,040.90 · …`).
- **Weight** is the position's value as a share of the value of the listed positions in its
  currency, in whole percent (`42%`), negative for a short position (`-3%`), `0%` for a position
  closed today (whose **Qty** shows `0`); with long positions only
  the column adds up to about 100%. It is empty when the listed positions are worth nothing.
- **Actions**: `计` (**Target**) opens the [target dialog](#targets), `建` (**Open**) and `平`
  (**Close**) the [order windows](#open-and-close-windows) of the row's symbol, on the side of the
  row's direction: on a long row `建` buys and `平` sells, on a short row `建` sells (adding to the
  short) and `平` buys it back. Hovering a button names its action in full (`设置或修改目标`,
  `建仓：买入，限价，当日有效`, `建仓：卖出，增加空头持仓，限价，当日有效`,
  `平仓：买入，买回空头持仓，限价，当日有效`); a disabled one says why. The **Plan** tab has the same
  buttons.

### Live prices

- **Mark** (`标价`) shows the price only: the close of the symbol's latest 5-minute bar. Hover it for
  its date and time alone, in the display time zone (`KUNLUN_GUI_TZ`), for example `2026/11/10 10:35`.
  The App subscribes to the symbols of the positions and targets besides the symbol of the order form,
  so **Value**, **Weight**, **Baseline P&L**, **Today unrealized**, **Trading P&L**, **Today's P&L**,
  **P&L to date**, **Max drawdown** and **Recovery factor** move with every bar without asking the
  server again: the server's figures are
  adjusted by the change of the price. **Unrealized to yesterday**, **Realized to yesterday**,
  **Today realized** and **Fees and taxes** do not move with the price. A price turns grey when it is stale or the connection was lost after it came.
- **Mark** is the server's mark when no bar of today has come for the symbol yet, or when the
  connection's market-data limit (20 symbols, the order form included) was reached; the hover then
  has the time of the server's mark (none when the server prices the position at the previous close).
- The target dialog and the order windows show the mark with its time (`标价 1710.00 10:35`; `·`
  after it while the bar forms, `S` for the server's mark).

## Plan

The **Plan** tab (`计划`), right of **Positions**, shows what the account plans to do (its
[targets](#targets), which never refuse an order) beside what it may do today (its
[risk control](#risk-control), which refuses orders beyond it). It lists every position held, every
symbol that has a trading target and every symbol of the account's risk plan, held or not. Its title
counts the symbols with a target or with a setting of the manager in the risk plan (`Plan (2)`);
with nothing to list it says `No plans` (`暂无计划`). It is read with the positions and has no
refresh button either.

- **At the top** the tab says why the last answer brought no data, and why risk control is not
  shown or its last query failed (see [Risk control](#risk-control)). The account's summary is on
  the [Positions](#positions) tab, the limits per currency on the [Funds](#funds) tab.
- **+ Target** (`＋目标`), right below the last row of the table (or below `No plans` when there is
  nothing to list), opens the [target dialog](#targets) for a new target. It is enabled while you are
  logged in, the server keeps targets and no target dialog is open; hover it disabled to see why.
  When the server keeps no targets, `The server does not provide targets` (`服务器未提供目标功能`)
  shows at the top.
- **Rows**: one per position with a quantity, per symbol with a target and per symbol of the risk
  plan, by value, largest first, then by symbol; symbols not held come last. Columns: the three
  action buttons (as on **Positions**; on a row without a position `建` takes the side of the
  symbol's target, else buys, and `平` is off), **Instrument** (`商品`, as on **Positions**), **Qty** (the position, empty without
  one), **Prev close** (`昨收价`, see below); then, while the server provides risk control, the
  risk columns **Inventory range** (`库存要求`) and **Current level** (`当前水平`) on a tinted
  background under the title `风控`, which covers both columns whole; then, under the title `目标`,
  **Target** (`目标方向`), **Target amount** (`目标金额`), **Traded amount** (`成交金额`), **Target
  qty** (`目标数量`), **Traded qty** (`成交数量`), **Done** (`完成率`), **Working** (`挂单率`: the
  working shares of the target's side over the target quantity) and **Covered** (`目标率`: the
  traded and the working shares of the target's side over the target quantity), each in whole
  percent with the decimals cut off (`88.89%` shows as `88%`), green
  from 95% and red below 0, `—` without a target quantity; hover them for the figures
  (`2 手 ÷ 18 手`, `(8 + 2) 手 ÷ 18 手`). Hovering the titles says
  that risk control refuses orders beyond today's limits while targets refuse nothing. A plan is for
  its target day, so the headers do not say "today". A position without a target leaves the eight target
  columns empty (the traded figures are signed by the target's side). Headers are centred and
  numbers right-aligned; the target's side and a risk column's `无` are centred.
- **Prev close** (`昨收价`) is the price the plan is worked out at: a plan is made before its day
  opens, so its target quantity does not move with the price while the day trades. It is the close
  of the trading day before the row's day (the target day of its target, else today): the previous
  close the market data gives, else the one the position service values the position with, else the
  instrument master's base price of that day (on an ex-date the reference price). Before the day's
  first bar, and for a target of the next trading day while today still trades, it is the close of
  the latest bar; with no previous close at all it is the mark. Hover it for the day and where the
  price comes from (`2026-11-26 的昨收` · `来源 行情`), or what stands in for it
  (`尚无昨收，按 2026/11/25 15:00 K 线收盘价`, `尚无昨收，按标价`). **Target qty**, the
  [quantity shortcuts](#orders), the [target dialog](#targets) and the
  [order windows](#open-and-close-windows) all work out the target quantity at this price.

### Risk control

The account service checks every order against the account's risk plan of the day: a trading limit
per currency (`额度`) and, per symbol, a lower and an upper level of the position (`库存水平`). A
manager sets them in the manager App; without a setting the limit is the whole baseline cash and the
levels are the baseline position ±50% (a symbol not held at the baseline: 0 and 0). They hold for
one risk day, which starts each morning at 08:00 Shanghai time when the baseline (cash and positions)
is taken. The App shows the plan as the server answers it and works out no limit of its own.

- **Limits per currency**, on the [Funds](#funds) tab: a table with the columns **Currency**
  (`币别`), **Limit** (`额度`), **Used** (`已用`) and **Left** (`剩余`), one row per currency, the
  currency named in words (`人民币`, `美元`), **Left** in the warning colour at zero or below. Hover
  the currency or the limit for the baseline cash, what was deducted from it (an unrealized loss of
  FX positions) or transferred since, the effective baseline, the limit as set (a percentage or an
  amount), who set it and when, the markets that use the currency, a market of it in trial (shadow)
  mode (`（外汇 试运行）`: its orders are checked and counted but never refused), and when the day's
  baseline was taken (`换日 08:00:03`).
- **Columns**: **Inventory range** shows the lower and the upper level, `3 ~ 9` (`无` for `0 ~ 0`); a side the manager
  left without a level (given as 0) shows as `≥ 3` (a lower level only), `≤ 9` (an upper level only, also an A-share
  position without a lower level) or `不限` (neither), and its hover says `不限`; **Current level**
  where the position now stands in that range, `(quantity now – lower) ÷ (upper – lower)` in whole
  percent, the quantity now being the position's own (a fill risk control did not see, such as one
  before it started, still counts; its own count is on hover as `风控记录` when it differs) (`50%`; below 0% under the lower level and above 100% over the upper, both in the warning
  colour; `无` when a side has no level or the upper level is not above the lower). A-share quantities are in lots with up
  to two decimals, FX quantities in units of the base currency with thousands separators. Hover **Inventory range** for each level in shares or units, how it was set (`-50.00%` of
  the base, or a quantity and its share of the base), its source (`默认` default, `经理人` manager)
  and time; **Current level** for the base (the position at the baseline) and when it was taken, the
  quantity now, the working orders and the figures (`(2,300 – 1,000) ÷ (3,000 – 1,000) = 65%`). A symbol of a market whose risk control
  is off shows `无` (`该市场风控未启用`), a symbol the plan has no figures for `无` as well
  (`该代码没有风控数据`); margin rows leave the columns empty.
- **Before the day's baseline** (from midnight until shortly after 08:00) the plan is the previous
  day's: every figure is grey, and hovering the currency or the limit says `待换日同步` (`Waiting for
  the day's baseline`) and the day of the figures.
- **Reading**: with the positions (login, after fills, every minute, after midnight); at once when the
  server says the plan changed (a manager changed a setting, or a new risk day started), which is not
  listed under [Notifications](#notifications); at once after an order was refused by risk control;
  and from 08:01 every 30 seconds while the plan is not yet the day's. When the server does not provide
  risk control the **Plan** and **Funds** tabs say `服务器未提供风控` (`The server does not provide
  risk control`), and the plan shows no risk columns; a query that fails says why (`风控服务暂不可用 (6000 service_not_ready)`,
  `风控查询超时`) and keeps the last plan.
- **Refused orders** name the reason with its figures, in the notification and when you hover the
  order's status, for example `超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300
  股，本单 800 股`. The codes: 5015 above the day's limit (`超过当日交易额度`), 5016 above the upper
  level (`超过库存上限`), 5017 below the lower level (`低于库存下限`), 5018 not enough sellable
  quantity (`可卖数量不足`), 5019 a market order risk control does not take (`风控不支持此市价单`);
  6000 while the day's baseline is not in place (`风控服务暂不可用（待换日同步）`), worth trying again
  shortly.

### Targets

- A target is a plan for one A-share symbol and one trading day: buy or sell for an amount (**Target**
  `目标方向`, **Target amount** `目标金额`). The server keeps it, so every App and `kunlun-cli` of the
  account sees the same target, and it ends by itself when its day is over. A target never sends,
  holds or refuses an order.
- **Target day**: a target set on a trading day before 15:00 is for that day; one set later, or on a
  weekend or holiday, is for the next trading day, and **Target** then shows `(tomorrow)` (`(明日)`)
  or the date, for example `(11-09)`. Hover **Target** for the target day, when the target was set,
  the target before the last change, and the note.
- **Target qty** is the target amount at the previous close (the **Plan** tab's **Prev close**)
  in whole lots, rounded up.
- **Traded amount** and **Traded qty** are the symbol's fills of the target day (all trade classes),
  signed by the target's side: bought minus sold for a buy target, sold minus bought for a sell
  target. They are 0 while the target day has not begun (a target set in the evening for the next
  day).
- **Done** is the traded amount divided by the target amount in whole percent, the decimals cut off
  (`45.42%` shows as `45%`, also in the target dialog); green from 95%,
  red below 0. It counts **fills only**; the order windows mark it with `*` (`45.42%*`) while orders
  of the target's side are still working. Hover it for those orders, the rate including them
  (`With working orders`, `含在途`), the gap still open after them (`Gap after working orders`,
  `差额（扣在途）`) and the working orders of the other side, which are shown but never deducted.
- **Working** (`挂单率`) is the working shares of the target's side divided by the target quantity in
  shares, and **Covered** (`目标率`) the traded shares plus those working shares divided by it: how
  much of the target the working orders take, and how much fills and working orders take together.
- **Working orders** are the open orders of the symbol in the order list (remaining quantity at their
  limit price): queued orders and orders of the account's other terminals included, and an order just
  sent from this window for up to 10 seconds until the server answers it. The App asks for the order
  list again when a target dialog or an order window opens, and every minute, so orders another
  terminal queued are counted too.
- When the server keeps no targets the **Plan** tab says `The server does not provide targets`
  (`服务器未提供目标功能`) under its summary, lists no target, and targets cannot be set.

**Target dialog.** **Target** (`计`) on a row of either tab opens it for the row's symbol (its title
is `目标 贵州茅台 (600519)`, the code alone without the instrument master's name). **+ Target** on the **Plan** tab opens it for a new target, with a **Symbol** field
(`代码`) that starts with the A-share symbol of the order form, or empty: type any six-digit A-share
symbol (the field says `须为 6 位 A 股代码` otherwise, and nothing can be saved; once it names a
listed code it shows `贵州茅台 (600519) · 上证主板` instead). Once the field names a
symbol, the title carries it and the dialog shows that symbol's target, if it has one, and its mark;
the App subscribes the symbol's market data while the dialog is open and stops when it closes,
leaving the order form's subscription as it is. The dialog has the side, the target amount
(thousands separators allowed, at most two decimals) and an optional note (at most 64 bytes). Below
them it works out, for the side being edited, the target quantity at the previous close (as on
the **Plan** tab; its hover names the price, its day and where it comes from), the estimated amount
and its share of the equity, today's traded amount and done rate, the working orders, the gap after
them, the target day, and the last change. Until a price of the symbol arrives the target quantity says
`等待标价` (`Waiting for the mark`); the target can be saved all the same, since it is an amount. It
warns, without stopping you, when a sell target has no sellable shares (`无可卖持仓`) or the amount
is above the equity. Saving sends the target and closes the dialog once the server keeps it; clearing
removes the target. If another terminal changed the target meanwhile, the dialog loads the target as
it is now and says so: decide again and save. If the position service is unavailable the target is
not saved (`目标未保存：仓位服务暂不可用`); saving again is safe. Every change is recorded on the
server with the account and the terminal that made it.

### Open and Close windows

**Open** (`建`; the window's title says `建仓`) adds to the row's position and **Close** (`平`;
`平仓`) reduces it, each as a day limit order like the new order form, on the side of the row's
direction; the title names the instrument and the side (`建仓 招商银行 (600036) 卖出`). Only one window is open at a time.

| Row | **Open** | **Close** |
|---|---|---|
| Long | buys | sells the sellable shares (T+1) |
| Short | sells, adding to the short (`增加空头持仓`) | buys it back (`买回空头持仓`) |
| No position (Plan tab only) | the side of the symbol's target (a sell opens a short, `建立空头持仓`), else buys | disabled: nothing to sell |

The side is chosen when the window opens and stays while it is open. The top shows the target with
today's progress, the working orders of both sides, and the gap after the working orders of the
window's side.

- **Price** starts at the mark; **Use mark** (`用标价`) puts it back.
- **Amount**, **Quantity** (lots) and **Percentage** are linked: the field you type in drives the
  other two, which show the order that will be sent. Five buttons set the percentage to 0, 20, 50, 80
  or 100%.
- **Percentage base**: when the symbol's target is on the window's side, the gap after the working
  orders of that side, marked `%*` when working orders were deducted. Otherwise **Close** takes what
  it may take at the window's price (the sellable shares, or the lots to buy back, so 100% closes the
  position), and **Open** has no base: `未设置买入目标` for a buy, `未设置卖出目标` for a sell. A gap
  already covered by fills and working orders disables the percentage (`已达成目标（含在途）`); amount
  and quantity still work.
- Orders go in whole lots, rounded up, so 100% can exceed the gap by less than one lot. A sell of
  **Close** never exceeds the sellable shares; when they include an odd lot, the whole of them can be
  sold (the quantity then shows a decimal, for example `1.5`). A sell of **Open** opens or adds to a
  short position, so no sellable limit applies to it.
- The line under the fields gives the order amount as a share of the gap and of the equity (`委托金额
  684,000.00 ＝ 差额 52.80%* ＝ 账户 11.42%`); a share above 100% is shown in the warning colour but
  does not stop the order.
- **T+1**: **Close** on a long row sells at most the shares held at the open minus those sold today,
  never more than the position, minus the shares of working sell orders; shares bought today cannot
  be sold. With no sellable shares **Close** is disabled; hover it to see why: `今日买入，T+1 次日可卖`
  (`Bought today: sellable from the next trading day (T+1)`) when every share left was bought today,
  otherwise `无可卖持仓`. When the server gave no target answer the
  App cannot tell what was sold today: it then allows the position minus working sells and says
  `无法确认 T+1`.
- **Buying back**: **Close** on a short row buys at most the short position minus the shares of
  working buy orders (`可买回`), in whole lots; an odd lot of the short is left and named
  (`零股 50 股无法按手买回`). No T+1 rule applies to a buy. **Close** stays enabled although nothing
  can be sold, and is disabled only when no whole lot is left to buy back: the working buys cover the
  short (`在途买单已覆盖空头持仓`) or less than a lot is left (`剩余空头不足一手，无法按手买回`).
- **Available cash**: when a buy (**Open** that buys, **Close** on a short row) costs more than the
  available cash, the window says `超过可用资金` with the available cash and, when different, the
  cash left after the buy orders the server does not know yet (queued ones and ones just sent). It is
  a warning only: the server does not check cash. Sells are not checked.
- **Risk control**: with the day's [risk plan](#risk-control) the window also warns, without stopping
  you, of a buy above what is left of the day's limit (`超过当日剩余额度（剩余 90,000.00）`) or above
  what may still be bought (`超过库存上限（可买 4 手）`), and of a sell below the lower level
  (`低于库存下限（可卖 13 手）`) or above what the market lets you sell (`可卖数量不足（可卖 8 手）`);
  in a market in trial mode it adds `风控试运行中，不会拒单`. The server decides; before the day's
  baseline nothing is checked.
- Outside trading hours (before 09:29, from 14:55, at weekends and on non-trading days) the window
  says `非交易时段：委托将进入中台收单，开盘前送出`: the order is queued and sent shortly before the
  next open (see [Orders](#orders)).
- **OK** (`确定`) sends the order and closes the window; the order is listed in the **Orders** tab at
  once and counts as working right away.

**Log out** clears both tabs.

## Funds

The **Funds** tab (`资金`), right of **Plan**, shows the account's trading limits of the day, one
row per currency (see [Risk control](#risk-control)). Above the table it says, as the **Plan** tab
does, why risk control is not shown or its last query failed; with nothing to show it says
`No trading limits` (`暂无资金额度`). It is read with the positions and has no refresh button.

## Tasks

A manager can give the account tasks (`任务`) in the manager App: one symbol, up to three goals
(a quantity, a market value, an average cost, each "at least" `≥` or "at most" `≤`) and a deadline.
The server judges every task each morning at 08:00 Shanghai time on the position at the previous
close; a task is **In progress** (`进行中`) until every goal is met (**Achieved**, `达成`) or the
deadline has passed without that (**Missed**, `未达成`). The App only shows tasks; it cannot change
them.

- **Two tabs on the left**: **Trade** (`交易`) holds the new order form and the **Replace Order** and
  **Cancel Order** panels; **Tasks** (`任务`) lists the account's tasks. Both open 440 points wide,
  the width of the task cards; drag the panel's edge to change it (it stays the same for both tabs).
  The tab bar stays in place while the panel scrolls, and switching tabs keeps what the forms hold.
- **Filling the forms from elsewhere**: a right click on the chart, an order's ClOrdID (or its
  `改`) and the **L** / **S** keys open **Trade**. A symbol clicked in a table or a task's name fill
  the form as usual but leave **Tasks** open: **Trade** shows a red dot (`交易 •`; hover:
  `下单表单的代码已更新`) until you open it.
- **The Tasks title** counts the tasks in progress (`任务 (2)`) and turns red when a task was
  assigned, changed in its goals or deadline, finished or removed, until you open the tab.
- **A card per task in progress**, the nearest deadline first: the symbol with its name
  (`贵州茅台 (600519)`; the instrument master's name when the task has none), a link that puts the
  symbol into the new order form so the chart follows it, and the status (`已修改` after the manager
  changed the goals or the deadline, until you leave the tab). Below the name the manager's note,
  then the deadline with its weekday and the calendar days left (`期限 11/20 (五) · 剩 3 天`).
- **Each goal** has a progress bar (green on light grey) over four rows, the values right-aligned
  with their percentage of the goal beside them:

  ```
  目标      市值 ≥ 2,500,000.00
  今日           543,298.00   21%
  当前           543,298.00   21%
  剩余         1,956,702.00   79%
  ```

  `今日` is what today's trades did toward the goal (the shares bought or sold since the open; for a
  market value those shares at the price now, so a move of the price alone completes nothing; for
  an average cost the change since today's 08:00 judgement); `当前` the current value; `剩余` what is
  left (green when met, red when not, `—` without a value; below 0 once the goal is passed).
  `当前` rounds its percentage down and `剩余` up, so they add up to 100% and never show more
  progress than made. An "at most" goal (`数量 ≤ 100`) reads the same way from the other side:
  holding 300 lots shows `当前 300%`, `剩余 200 · 200%`; a goal of 0 (`数量 ≤ 0`) has no
  percentages. The bar is full once the goal is met. The values are the account's own, live: the
  quantity of the position in lots, its market value at the latest 5-minute bar (as on
  [Positions](#positions)) and its average cost (the **Established cost** of **Positions**, fees
  included). When every goal is met live, the card says `已达标（待明日 08:00 确认）`: the task becomes
  **Achieved** only at the next 08:00 judgement.
- **Hover the status** for the last 08:00 judgement and the figures it used, the revision
  (`r2 · 11/12 10:05 修改（目标、期限）`), who created the task and the goals and deadline before a
  change.
- **Finished tasks** stay under `已结束（7 天内）` for seven days after they ended, one line each
  with the same link; a task the manager removed disappears.
- **Reading**: at the login, every minute and after midnight with the positions (not after fills,
  which change no task), and at once when the server says the tasks changed. When the server does
  not provide tasks the tab says `服务器未提供任务功能` (`The server does not provide tasks`); a query
  that fails says why (`任务服务暂不可用 (6003 downstream_unavailable)`, `任务查询超时`) and keeps the
  last list.
- **Notifications**: a task assigned (`新任务：贵州茅台 (600519)`) and a task that finished
  (`任务达成：贵州茅台 (600519)`, `任务未达成：贵州茅台 (600519)`) are listed under [Notifications](#notifications); other
  changes are not.
- A symbol name or a note with characters outside the built-in font shows `◻` for them.

**Log out** clears the tasks and opens **Trade** again.

## Notifications

- The **Notifications** tab lists rejected requests and orders, rejected cancels and replaces,
  what happened to queued orders, [tasks](#tasks) assigned or finished, server notices,
  [system announcements](#system-announcements) and connection problems, newest first; its
  title counts the ones not seen yet.
  It keeps the last 1,000 until you log out.
- Each row shows the time, the message, the order's ClOrdID and the order. The message says what
  happened and, after a colon, the code in brackets and what it means, for example
  `Order rejected by the order service: [5009] The market has stopped accepting orders`
  (`委托被订单服务拒绝：[5009] 该市场已暂停接受委托` in Chinese); hover it to see the server's
  original text. Hover the ClOrdID to see the order's order_id and the request number
  (`client_ref`) when they are known. The order is described like in the **Replace Order** panel
  (`Buy 600519 3 @ 1457.00 CNY`, `买入 贵州茅台 (600519) 3 @ 1457.00 CNY` with the instrument
  master's name), as the order list showed it when the notification came: the
  listed order it concerns, or the order of the request sent from this window that it answers. It
  stays the same when the order list changes later, and stays empty when no order is known.
- An order taken into the queue is not a notification: the order list shows it as **Queued** with
  when it is sent. Neither are an amendment in the queue nor a cancel in the queue: the order list
  shows the new price and quantity, or the order as cancelled. A queued order shows
  `Queued order expired: Not sent within its trading session`
  (`中台委托已失效：未能在交易时段内送出`) when the session ended before the order could be sent;
  and `Not sent at the open: [5010] Rejected by risk control` (`开盘送出失败：[5010] 风控拒绝`)
  when it was rejected as it was sent, unlike `委托被订单服务拒绝`, a rejection by the order service
  after it arrived there. An order not taken outside trading hours shows why, for example
  `Order rejected: [5009] Outside trading hours only day limit orders are accepted`
  (`委托被拒绝：[5009] 非交易时段只接受当日有效的限价委托`). An order refused by
  [risk control](#risk-control) names the figures, for example
  `委托被拒绝：[5016] 超过库存上限（600519）：上限 3,000 股，目前 2,300 股，在途买入 300 股，本单 800 股`.
  The server's signals that the risk plan or the tasks changed are not listed.
- **Copy all** copies the whole table to the clipboard as CSV (comma-separated values) for a
  spreadsheet or a message: a header with the column names in the interface language, then the
  rows as shown, with two more columns at the end, the code with its name (`5009 market_halted`)
  and the server's original text; the columns hidden in **Settings** (see [Columns](#columns)) are
  copied too. A note next to the button confirms how many rows were copied.

## System announcements

The operators send system announcements (`系统公告`) to every App, for example before a
maintenance: `系统维护升级中，预计 5 分钟后恢复。`.

- Each announcement is listed under [Notifications](#notifications) with its whole text, for
  example `【公告】系统维护升级中，预计 5 分钟后恢复。` (`[Announcement] …` in English), long texts
  wrapped. It is shown in the interface language, or in the other language when the operators wrote
  only one. Hover it to see its code, category and severity (`A1001 维护 / 注意`) and when it is
  expected to end. An announcement that ends early is listed again as ended
  (`【公告】已结束：…`). The same announcement sent again, for example after a reconnect, is not
  listed twice.
- An announcement of severity warning or above also shows as a banner under the status bar,
  critical ones first in red: its text, when it is expected to end (`预计 16:25 结束`) and **×**,
  which closes the banner until the App is closed. A banner of an announcement that lasts a while
  goes away by itself when it ends; one sent only to those online at that moment has no end and
  stays until you close it (or log out). At most two banners show; the others are counted
  (`另有 1 则`), and a click on the count opens the notifications tab. Announcements of severity
  info are listed only.
- While the App is not logged in (reconnecting, logged out, logging in) and a lasting maintenance
  announcement is in effect, the status bar says **Under maintenance** (`系统维护中`) next to the
  connection state; hover it for the announcement. The login screen shows the latest maintenance
  announcement (`最近的维护公告：…`) with when it is expected to end, so a login that fails during
  the maintenance tells why. Both go away once the announcement ends, or when the next login
  learns that it ended.
- Announcements live in memory only: logging out clears them with the notifications (the next
  login lists the ones still in effect again), except the latest maintenance announcement for the
  login screen. Banners closed stay closed until the App is closed.

## Prices and chart

- When the new order form holds a six-digit A-share symbol (for example `600519`; one the
  [instrument master](#instrument-master) lists, once it is held) and you stop typing for a moment,
  the App subscribes to that symbol's market data; changing to another symbol unsubscribes the
  previous one. Clearing the field, typing part of a code, searching a name or typing an FX pair
  keeps the last symbol: the chart and its title stay until another symbol settles. Logging out
  forgets it.
- The new order form shows no price line: the latest price and its change against the previous
  close are in the chart's top-right corner, and a right click on the chart puts a price into the
  form.
- The tabs at the bottom (orders, positions, plan, notifications, system) are 250 points tall at
  start; drag their top edge up or down to make them taller or lower (the cursor changes over it).
  They stay at least 100 points tall and leave the chart at least 160; the height lasts until the
  App closes.
- The chart above the tabs follows the same symbol. It shows the last trading days side by side
  as 5-minute candles (red when the bar closed at or above its open, green below; the bar that is
  still forming is not drawn until it closes, while the top-right corner already shows its latest
  price), 5 days across the chart unless configured, the previous close
  as a dashed line across the last day, and the last price with its change in the top-right
  corner. The time axis covers only 09:30–11:30 and 13:00–15:00 of each day: the lunch break,
  nights, weekends and holidays are skipped, and a thin line separates two days, labelled with
  their date and weekday, such as `10/28 (Wed)` (`10/28 (三)` in Chinese); the hover line writes
  dates the same way (`10/29 10:50`). When the days get narrow, only every few days are labelled
  (the newest always), and the lines are drawn at the labelled days only. The price range follows
  the candles on the chart. The title names the symbol, the first and the last day on the chart
  with their weekdays and the bar period (`紫金矿业 (601899) 2026/11/9 (一) ~ 2026/11/16 (一) · 5 分`;
  one day alone when the chart shows one, `2026/11/16 (一)`). In English the period is named as
  trading platforms name it: `M5` here (`M1`, `M15`, `M30`, `H1`, `H4`, `H8`, `D1`, `W1`, `MN1` for
  other periods; `1 分` … `1 小时` … `日线`, `周线`, `月线` in Chinese). The title adds "Days loaded 2/5" when the
  server has bars for fewer of the days on the chart. The chart shows
  up to the day of the latest price: before the open and on days without trading that is the
  previous trading day. Two more trading days are loaded in front of the earliest one shown (more
  for a long volume average) and not drawn, so the indicators below are complete from the first
  bar.
- The chart keeps room for 12 bars (an hour of trading) right of the newest bar, so the latest
  candles never touch the right edge and the order labels have their place: during the session
  the chart ends an hour after the newest bar instead of at 15:00, and after the close it reaches
  an hour beyond 15:00 (`KUNLUN_GUI_CHART_PAD_BARS` sets the number of bars). The number of days
  counts back from there, so five days during the session reach into a sixth.
- **Moving through time**: drag with the left mouse button (to the right for earlier bars), or
  swipe sideways on a touchpad (Shift with the mouse wheel does the same). Turn the mouse wheel
  over the chart to zoom around the pointer (around the right edge while **Stick right** is
  ticked): up shows fewer days, down more, from about an hour of trading to 250 days (a touchpad
  pinch and Ctrl with the wheel zoom too). With the mouse over the chart the Left arrow key adds a
  day (earlier history) and the Right arrow key removes one, repeating while held, the right edge
  kept. Double-click the chart to go back to the number of days at start, ending at the newest
  bar. The number of days is not shown; the title names the first and the last day.
- **Moving the prices up and down**: the same drag also moves the chart up and down with the mouse
  (dragging down shows higher prices, up lower ones), as far as the middle of the candles' price
  range stays on the chart; a diagonal drag moves both ways at once. Double-click the chart to put
  the prices back in the middle (the price zoom stays); with **Stick right** ticked they go back on
  their own only after a larger move through time (see below).
- **Zooming the prices**: drag the price axis right of the chart up or down (the pointer turns into
  a vertical arrow over it) to see fewer or more prices around the middle of the chart, the days
  across it kept. Started in the upper half of the axis, dragging up shows fewer prices (zoom in)
  and dragging down more (zoom out); started in the lower half, the other way round. Every 100
  pixels halve or double the prices shown, from a tenth to ten times the range the bars fill. The
  prices keep following the bars as you move through time; double-click the price axis to fit them
  to the bars again, also undoing a move up or down (another symbol starts fitted too).
- **Stick right** in the header (ticked at start unless `KUNLUN_GUI_CHART_STICK_RIGHT=0`): while it
  is ticked, a chart moved away from the newest bar goes back to it, keeping the number of days,
  once it has not been moved for 3 seconds (not while the mouse button holds it). Ticking it moves
  the chart back at once. Prices moved up or down go back to the middle with it only when the
  chart was more than 5% of its width back in time; a drag meant up or down (sideways by no more
  than that) keeps them where you put them, and the price zoom always stays. While it is ticked,
  the mouse wheel and a
  pinch zoom with the chart's
  right edge kept, so the newest bar stays in view and only the left edge moves. Unticked, the
  chart stays where you move it, the wheel zooms around the pointer, and the next trading day
  keeps it on the same dates.
- The chart loads the days it shows and a few more (a fifth more, at least two), so small moves
  load nothing. Moving or zooming further back loads more once you stop for a moment; until then
  the days not loaded yet are a grey area on the left that says "Loading…". When the server
  answers with fewer days than asked for, the chart shows them, and what it does next depends on
  whether this symbol's history already came in full:
  - **Not yet** (right after a symbol's first subscription, while the server may still be filling
    its history, or for a symbol with only a few days of history): it keeps trying the same way as
    when a load fails (1 second, then 1.3 times as long each time, at most
    `KUNLUN_GUI_BARS_RETRY_S` seconds), so a chart that first shows only today fills in once the
    history is there. Meanwhile the chart says "Trying to load price data… retrying in N s" and the
    grey area says "Loading…". Only when a wait of the longest interval (60 seconds by default)
    brought no new day does the area say "No earlier data" and the chart stop asking.
  - **Already** (zoomed out further than the server keeps, about 32 trading days): the grey area
    says "No earlier data" at once, and the chart checks once more, quietly, after the longest
    interval in case the history was still growing.

  Another symbol starts over. Showing fewer days keeps what is loaded.
- **Volume profile**: the bars are cut into segments at swing points (a bar whose high is above,
  or whose low is below, those of the 20 bars on each side). Each segment shows how its volume
  spread over its price range as horizontal bars growing from its left end (the longest 30 % of
  the segment's width), its point of control (the price row with the most volume) as a magenta line,
  and its value area (the rows around it that hold 68 % of the volume) in yellow between two blue
  lines. A swing point is known only 20 bars after it, so the bars since the last one form a
  developing segment that can still change, drawn paler with dashed lines and without a background
  while the trading day is open. Once the day's last bar (15:00) is complete, the day has closed and
  this segment is drawn like the others, also overnight, at the weekend and on holidays, until the
  next trading day's first bar comes; hovering it still says "Developing". A segment that starts
  before the first shown day starts at the chart's left edge, marked with a short dashed line. Swing
  highs and lows are marked with small triangles. Until the bars have a swing point, the chart says
  so in its top-left corner.
- **Open orders** of the chart's symbol are thin solid lines across the whole chart at their
  limit prices, red for buys and blue for sells, labelled at the right end with the open quantity
  in lots and the price, such as `3@1455.00`. Orders of one side at one price share a line, their
  quantities added up; orders waiting to be sent at the open have lines too. A price above or
  below the chart's price range has no line: its label sits at the right of the top or bottom edge
  with a triangle pointing towards it. The lines follow the order list, so they go when an order is
  filled or cancelled, and switching to another symbol shows that symbol's orders (back to the
  first symbol, its lines are back).
- **Average cost (EC, established cost)**: when you hold the chart's symbol (a position listed on
  the Positions tab), an orange line, thicker than the order lines, runs across the chart at the
  position's average cost (the tab's **Established cost**, fees included), labelled in the middle of the
  chart with `EC`, the quantity in lots and the price as the tab shows them (`EC 6@1438.74`, or
  `EC -3@42.51` for a short position), just below the line for a long position and just above it
  for a short one. A cost outside the price range has its label at the top or bottom edge with a
  triangle, as order lines do, and the line follows each refresh of the positions until the
  position is closed.
- **EC target (ECT)**: while the chart's symbol has open orders (queued ones included), a yellow
  dashed line as thick as the EC line shows the average cost the position would have once they all
  filled at their limit prices, labelled the same way in the middle (`ECT 28@35.93`; moved beside
  the EC label when they would overlap). Orders on the side of the position add their quantity at
  their price (16 lots at 36.63 and 12 more bid at 35.00 make `ECT 28@35.93`); orders of the other
  side reduce the position at its average cost, which they do not change; orders that take the
  position across zero give the new position the average price of the orders of its side. Orders
  count without fees. Without open orders, or when they would close the position, there is no ECT;
  without a position it shows where the orders alone would put the cost. Every new order, fill,
  cancel and refresh of the positions moves it at once (after a fill, until the positions refresh a
  second or two later, the filled part may be missing from it).
- **1 day EC (1dEC)**: when today's fills added to the position you hold in the chart's symbol, a
  thin orange line (half as thick as EC, as thin as an order line) runs across the chart at their
  average cost, labelled like EC in an orange box (`1dEC 10@1705.00`, moved beside the EC and ECT
  labels when it would cover them). It is EC as if the position had been built today alone: today's
  fills on the side of the position (buys for a long position, sells for a short one) at their
  average price with their share of the day's charges (the day's fee shared between buys and sells
  by amount, the stamp duty on the sells). Under first in, first out these are the newest shares of
  the position, and an A-share bought today cannot be sold before tomorrow, so they are all still
  held. Its quantity is that of those fills, at most the position's (1,000 shares bought at 1,705.00
  on top of 2,000 held show `1dEC 10@1705.00`). It follows each refresh of the positions; after the
  close it stays through the server's new trading day (just after midnight) until **08:00 Shanghai
  time** the next morning, then goes until the new day's fills make another (a Friday's 1dEC goes at
  08:00 on Saturday). Without today's fills on that side, without a position, or from a server that
  does not send the day's fills matched, there is none. It is kept in the app's memory, so
  restarting the app or logging out before 08:00 drops the previous day's line.
- **Fills**: every fill of your account in the chart's symbol is an arrow on the bar its time falls
  in, its tip just off the fill price: a **red arrow pointing up just below the price** for a buy,
  a **blue arrow pointing down just above it** for a sell, framed in the chart's background so that
  it stands out on a candle. Each fill is its own arrow (an order filled in three parts has three);
  buys and sells are not paired up. A fill appears as its report arrives, on the bar still forming
  too; a fill of the opening call auction (09:25) sits on the first bar (09:35), one after the close
  on the 15:00 bar. The earlier fills come from the server's fill history, as far back as the chart
  has bars: zoom out or drag back to earlier days and their arrows appear once those days' bars are
  loaded (the history is read once per symbol and stretch of days). Logging out clears them. Against
  a server without the fill history, the chart shows the fills of today's reports only.
- **Volume tone** (always drawn unless `KUNLUN_GUI_VOL_TONE=0`): a completed bar whose volume is
  more than 1.618 times the average of the last 89 bars is drawn in a brighter red or green, one
  with less than 0.618 times the average in a pale tint of its colour; the bar still forming is
  never toned.
- Over the chart the pointer is a crosshair: a horizontal line follows the pointer with its price
  (two decimals) on the price axis, and a vertical line snaps to the nearest bar with its date and
  time (`10/29 10:50`) on the time axis. A right click puts the crosshair's price, rounded to
  0.01, into the new order form's price field; a double right click puts it into the **Replace
  Order** panel as its new price (switching the panel to **Change price**) and leaves the new order
  form's price as it was. The panel's order ID is not touched, so the price and the order can be
  picked in either order. Either click opens the **Trade** tab.
- Hover a bar to see its time, prices and volume (in lots), its volume against the average with
  the tone, and its segment: first and last bar, number of bars, point of control, value area and
  volume. The header's **Volume profile** checkbox switches the profile on and off.
- **Parameters** (`参数`), right of the **Volume profile** checkbox, opens a small window,
  **Indicator parameters** (`指标参数`), with the profile's parameters, each with a hint on its name:
  **Pivot - left length** and **Pivot - right length** (`枢纽点 - 左侧长度`, `枢纽点 - 右侧长度`: bars
  before and after a swing point it must stand out from, 2 to 50 each; more bars on the right
  confirm a swing point later), **Volume profile - rows** (`成交量分布 - 长度`: rows of a segment, 10
  to 100), **Volume profile - value area width** (`成交量分布 - 价值区宽度`: share of a segment's
  volume, 1 to 100 %) and **Volume profile - POC width share** (`成交量分布 - POC 占宽比例`: length
  of a segment's longest volume bar in percent of its width, 10 to 100). Type a number or drag it
  sideways; the chart redraws at once.
  **Reset** goes back to the values of the settings (`KUNLUN_GUI_VP_*` below; `KUNLUN_GUI_VP_PIVOT`
  sets both sides). A click outside the window, the button again or Escape closes it.
- These choices (the checkboxes and the parameters) last until the App closes and are not saved.
- The chart loads the days' bars when the symbol changes and after a reconnect, and the pushed
  prices update its last bar. When the bars cannot be loaded, the chart says "Trying to load price
  data… retrying in 3 s" (`尝试加载价格数据中… 3 秒后重试` in Chinese) with the seconds until it
  tries again; the System tab's log names the reason. It tries again after 1 second, then waits 1.3
  times as long after each further failure (1, 1.3, 1.69, 2.2 … seconds) up to
  `KUNLUN_GUI_BARS_RETRY_S` seconds (60 by default), and from then on that long, until a load
  succeeds; a success, another symbol or the next trading day start again from 1 second.
  Meanwhile it still adds the bars pushed from then on. A
  successful load is merged with the bars pushed in the meantime (one bar per time; values pushed
  while it ran win). When a pushed bar shows that bars of the last day are missing before it, the
  chart loads the days again, at most once per interval.
- **Bar cache**: the bars of closed days (from 15:30 Shanghai time on) that the chart has loaded
  stay in memory while you are logged in, for up to 100 symbols (`KUNLUN_GUI_BAR_CACHE_SYMBOLS`).
  Switching back to a symbol, a reconnect, a retry or zooming out then reads only the days not kept,
  usually just the current day, and a chart whose days are all kept (before the open, at the
  weekend) appears at once without asking the server. Only a load the chart took as complete is
  kept; logging out keeps the cache for the next login to the same server, and a login to another
  server starts without it.
- After a reconnect the subscription is restored automatically.

## Columns

Each tab with a table, **Orders**, **Positions**, **Plan**, **Funds** and **Notifications**, has a
**Settings** button (`设置`) at its top: on **Orders** before the filters, on **Notifications** before
**Copy all**, on the others on a row of its own; on all but **Notifications** the **Export** button
follows it (see [Export](#export)). It opens a menu with a tick box per column, named
by its header. Untick a column to hide it, tick it to show it again; **Show all** (`全部显示`) shows
every column of that table again and is greyed out while they all show. The menu stays open while
you tick boxes; click outside it or press Escape to close it.

- The **Positions** menu has two lists side by side: **Summary** (`汇总`), the figures above the
  table, and **Table** (`表格`). With every figure of the summary hidden, the tab shows no summary.
- The instrument (`商品`) of the orders, positions and plan, the currency (`币别`) of the funds and
  the message (`消息`) of the notifications always show: their boxes are ticked and greyed out
  (`固定显示` on hover).
- The **Plan** menu lists the risk columns also while the server provides no risk control
  (`服务器提供风控时显示` on hover); they show when it does. The titles `风控` and `目标` stand over
  the first column shown of their group, and neither is drawn while no risk column shows.
- On **Orders** the keyword finds words in the columns shown only. **Copy all** on
  **Notifications** still copies every column.
- The choice takes effect at once and belongs to the account logged in: the App keeps it on this
  computer, in `cache/columns.json` next to the App, and the next login of that account, also
  after the App was closed and started again, shows the same columns (the button's hover says so:
  `按账号保存在本机`). Another account logged in on the same computer has its own choice; an
  account that never ticked a box off shows every column. Logged out, nothing is hidden.
- The choice does not change with the language, and an update leaves `cache/` as it is. To show
  every column of every account again, close the App and delete `cache/columns.json`. When the
  file cannot be written, the columns stay as ticked until the logout and the System tab's log
  says why.
- The **System** tab has no columns and no such button.

## Export

**Orders**, **Positions**, **Plan** and **Funds** have an **Export** button (`导出`) right of
**Settings**. It turns the tab's table into a picture, as the tab shows it, that you can paste into
a chat or keep as a file:

```text
PNG   复制  保存
PDF         保存
打开保存目录
```

- **PNG → Copy** (`复制`) puts the picture on the clipboard: paste it anywhere with Ctrl+V.
- **PNG → Save** and **PDF → Save** (`保存`) write the file into `exports/` next to the App, named
  after the tab, the account and the time, for example
  `positions_A0010000001_20261127_101530.pdf` (`orders`, `positions`, `plan`, `funds`); a second
  export within the same second gets `_2`, and no file is ever overwritten. **Open the save folder**
  (`打开保存目录`) opens `exports/`.
- What is exported is what the tab shows: the columns ticked in **Settings**, without the `计 建 平`
  and `删 改` buttons; on **Orders** only the orders the filters and `已结束` let through, with the
  filters named under the title (`筛选：卖出 · 关键字：茅台`); on **Positions** the summary over the
  table; on **Plan** the titles `风控` and `目标` and the risk columns on their pale red background.
  Red and green figures, sides and statuses keep their colours. Hovers are not exported.
- At the top: the tab's name, then the account and the time (`账号 A0010000001 · 2026-11-27 10:15:30`),
  then what the tab says above its table, such as `持仓查询超时` or `服务器未提供风控`. A tab with
  nothing to list exports its empty text (`暂无持仓`).
- The picture is in the App's colours at the time you export: with the dark look, the App's dark
  background, its grey text, the title and headers in its white bold text and every second row a
  little lighter, as in the tab; with the light look, the light ones. Red and green figures, sides,
  statuses and the plan's red tint are the tab's own. It is drawn with the App's own fonts, so
  Chinese names show on any computer.
- The PDF is A4 landscape, each page filled with the same background: a table wider than the page
  is made smaller to fit its width, rows that do not fit go on to the next page under the headers
  again, and the pages are numbered (`1 / 2`). Each page is a picture, so its text cannot be
  selected or searched.
- A very long table (tens of thousands of rows) may be too large for one PNG
  (`导出失败：表格过大，无法存为一张图片，请改存 PDF`); save it as a PDF instead.
- The button is greyed out while an export is being made. For a few seconds a note right of it says
  what became of it: `已复制到剪贴板`, `已保存 <file>` (hover it for the whole path) or
  `导出失败：…`. After `已保存 <file>` comes **Open folder** (`打开目录`), a blue link like the
  symbols in the tables, which opens `exports/`; it goes with the note after 10 seconds, but not
  while the pointer is on it.

## Language and About

**Settings** (`设置` in Chinese) at the right end of the status bar opens a menu:

- **Language** lists `简体中文` and `English`, each written in its own language, with the current one
  selected. Picking one switches the interface at once and keeps it for the next start (see
  `KUNLUN_GUI_LANG` below).
- **About…** shows the App's name and logo above two tables, then **Check for updates** (see
  [Updates](#updates)) and, at the bottom, the disclaimer. Every value in the tables can be selected
  and copied; quote the version and build rows when you report a problem.

  The first table is about the App:

  | Row (`中文`)                          | Value                                                                  |
  | ------------------------------------- | ---------------------------------------------------------------------- |
  | Version (`版本`)                      | e.g. `v0.2.1`                                                          |
  | Build (`构建`)                        | commit, build date and platform, e.g. `fd4a5fc, 2026-12-04, x86_64-pc-windows-msvc` |
  | Author (`作者`)                       | `Ricky Wang`                                                           |
  | Twitter                               | `@fatfingererr`                                                        |
  | Issues (`问题反馈`)                   | `https://github.com/fatfingererr/kunlun/issues`                        |
  | Copyright (`版权`)                    | `(c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors`           |
  | License (`许可证`)                    | MIT License                                                            |
  | Embedded fonts (`内嵌字体`)           | SIL Open Font License 1.1                                              |
  | Third-party licenses (`第三方许可证`) | `licenses/THIRD_PARTY_LICENSES.html`                                   |

  The second shows, read only, the connection settings in use:

  | Row (`中文`)                          | Value                                                                  |
  | ------------------------------------- | ---------------------------------------------------------------------- |
  | Server (`服务器`)                     | the server address, e.g. `100.64.0.7:8888`                             |
  | Cert file (`凭证证书`)                | the CA certificate file, e.g. `…\certs\ca.pem`                         |
  | Cert name (`凭证名称`)                | its name, e.g. `CN=kunlun gateway CA 2027-06-30`                       |
  | Cert expires (`凭证到期`)             | when it ends, e.g. `2027/06/30 23:59`                                  |
  | Connection settings (`连接设置`)      | the `connection.env` they come from                                    |

  The three Cert rows are there while the certificate can be used; a missing or unusable certificate,
  or settings that cannot be used, are explained below the table instead.

  The disclaimer (`免责声明`) says that the App is for learning, research and simulation, is not
  investment advice, is provided as is under the MIT License, must not be used for other people's
  money or a regulated business, and is not affiliated with any exchange, data provider or financial
  institution, including Bank of Kunlun.

## Updates

The App updates itself on Windows and macOS: **Settings** > **About…** > **Check for updates**
(`设置` ▸ `关于…` ▸ `检查更新` in Chinese).

On Linux there is no online update: download the new package, unpack it into a new folder and copy
`connection.env`, `certs/`, `.env` and `cache/` from the old one.

1. **Check for updates** asks the server whether a newer version exists. It uses its own connection
   to the server and CA certificate of `connection.env` (while logged in, those of the session); no
   login is needed, and a trading session is not disturbed. The window then says
   "You have the latest version" (`已是最新版本`), or "Version 0.0.2 is available" (`有新版本 0.0.2`)
   with what is new in it and the download size.
2. **Download** (`下载`) fetches the new version's files into `.update/` next to the executable and
   checks each one against its size and SHA-256, and the whole release against the signature keys
   built into the App. You can keep trading meanwhile; **Cancel** stops. A lost connection is tried
   again a few times by itself, and a download that still stops continues where it stopped the next
   time you press **Download**. A file that fails its check twice, or a release that is not signed
   by a trusted key, is deleted and never installed.
3. When the download is ready, pick **Restart and install** (`立即重启并安装`) or **Install at next
   start** (`下次启动时安装`).
   - **Restart and install** first shows how many open orders you have. Orders stay on the server
     and are not cancelled when the App closes, but no order can be sent or cancelled until you log
     in again after the restart; during the A-share trading hours the App says so. Then the App
     closes, the new version replaces the App's files and starts by itself, and a notification says
     "Updated from 0.0.1 to 0.0.2" (`已从 0.0.1 更新到 0.0.2`). Log in again.
   - **Install at next start** installs the next time you start the App, before you log in: the
     App asks "Install version 0.0.2?" (`安装 0.0.2？`) and restarts once to do it.

What an update changes and what it leaves alone:

- It replaces only the files of the App package (the executables, `connection.env`, `README.md`,
  `LICENSE`, `NOTICE`, `.env.example`, `docs/`, `licenses/`, `certs/README.md`, `SHA256SUMS`,
  `update-manifest.json` and its signature). A package file the new version no longer has is moved
  into the backup.
- `connection.env` is replaced as a whole by every update, like the executables: this is how your
  operator moves the App to another server address or CA location. Changes made to it by hand are
  lost at the next update.
- `.env` is merged, never replaced: every line you have stays exactly as it is, comments and order
  included. Settings that are new in this version are added at the end, under a comment that names
  the update, with an empty value, which means the default; set them there when you need them. The
  file is copied into the backup first.
- The CA certificate (`certs/ca.pem`, or `ca.pem` next to the executable in an older installation),
  any other certificate in `certs/` (`*.pem`), `logs/` and any file of your own in the folder are
  never touched. An update never brings a CA certificate: a new one comes from your operator.
- `.update/` holds the update's own files: `staging-<version>/` (the download), `backup-<version>/`
  (the files the last update replaced; one generation is kept, until the next update succeeded),
  `helper-<version>/` (the new executable, run from there to install), `state.json` (how far an
  update got) and `app.lock` (held by the running App). Leave it alone while an update runs; with
  the App closed it can be deleted, which only drops the backup and a download not installed yet.
- If the new version does not start, or has not finished starting within 30 seconds, the old files
  are put back and the old version starts again with a notification such as "The update to 0.0.2
  failed and 0.0.1 was restored: …" (`更新到 0.0.2 失败，已恢复 0.0.1：…`). An installation cut short,
  for example by a power failure, is completed or undone at the next start. The installation writes
  its own log file into `logs/`.

Things to know:

- The folder must be writable by you, so do not keep the App in `C:\Program Files` or another
  protected folder; use a folder such as `C:\kunlun` on a local disk. Otherwise the App says "Move the
  program folder to a writable location, then update by hand" (`请将程序目录移到可写入的位置后手动更新`).
- Only one App may run from a folder. A second copy started from the same folder offers no updates
  and says "Another instance of the program is running" (`另一个程序实例正在运行`).
- While you are not logged in, **Check for updates** first checks the CA certificate, like **Log in**;
  without a usable one, or with connection settings that cannot be used, it connects nowhere and says
  why ("the CA certificate cannot be used; contact your operator", `CA 证书无法使用，请联系管理员`).
- When the server's certificate cannot be verified, **Check for updates** and **Log in** pause for
  20 seconds, counting down on the buttons.
- By default the App checks once at start, in the background before you log in, and marks
  **Settings** with a dot when a newer version exists; it never downloads or installs on its own.
  With `KUNLUN_GUI_UPDATE_CHECK=0` in `.env` it checks only when you press **Check for updates**. The
  check at start is skipped while the connection settings or the CA certificate cannot be used.
- Windows: files the App downloads itself carry no "downloaded from the Internet" mark, so an
  updated App starts without the SmartScreen prompt of the first installation (Microsoft Defender
  still scans it).
- macOS: the new version is started by the update itself, so it runs without a Terminal window; the
  Terminal window of the old version stays behind, saying that its process has completed, and can be
  closed.
- Linux: the App does not update itself; install a new package by hand.
- To install by hand, extract the new package into a new folder and copy `.env` and the CA
  certificate (`certs/ca.pem`, or `ca.pem` of an older installation, which goes into `certs/`) over
  from the old folder; keep the new package's `connection.env`.

## Settings (`.env`)

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_ACCOUNT` | Account shown in the login panel: 4-character fund code followed by the 7-digit account number; **Remember account and password** saves it here | none |
| `KUNLUN_PASSWORD` | Password filled into the login panel, in plain text; wrap it in double quotes, writing `\"`, `\\` and `\$` for `"`, `\` and `$`; **Remember account and password** saves it here and clears it again (see [Start](#start)) | none |
| `KUNLUN_GUI_LANG` | Interface language: `en` or `zh-CN` (Simplified Chinese); **Settings** > **Language** in the top-right corner switches it and saves the choice here | `en` |
| `KUNLUN_GUI_TZ` | Time zone for displayed times, IANA name such as `Asia/Shanghai` or `UTC` | `Asia/Shanghai` |
| `KUNLUN_GUI_BAR_CACHE_SYMBOLS` | Symbols whose bars of closed days the chart keeps in memory while logged in, so that switching back to a symbol reads only the days not kept (usually the current day); 0 keeps none; 0 to 1000 | `100` |
| `KUNLUN_GUI_BARS_RETRY_S` | Longest time in seconds between two tries to load the chart's bars while they cannot be loaded (the tries start 1 second apart and each wait is 1.3 times the last), and the least time between two reloads for missing bars; 1 to 3600 | `60` |
| `KUNLUN_GUI_CHART_DAYS` | Trading days across the chart at start and after a double click on it; 1 to 250 | `5` |
| `KUNLUN_GUI_CHART_PAD_BARS` | Bars of room the chart keeps right of the newest bar (5 minutes each); 0 to 100 | `12` |
| `KUNLUN_GUI_CHART_STICK_RIGHT` | `1` starts the chart with **Stick right** ticked (a chart moved away from the newest bar goes back to it after 3 seconds), `0` unticked | `1` |
| `KUNLUN_GUI_VP` | `1` draws the volume profile at start, `0` does not | `1` |
| `KUNLUN_GUI_VP_PIVOT` | Bars on each side of a swing point (a swing point is known that many bars after it); 2 to 50 | `20` |
| `KUNLUN_GUI_VP_ROWS` | Price rows of a segment (a narrow segment gets one row per 0.01 instead); 10 to 100 | `25` |
| `KUNLUN_GUI_VP_VA` | Share of a segment's volume in its value area, in percent; 1 to 100 | `68` |
| `KUNLUN_GUI_VP_WIDTH` | Length of a segment's longest volume bar, in percent of the segment's width (at least 12 pixels); 10 to 100 | `30` |
| `KUNLUN_GUI_VOL_TONE` | `1` colours the candles by their volume tone, `0` does not (the chart has no switch for it) | `1` |
| `KUNLUN_GUI_VOL_MA` | Bars in the volume average of the tone; 2 to 500 (more than 97 loads more days in front of the shown ones) | `89` |
| `KUNLUN_GUI_VOL_HEAVY` | A bar is heavy above this multiple of the average; 1.0 to 10.0 | `1.618` |
| `KUNLUN_GUI_VOL_LIGHT` | A bar is light below this multiple of the average; 0.1 to 1.0 | `0.618` |
| `KUNLUN_GUI_UPDATE_CHECK` | `1` checks once at start, in the background before logging in, whether the server offers a newer version, and marks **Settings** with a dot when it does; `0` checks only when **Check for updates** is pressed (see [Updates](#updates)) | ``1` |

- The App looks for the file in this order: `--env-file <path>` on the command line, the
  `KUNLUN_ENV_FILE` environment variable, `.env` next to the executable, `.env` in the current folder.
  Environment variables with the same names take precedence over the file.
- One `KEY=value` per line; lines starting with `#` are comments; an empty value means the default.
- A chart value that is not a number inside its range, or not `0` or `1`, is not used: the App
  takes the default and writes a warning to the System tab's log.
- `KUNLUN_GATEWAY_ADDR`, `KUNLUN_GATEWAY_BACKUP_PORTS` and `KUNLUN_TLS_CA`, which an `.env` of an
  older package may hold, are not read from `.env` any more: the App ignores them and writes a
  warning for each to the log. The connection comes from `connection.env` (see below). The same goes
  for `KUNLUN_ALLOW_INSECURE_DEV`: the server certificate is always verified.
- The App writes `.env` in two cases only, and only the `.env` next to the executable:
  - One key, `KUNLUN_GUI_LANG`, when you pick a language in **Settings** > **Language**: it changes
    that line (adding it when it is missing) and keeps the rest of the file as it is. When there is
    no `.env` at all, it creates one next to the executable that holds a two-line comment and only
    this setting. A `.env` given
    with `--env-file` or `KUNLUN_ENV_FILE`, or found in the current folder, is not written: the
    language then changes until the App closes. When the file cannot be written, for example while
    another program holds it open, the language still changes and the System tab's log says why.
  - An update merges it: your lines stay as they are and the settings new in that version are added
    at the end with empty values (see [Updates](#updates)).

  Apart from `.env`, the App writes only its log files (`logs/`), the screenshots you save
  (`screenshots/`), the tables you export (`exports/`, see [Export](#export)), the columns each
  account hides (`cache/columns.json`, see
  [Columns](#columns)), the codes, names and industries of the last instrument master read
  (`cache/instruments.json`, see [Instrument master](#instrument-master)) and the update's folder
  `.update/`.
- The account and password typed in the login panel are not saved; edit `.env` with any text editor
  and restart the App to change the defaults.
- A password from `.env` returns to the login panel after a failed login and after logging out, so
  the next login needs no typing.
- To create the file yourself, copy `.env.example` to `.env` and fill in the values you want.

## Connection settings (`connection.env`)

`connection.env` next to the executable tells the App where the server is and where the CA
certificate it verifies the server with is. It belongs to the App: the package brings it and every
update replaces it, so do not edit it; when your operator moves the server, an update brings the new
address. It uses the same syntax as `.env`:

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_GATEWAY_ADDR` | Gateway address, `host:port`; the host is the name the gateway certificate is verified against | `127.0.0.1:8888` |
| `KUNLUN_GATEWAY_BACKUP_PORTS` | Backup ports of the gateway, comma-separated, at most 4: when the address cannot be connected to, the App tries the same host on these ports in order, and after a lost connection it reconnects first to the port it was logged in on; `none` means no backup port. An item that is not a port from 1 to 65535 is left out with a warning in the log | `8889,8890` |
| `KUNLUN_TLS_CA` | Where the CA certificate is: `;`-separated paths relative to the folder of `connection.env`, the first that exists is used | `certs/ca.pem;ca.pem` |

- Without `connection.env` the App uses the defaults above, with the CA certificate looked for next to
  the executable.
- An address that is not `host:port`, a `KUNLUN_TLS_CA` without any path, or a file that is not valid
  is not replaced by the defaults: the login panel says that the connection settings are not valid and
  **Log in** stays disabled. Contact your operator.
- For operators and troubleshooting only: `--connection-file <path>` on the command line reads another
  connection file instead (relative to the current folder), and the environment variables
  `KUNLUN_GATEWAY_ADDR`, `KUNLUN_GATEWAY_BACKUP_PORTS` and `KUNLUN_TLS_CA` take precedence over the file
  (a relative CA path in them is relative to the current folder). Neither is kept by an update.
- The login panel does not show these settings; the status bar's light (on hover) and **Settings** >
  **About…** show the server and the CA certificate in use, read only.

## Logs

Every start writes one log file into `logs/` next to the executable:
`logs/kunlun-trading-app-<time>-<process id>.log`. When that folder cannot be written, `logs/` in the
current folder is used. The **System** tab shows the same entries in the format of the kunlun service
logs, with date and time, coloured by level; **Open folder** opens the folder of the log file. The
first lines record which `.env` was loaded, which `connection.env` was read, the connection settings
in use with where each came from, and the CA certificate found (`ca.candidate=… tried=…`, its name and
end date); the password is never logged. Attach the log file when you report a problem.

## Troubleshooting with kunlun-cli

`kunlun-cli` connects the same way as the App but takes the settings as options; it reads neither
`.env` nor `connection.env`. Open a terminal in the package folder and use the address from
`connection.env` (also shown in **Settings** > **About…**):

```powershell
.\kunlun-cli.exe --addr <KUNLUN_GATEWAY_ADDR of connection.env> --ca certs\ca.pem --account <your account>
```

On Linux run `./kunlun-cli` with the same options (`--ca certs/ca.pem`; `--ca ca.pem` in an older
installation that keeps it next to the executable). Like the App it tries the backup ports 8889 and
8890 while the address cannot be connected to; `--backup-ports <KUNLUN_GATEWAY_BACKUP_PORTS>` gives
other ones, `--backup-ports none` tries the address alone. It asks for the password, logs in and
prints `== connected to <the address it reached> (TLS)` and `<< LOGIN ok ...`. Then type `ping`,
`query orders`, or an order such as `buy EURUSD 100000 1.08345`
or `buy 600519 100 1688.00`; `md sub 600519` prints the symbol's market data as it arrives, and
`bars 600519 from="2026-11-02 09:30" to="2026-11-02 15:00"` lists a day's 5-minute bars (Shanghai
time). `help` lists every command and `quit` exits. Exit codes: `0` success, `1` script failure, `2`
connection or login failure. An order kept outside trading hours prints
`<< STATUS [QUEUED until 2026-11-05 09:29:00 +08:00 (day 20261105)] ...`; its later statuses
carry `ref=0` and are marked `[CANCELED IN QUEUE]`, `[EXPIRED IN QUEUE <reason>]` or
`[RELEASE REJECTED]`, or show `39=0 ... text="accepted"` when it was sent.

| Symptom | Cause |
|---|---|
| An error that mentions the certificate, for example `UnknownIssuer` or `NotValidForName` | `certs/ca.pem` is not the CA of this gateway, or the host of the address is not in the gateway certificate. Contact your operator and send the log file of the App |
| Connection refused or timed out | Wrong gateway address or port, or a firewall blocks the connection: every port tried (the address, then the backup ports) failed |
| Login rejected with `2200` | Unknown account or wrong password |
| Login rejected with `2201` | The account is disabled |
| Login rejected with `6003` | The trading service is temporarily unavailable; try again later |

`docs/error-codes.md` lists every code.

## License

The App and `kunlun-cli` are licensed under the MIT License (`LICENSE`). The embedded Noto Sans SC and
Noto Sans Mono font subsets are licensed under the SIL Open Font License 1.1 (`licenses/OFL.txt`).
`licenses/THIRD_PARTY_LICENSES.html` holds the license texts of the Rust crates the executables are
built from, and `NOTICE` lists the third-party assets and states that Kunlun is not affiliated with any
exchange, data provider or financial institution.
