# kunlun-manager-app

Desktop app for kunlun administrators and fund managers: funds and their managers, trading
accounts, fund banks, allocations to accounts and recalls, the ledger, PnL per account, market
and currency, the risk control settings (daily trading limits per currency, inventory levels per
symbol, kept from day to day until changed or reset), the funds' tasks (goals per account and symbol by a deadline, judged every day at
08:00), the daily directory publication, the audit trail, kunlun-system's announcements
(read-only), the state of kunlun-system's store, the A-share trading calendar and instrument
master (商品档) kept by kunlun-quote (read-only), and how kunlun-quote fetches the A-share bars (行情订阅, admins, read-only).
Interface languages: English and Simplified Chinese.

```text
window (React, embedded)  --invoke / ipc::Channel-->  Tauri shell (Rust)  --kunlun-manager-client-->
    TLS :8888 (or a backup port), first frame 0x02 --> kunlun-gateway --relay--> kunlun-system manager listener K24 :7778
    or plain TCP to kunlun-system :7778 on the proxy host (loopback only)
```

- **Shell** (`src-tauri/`): a Cargo workspace of its own (excluded from the repository's root
  workspace) with the Tauri 2 runtime. All network traffic runs here through
  `kunlun-manager-client` (`sdk/manager/rust`): TLS to the gateway verified with the gateway CA
  certificate, login, heartbeats, reconnects with the resume token, the retry queue of writes.
  Where it connects (gateway address and backup ports, CA certificate, or the direct address)
  comes from the App's `connection.env`, never from the window, whose sign-in form has the
  username and password only. The window calls the shell's commands (`src-tauri/src/commands.rs`);
  the shell pushes the client's events (server events, connection changes, queue changes) to the
  window over a `tauri::ipc::Channel`.
