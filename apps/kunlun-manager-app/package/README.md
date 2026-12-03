**English** | [简体中文](README.zh-CN.md)

# Kunlun Manager

Kunlun Manager (昆仑经理人, `kunlun-manager-app`) is the desktop app for Kunlun administrators and
fund managers: funds, managers, trading accounts, fund banks, allocations and recalls, risk control,
tasks, the ledger, PnL, the daily publication, the audit trail, the system announcements, the
A-share trading calendar and instrument master, and the quote subscriptions (administrators).
Kunlun is a simulated trading system for learning, research and simulation; nothing in the App is
investment advice. **About** shows the whole disclaimer.

## Contents

| File | Purpose |
|---|---|
| `kunlun-manager-app.exe` (macOS and Linux: `kunlun-manager-app`) | The App |
| `connection.env` | Where the App connects: server address, backup ports, where the CA certificate is. Provided with the App by your administrator; do not edit it, the next installation replaces it. A package downloaded from GitHub has none: see [A package without connection settings](#a-package-without-connection-settings) |
| `connection.env.example` | Only in a package downloaded from GitHub: the keys of `connection.env` with a placeholder address; the App does not read it |
| `certs/ca.pem` | Certificate of the gateway's certificate authority (CA); in a package prepared by your administrator, or put there from the connection pack |
| `certs/README.md` | What to do when the CA certificate is missing, unusable or expired |
| `.env` | Your personal settings (username, language, time zone); only in a package prepared for you |
| `.env.example` | Template that lists every personal setting |
| `SHA256SUMS` | SHA-256 checksums of the files in this package; `.env` and the CA certificate are not listed |
| `LICENSE`, `NOTICE`, `licenses/` | License of the App (MIT), the third-party notices, and the licenses of the components it contains: `LICENSE-shadcn-admin` and `LICENSE-shadcn-ui` (interface code), `THIRD_PARTY_NPM.txt` (npm packages of the window), `THIRD_PARTY_LICENSES.html` (license texts of the Rust crates) |

The package contains no password and no private key.

## Start

1. Portable package: extract the whole archive into a folder of your choice, for example
   `C:\kunlun-manager`, and double-click `kunlun-manager-app.exe`. Do not start it from inside the
   zip file: it would not find `connection.env` and `certs\ca.pem`.
   Installer: run `kunlun-manager-app_<version>_x64-setup.exe`; it installs for your Windows user
   only (no administrator rights needed), with `connection.env` and `certs\ca.pem` in the
   installation folder. Put your personal settings in `%APPDATA%\kunlun-manager-app\.env` (copy
   `.env.example` from the installation folder).
2. The sign-in form asks for your username and password only; the username can be filled in from
   `.env`. Where the App connects comes from `connection.env` and cannot be changed in the App.
   Click **Sign in**. The line under the form says what the App is for; its **About and disclaimer**
   button opens the About dialog with the whole disclaimer.
3. If your password was set by an administrator, the App asks you to change it first (at least 10
   characters).

You receive your username and first password from your administrator through a separate channel.
The App never stores a password.

### A package without connection settings

The packages on the GitHub Releases page carry no `connection.env` and no `certs/ca.pem`; the App cannot sign in
until you add the two files your administrator gives you in a connection pack:

1. Unpack the package into a folder you can write to (not `C:\Program Files` or `/Applications`). With the Windows
   installer, the folder is the installation folder, `%LOCALAPPDATA%\kunlun-manager-app\`.
2. Copy the pack's `connection.env` next to the executable and its `certs/ca.pem` to `certs/ca.pem` of the folder.
3. Compute the SHA-256 of `certs/ca.pem` (`Get-FileHash .\certs\ca.pem -Algorithm SHA256`,
   `shasum -a 256 certs/ca.pem` or `sha256sum certs/ca.pem`) and confirm it with your administrator by phone or in
   person. Do not use a CA file whose hash differs.
4. Start the App and sign in with the username and password your administrator gives you separately.

The App has no online update. A new package needs the same two files: copy `connection.env` and `certs/` from the old
folder.

### Requirements

- Windows 10 (version 1803 or later) or Windows 11, x64.
- Microsoft Edge WebView2 Runtime. It is part of Windows 11 and of current Windows 10; the
  installer downloads it when it is missing. For the portable package, install it from Microsoft
  if the window does not open (the log file then says so).
- macOS and Linux (x86_64) are experimental. macOS uses the system web view and needs nothing more. On Linux the App
  needs WebKitGTK 4.1 and GTK 3 (on Ubuntu 22.04 or newer: `libwebkit2gtk-4.1-0` and `libgtk-3-0`) and a desktop
  session; the packages are built on Ubuntu 22.04 (glibc 2.35).

### macOS

The executable is not signed or notarized, and a downloaded archive carries the quarantine mark, so Gatekeeper may
refuse the first start. After unpacking, remove the mark from the whole folder once, then start the App:

```bash
xattr -dr com.apple.quarantine <folder>
./kunlun-manager-app
```

### Windows SmartScreen

The App is not code-signed, so the first start may show "Windows protected your PC". Check the file
first in PowerShell:

```powershell
Get-FileHash .\kunlun-manager-app.exe -Algorithm SHA256
```

The hash must match the `kunlun-manager-app.exe` line in `SHA256SUMS` (for the installer: the line
in the `SHA256SUMS` published next to it). If it matches, click **More info**, then **Run anyway**.

## Using the App

- The menu on the left shows the pages your role may use; a manager sees the funds assigned to
  them only. The user menu at its bottom opens **About**: the App's version, the copyright notice,
  the licenses and the disclaimer (for learning, research and simulation only; not investment advice;
  provided as is under the MIT License; not for other people's money or a regulated business; not
  affiliated with any exchange, data provider or financial institution, including Bank of Kunlun).
- Amounts are shown in the units of their currency, aligned right. Rows of different currencies
  are never added up or converted. A currency shown on its own is named (Chinese yuan, US dollar,
  …); after an amount, as its unit, it stays a code.
- The fund column of a table shows the fund code; a manager of a single fund sees no fund column.
- PnL marks: hovering a mark shows the time of its source price (for example `11/5 14:55`).
- Risk control: per account, a card per currency shows the cash at the day's baseline, the day's
  trading limit and its estimated use; the `%` and amount fields are linked (the one typed last
  counts). Below, one tab per market holds the inventory levels of each symbol (A-shares in lots
  of 100 shares, FX in units of the base currency), edited in the table and saved together. A
  change takes effect at once and is listed in the adjustment log.
- Tasks (`任务`): ask accounts of one fund to reach, in one A-share symbol by a deadline, a quantity
  (in lots of 100 shares), a market value and/or an average cost. **New task** picks the accounts,
  the goals and the deadline (the last trading day before it is shown). Every morning at 08:00
  kunlun-system judges each account from its position at the previous close: achieved when every
  goal is met, missed when the deadline has passed without. The detail page shows each account's
  live value and gap, the last verdict, and the daily progress. **Edit** shows a preview: a change of
  the symbol, the goals or the deadline puts finished accounts back in progress from today's close,
  a change of the note does not; every change is kept in the revision history. **Remove task** (or
  removing one account) cannot be undone. The trading App shows each account its own tasks.
- System announcements: the system service announces maintenance and other notices. A new one
  pops up at the bottom right; a warning or critical one also stays as a banner on top of every
  page until it ends (✕ hides it until you sign in again). System → System announcements lists
  them all, read-only.
- **Pending** (top right): when kunlun-system cannot take a change at the moment (its data service
  is restarting, for example), the App sends it again automatically with the same request id, for
  up to 10 minutes. The panel lists such changes with their attempt and the reason; "Result
  pending confirmation" means the change may already be applied and cannot be stopped. A change
  that ran out of time can be sent again with a new request id after you checked that it was not
  applied, or discarded. The list is kept when the App closes and continues after your next
  sign-in.
- While the data service is unavailable, queries and PnL still work. An administrator can still
  suspend an account at once (Accounts → ⋯ → Emergency suspension); it is written to the database
  when the data service is back.
- Settings → Connection shows, read-only, the connection file, the server address and backup ports,
  the CA certificate in use with its name and expiry, and the log file; Settings → System log shows
  the end of the log file.

## Settings

### Connection (`connection.env`)

`connection.env` next to the executable belongs to the App: the installer or the portable package
provides it, and the next installation replaces it. It holds no personal setting. Do not edit it;
when the connection has to change, your administrator gives you a new package.

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_GATEWAY_ADDR` | server (gateway) address `host:port` | `127.0.0.1:8888` |
| `KUNLUN_GATEWAY_BACKUP_PORTS` | backup ports of the server, tried in order when its address cannot be connected to; `none` means no backup port | `8889,8890` |
| `KUNLUN_TLS_CA` | where the CA certificate is: paths separated by `;`, relative to the folder of `connection.env`; the first file that exists is used | `certs/ca.pem;ca.pem` |
| `KUNLUN_MANAGER_DIRECT_ADDR` | only on the proxy host and for development: when set, the App connects directly to kunlun-system at this `host:port`, without the gateway and without a CA certificate | none |

The App checks the CA certificate at start and again at every sign-in. A value that cannot be used
stops the sign-in with a message that names the file and the key; contact your administrator.

### Personal settings (`.env`)

The App reads, in this order: `--env-file <path>`, `$KUNLUN_ENV_FILE`, `.env` next to the
executable, `%APPDATA%\kunlun-manager-app\.env`, `.env` in the current folder. Environment variables
with the same names take precedence over the file. The App never writes to it. Restart the App
after a change. Connection keys in `.env` (from an earlier version) are ignored; the log file notes
them.

| Key | Meaning | Default |
|---|---|---|
| `KUNLUN_MANAGER_USER` | username filled into the sign-in form | none |
| `KUNLUN_GUI_LANG` | `en` or `zh-CN` (Simplified Chinese) until you choose a language in the App | `en` |
| `KUNLUN_GUI_TZ` | time zone of displayed times, for example `Asia/Shanghai` or `UTC` | `Asia/Shanghai` |
| `KUNLUN_MANAGER_RETRY_MAX_MS` | time limit of an automatically retried change, in milliseconds | `600000` |
| `KUNLUN_MANAGER_RETRY_CAP_MS` | longest wait between two retries, in milliseconds | `15000` |
| `KUNLUN_MANAGER_RETRY_QUEUE` | most changes waiting for a retry at once | `20` |

## Troubleshooting

| Message | Cause |
|---|---|
| The certificate file needed to connect to the server (ca.pem) is not in the App's folder / cannot be used / has expired | `certs\ca.pem` is missing, is not the CA certificate, or has expired; ask your administrator for the certificate or a new package (see `certs/README.md`), then click **Sign in** again |
| The connection settings are not valid | `connection.env` is damaged or missing; ask your administrator for a new package |
| The server certificate cannot be verified | the CA certificate does not match the server, or the server certificate has expired; contact your administrator. The **Sign in** button waits 20 seconds before the next try, because repeated failures make the gateway block this computer for a while |
| Cannot connect to the server | the server is not reachable from this computer, neither on its address nor on any backup port; check the network (for example a VPN or similar network) |
| The gateway cannot reach kunlun-system (E6003) | kunlun-system is stopped or not reachable from the gateway; ask your operator |
| kunlun-system is still loading its state | the App signs in again every 10 seconds until it is ready |
| Locked | five wrong passwords in a row for one user from your network address lock that user there for 15 minutes; it can still sign in from other addresses, and an administrator's password reset ends the lock. Many wrong passwords from one address, whatever the users, make each further try from it wait, and the gateway then blocks the address for a while |

Each run writes a log file to `logs/` next to the executable (installed App:
`%LOCALAPPDATA%\kunlun-manager-app\logs` when the installation folder is not writable). Send it to
your operator when reporting a problem; it contains no password.