- **Window** (`src/`): React 19, TanStack Router (file routes in `src/routes`) and TanStack Query,
  Tailwind CSS 4 and the shadcn/ui components (MIT, see `LICENSE-shadcn-ui`), derived from
  [shadcn-admin](https://github.com/satnaing/shadcn-admin) (MIT, see `LICENSE-shadcn-admin`).
  Queries are keyed by operation and parameters; server events refresh the matching views.

## Pages

| Page | Admin | Manager |
|---|---|---|
| Sign-in, password change (forced after an administrator set the password) | ✓ | ✓ |
| Dashboard: fund PnL per market and currency (with the fund's bank transfer PnL `银行转移损益` of the day and in total), recent transfers, store, publication and trading calendar state | all funds | own funds |
| Funds (create with first manager and initial bank, rename, close) and fund detail | ✓ | own funds, read |
| Managers (users, roles, fund assignments, password reset) | ✓ | — |
| Accounts (create, edit, suspend/reactivate, reset trading password, close; emergency suspension while the data service is unavailable) | ✓ | own funds, no emergency suspension |
| Bank (cash per currency, share batches; fund, defund, reverse for admins) | ✓ | own funds, read |
| Transfers (allocate, recall, cancel; shares at a cost basis `成本计价`, with the bank transfer PnL `银行转移损益` once applied), ledger (events with their bank transfer PnL, postings, lot moves; a transaction of shares with its cost basis), PnL (rows, positions with established cost `建仓成本` and liquidation cost `平仓成本` (the LC of the running round; on a flat row the LC of the round that ended that trading day, muted; hover: closed quantity, start day or `上线前持仓`; a cost without a figure shows 0), max drawdown `最大回撤` and recovery factor `恢复因子` of accounts and positions (below), lots, cash with recallable; gains red, losses green, as in the trading App) | ✓ | own funds |
| Risk control: per account and currency the baseline cash, the daily trading limit (`%` ⇄ amount, reset to the default) and its estimated use; inventory levels per market tab (edited in the table, saved at once; a lower or upper level left empty or given as 0 sets no limit on that side, `不限`; a market not yet enabled can be set in advance); the settings stay in force day after day until changed or reset; adjustment log | ✓ | own funds |
| Tasks (`任务`): list (state, account status, search; from an account's `查看任务` or a fund's `任务` tab), create and edit in one dialog (accounts picked from the fund, goals quantity / market value / average cost, deadline with the last trading day, note; an edit shows a preview of the change and which accounts go back in progress), detail (each account's live value and gap, the last 08:00 verdict, remove one account or the whole task), daily progress (chart and table of the 08:00 verdicts), revision history with the difference to the previous revision | ✓ | own funds |
| Publication (state, consumers, history, publish now), audit trail | ✓ | read |
| System announcements (`系统公告`, read-only): kunlun-system's announcements newest first, filtered by state and creation date (number, window, code, category, severity, audience, state, text, sender; the detail adds the time rule, the end and both texts). A new announcement for the manager-app pops up as a toast styled by its severity; warning and critical ones also stay as a banner on top of every page until their end (an instant one until closed). The ones in force are read at sign-in and after every reconnection. Announcements are sent and ended only on the system service host (`kunlun-system announce`) | ✓ | ✓ |
| Trading calendar (read-only: years, crawl, cross-check, pending decisions, alerts, emergency changes; admins also see the commands to run on the quote host) | ✓ | ✓ |
| Instrument master (`商品档`, read-only): today's state, the stored days (state, version, rows per board, computed limits, differences, attempts, last error), the instruments of a ready day searched by code prefix or name (board, state, flags, previous close, price limits, listing date, shares, industry); `重新读取` asks kunlun-system again, a new fetch runs only on the quote host. Read at sign-in, at 08:10 (Asia/Shanghai) and every 2 minutes until 15:00 while today's master is not ready | ✓ | ✓ |
| Quote subscriptions (`行情订阅`, read-only): how kunlun-quote fetches the A-share 5-minute bars. Overview: market state and rounds, cycle and capacity, count use and time use of the round budget (P95 and highest of today's regular rounds), overruns, request times, sources and fallback, the symbols per highest reason (`委托` orders, `持仓` positions, `看盘` watched in the trading App, `固定关注` quote watchlist, `延迟停抓` lingering) and the bar delay per reason, with an advice line (enough, near or over the limit with the order in which to shed load, or a source problem). What-if for cycles of 300, 600 and 900 s and the time use of the reasons added up; time use per round (chart); the schedule of every symbol (reasons, state, last and next fetch, source, result, newest bar and its delay, today's success, the last 10 requests) with search and filters; the rounds; source health. Read every 15 s and on `重新读取`; the counts start over at midnight and when kunlun-quote restarts. The cycle is set in `quote.toml` on the quote host | ✓ | — |
| Store status (kunlun-system, data service, launcher, emergency journal; unblock) | ✓ | — |
| Settings (profile, language, theme, the connection read-only: connection file, server address and backup ports, CA certificate with its name and expiry; the run's log) | ✓ | ✓ |

kunlun-system enforces every permission and fund scope itself (E2300); the navigation only hides
what a role cannot use.

Amounts: bank and transfer amounts travel in minor units and are shown in currency units of their
currency (CNY, USD: 2 decimals); PnL figures and position cash travel as decimal strings. Rows of
different currencies are never added up or converted.

Cost basis of a transfer of shares (`成本计价` / Cost basis): an allocation or a recall of shares
(also `回收全部可回收`) names a price per share in the trading currency, without fee or tax, above 0
with at most 4 decimals; the form checks it as kunlun-system does (E4005 `cost_basis_required`,
`cost_basis_not_allowed`, `cost_basis_invalid` otherwise) and a transfer of cash has no such field.
The field starts from the symbol's current mark (`标价`) as the position service reports it for the
account (its position or an open lot of the symbol), rounded to 4 decimals and marked as prefilled;
without a mark it starts empty. The person checks it and may change it; kunlun-system never fills
it in. The account opens allocated shares and closes recalled shares at the cost basis, and the
bank takes recalled shares back at it (a batch of their own). The difference between the cost basis of an
allocation and the cost of the bank batches it draws on (fees and taxes included) is the fund's
bank transfer PnL (`银行转移损益` / Bank transfer PnL): part of the fund's PnL, of no account's; 0
for a recall. The transfer list shows the cost basis and, once the transfer applied, the bank
transfer PnL (`—` otherwise); the ledger shows it on the event that booked it and in the
transaction's detail with the cost basis. The fund PnL (dashboard, fund detail) shows the bank
transfer PnL of the trading day and in total on the fund's A-share CNY row, in columns of their own
(separate lines on the tile of a manager of one fund); with a kunlun-system that does not report it
they are left out.

Max drawdown and recovery factor (`最大回撤` / Max drawdown, `恢复因子` / Recovery factor): the PnL
page's account and position tables and the fund table of the fund detail show them after the
cumulative realized PnL; the dashboard does not. The position service measures each row's P&L to
date (`cum_realized + unrealized`) over a window: a position's running round (it starts again once
the position is back to zero), an account's or a fund's series since its first close. The max
drawdown is the largest fall from the window's high over the account's net cash allocations in the
row's currency (their sum for a fund), a percentage rounded half away from zero to 0.01 %, in the
default colour. The recovery factor is the window's P&L (the round's P&L for a position, the P&L
since the start day otherwise) over the max drawdown amount, rounded half away from zero to two
decimals and coloured like a PnL figure; it is 0.00 without a drawdown and while the max drawdown
shows 0.00 %. Without a cash record the max drawdown shows `—` and the recovery factor still
follows the amounts. A flat position whose round ended on the trading day shows 0.00 % and 0.00; a
held position before its first close and the rows of a position service without drawdowns show
`—`. The figures follow the same rules as in the trading App and kunlun-cli.

## Pending requests

A write that kunlun-system cannot take at the moment (E6100 while the data service is down or
starting, E6102 while the position service does not answer) or whose answer was lost is sent again
by the shell with the same request id: 1 s doubling to 15 s (±20 %), never sooner than the server's
`retry_after_ms`, for at most 10 minutes, at most 20 writes at once (`KUNLUN_MANAGER_RETRY_*`
overrides). The form's button reads "Retrying (attempt n, m s)" and can stop it; the **Pending**
panel in the header lists every such write (retrying, result pending confirmation, not completed)
with its attempt, next attempt and reason, and offers resubmission with a new request id or
discarding for those that ran out of time. The queue is kept in the window's local storage under
`<address>|<username>` on every change (without passwords: a call holding one is kept without its
parameters) and handed back to the shell after the next sign-in of the same user: entries younger
than the time limit resume with their request ids, older ones are only shown.

Reads are not queued: the window asks again on E6100/E6102/E6103 or a lost connection, waiting at
least `retry_after_ms`.

## Connection (`connection.env`)

Where the App connects is the App's own file, not a user setting: `connection.env` next to the
executable, or the file named by `--connection-file <path>` (relative to the working directory).
The portable package and the installer provide it together with the CA certificate
`certs/ca.pem`; a new installation replaces both. The App never writes it, and the path is never put
into an environment variable. Same dotenv syntax as `.env`.

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_GATEWAY_ADDR` | gateway `host:port`; the host must be in the gateway certificate | `127.0.0.1:8888` |
| `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the gateway (comma-separated, at most 4) on the host of the gateway address, tried in order while that address cannot be connected to; `none` for none; an item that is not a port is skipped with a note. Not used by the direct connection. The retry queue's key keeps the gateway address whichever port a session is on | `8889,8890` |
| `KUNLUN_TLS_CA` | CA certificate candidates (PEM) separated by `;`, relative to the folder of the connection file; the first file that exists is used | `certs/ca.pem;ca.pem` |
| `KUNLUN_MANAGER_DIRECT_ADDR` | when set, every sign-in connects over plain TCP to kunlun-system's manager listener at this `host:port` (proxy host, development), without the gateway and without a CA; there is no switch in the window | none |

- **Precedence**, key by key: the process environment (a relative CA path then relative to the
  working directory), the connection file, the default. Empty values count as not set. Without a
  `connection.env` next to the executable every key comes from the environment or its default; a
  `--connection-file` that does not exist is an error.
- **Errors are never replaced by defaults**: an address that is not `host:port`, a CA list without a
  path, a file that cannot be read or parsed. The sign-in page shows the file and key with "contact
  the administrator" and the log file, and the **Sign in** button stays disabled.
- **The CA certificate** is checked at start and again at every sign-in through the gateway, before
  anything is sent: the first candidate that exists must hold CA certificates only (no private
  key), at least one of them valid by this computer's clock. A missing, unusable or expired CA is
  reported when **Sign in** is clicked (it does not disable the button), so a CA put in place while
  the App runs is used at the next attempt. One that ends within 14 days gives a hint.
- **TLS failures**: when the gateway's certificate cannot be verified, sign-in waits 20 s (the
  button counts down; the shell refuses earlier attempts without connecting), so that the failures
  of one computer stay below the gateway's limit of five a minute.
- Settings → Connection shows the connection file and where each value came from, the server
  address, backup ports, the CA certificate in use with its subject and expiry, the connected
  endpoint and the log file, all read-only.

## Personal settings (`.env`)

Looked up in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`, `.env` next to the executable,
`%APPDATA%\kunlun-manager-app\.env`, `.env` in the working directory. Variables of the process
environment take precedence over the file. The App never writes to it. Template:
`package/.env.example`. The connection keys above and `KUNLUN_ALLOW_INSECURE_DEV` (no longer
supported: the gateway certificate is always verified) are ignored in `.env` with a note in the
log and on the connection page.

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_MANAGER_USER` | username filled into the sign-in form (no password is ever read from `.env`) | none |
| `KUNLUN_GUI_LANG` | `en` or `zh-CN` until a language is chosen in the App | `en` |
| `KUNLUN_GUI_TZ` | IANA time zone of displayed times | `Asia/Shanghai` |
| `KUNLUN_MANAGER_RETRY_MAX_MS` | time limit of a retried write | `600000` |
| `KUNLUN_MANAGER_RETRY_CAP_MS` | longest wait between two retries | `15000` |
| `KUNLUN_MANAGER_RETRY_QUEUE` | most writes waiting for a retry | `20` |

Logs: one file per run, `logs/` next to the executable, else
`%LOCALAPPDATA%\kunlun-manager-app\logs`, else `logs/` in the working directory (Settings → System
log shows its tail). At start it records the connection file, each connection value with its
source (`env`, `file`, `default`), and the CA certificate in use with its expiry or the problem
found.

## Security

- The WebView has no network access of its own: the content security policy allows the app's own
  files and the IPC channel only (`src-tauri/tauri.conf.json`), and the window may call the app's
  commands and nothing else (`src-tauri/capabilities/default.json`; no file system, shell, HTTP or
  opener permission). Scripts load from the app's files only; styles may also be inline, because
  the toast and dialog components insert style elements at run time, so Tauri is told not to add
  nonces to `style-src` (`dangerousDisableAssetCspModification`), which would make browsers ignore
  `'unsafe-inline'`.
- The gateway's certificate is always verified against the CA certificate of the connection file;
  the App has no unverified mode and no way to choose another CA or address in the window (the
  file dialog and its permission are gone).
- Passwords pass through the shell once (sign-in, relogin, change) and are never stored or
  logged; reconnects use the session's resume token. One-time passwords kunlun-system generates are
  shown once in a dialog and kept nowhere.
- Window preferences (theme, language, sidebar) and the retry queue live in the WebView's local
  storage.

## Development

Requirements: Node.js 22.12 or later, pnpm 9, Rust 1.94 or later, the Tauri CLI 2
(`cargo install tauri-cli --version "^2" --locked`), Microsoft Edge WebView2 (part of Windows 10
from 2018-04 and of Windows 11). On Linux the shell needs WebKitGTK 4.1 and GTK 3 development
packages; the services' builds do not, because the shell is outside the root workspace.

```powershell
cd apps\kunlun-manager-app
pnpm install
cargo tauri dev          # window with hot reload against the dev server on :5173
pnpm lint                # eslint
pnpm test                # vitest: money formatting, error dictionary, queue keeping, navigation, read retries, texts, task figures and judgements, quote fetch capacity and advice, the sign-in form (two fields, connection problems, TLS cooldown)
pnpm build               # tsc -b and vite build into dist/
cd src-tauri
$env:CARGO_INCREMENTAL = '0'
cargo test -j 4          # bridge against the SDK's scripted manager listener (sign-in refusals, CA checks, TLS cooldown), connection file, settings, logs, error dictionary vs the catalog
cargo clippy --all-targets -j 4 -- -D warnings
```

`pnpm dev` alone serves the window in a browser, which has no shell: the sign-in page says so.

**Connection while developing.** `cargo tauri dev` runs `src-tauri\target\debug\kunlun-manager-app.exe`
(under `$env:CARGO_TARGET_DIR` when it is set), where cargo puts no connection file: without one
the App uses `127.0.0.1:8888` and looks for `certs\ca.pem` and `ca.pem` in that folder, and the
sign-in page reports the missing CA. `scripts\dev\run-manager.ps1` stages a profile there:
`connection.env` from `configs\app-connection\<profile>.env` and the profile's CA as
`certs\ca.pem` (for the local cluster of `start-all`, the development gateway's
`logs\gateway-dev-ca.pem`, which changes at every gateway restart), then starts the App; once
staged, plain `cargo tauri dev` uses the same files. To stage by hand, put a `connection.env` with
`KUNLUN_GATEWAY_ADDR=127.0.0.1:8888` (and `KUNLUN_MANAGER_DIRECT_ADDR=127.0.0.1:7778` for a direct
connection) and the CA as `certs\ca.pem` next to the executable. For one run, process environment
variables override the file key by key, for example
`$env:KUNLUN_TLS_CA = "$PWD\..\..\logs\gateway-dev-ca.pem"`.

Routes are generated into `src/routeTree.gen.ts` by the router plugin (`vite build` or the dev
server) whenever a file under `src/routes` changes.

## Packaging

```powershell
cargo tauri build                      # NSIS installer: src-tauri\target\release\bundle\nsis\kunlun-manager-app_<version>_x64-setup.exe
.\scripts\dev\pack-manager.ps1         # tests, the build, a portable zip and the installer in dist\, with SHA256SUMS
```

The installer installs for the current user (no administrator rights, `%LOCALAPPDATA%`) and
downloads the WebView2 runtime if it is missing. Neither the installer nor the executable is
code-signed; users compare the SHA-256 checksum (see `package/README.md`). The portable folder and
the installation folder both hold `connection.env` and `certs\ca.pem` next to the executable (on
Windows Tauri's resource folder is the executable's folder, so the installer adds them as
resources). `pack-manager.ps1` takes them from a connection profile (`-Profile`, `release` by
default) and its CA (`-Ca` for another file); `-User`, `-Lang` and `-Tz` prefill `.env`; see
`-Help`.

## Licence

kunlun-manager-app is MIT licensed (repository `LICENSE`, `NOTICE`). The window is derived from
shadcn-admin by Sat Naing (MIT, `LICENSE-shadcn-admin`), and `src/components/ui` holds shadcn/ui
components (MIT, `LICENSE-shadcn-ui`). Packages carry both notices in `licenses/`, with
`THIRD_PARTY_NPM.txt` (the npm packages compiled into the window) and `THIRD_PARTY_LICENSES.html`
(the license texts of the shell's Rust crates, written by cargo-about from `src-tauri/about.toml`;
`src-tauri/deny.toml` is the shell's cargo-deny configuration).
