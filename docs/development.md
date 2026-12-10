# Development Guide

This guide explains how to build and test kunlun on Windows or Linux, start every service locally, and submit orders with the command-line client.
New to kunlun? [getting-started.md](getting-started.md) walks from a fresh clone to an order in the trading App.
See [architecture.md](architecture.md) for architecture and [configuration.md](configuration.md) for configuration keys.

## 1. Prerequisites

| Item | Windows | Linux/macOS |
|---|---|---|
| Rust | Stable, no older than the minimum required by dependencies in `Cargo.lock` (currently 1.94) | Same |
| C toolchain | Visual Studio Build Tools with Desktop development with C++, providing MSVC `link.exe` | `cc`/gcc, required by the `ring` and bundled SQLite build scripts |
| Shell | PowerShell 5.1 or later | bash |
| Other | — | `ss` or `lsof`, used by startup scripts while waiting for ports |

TLS always uses rustls with the ring backend; OpenSSL is not required.

### 1.1 Windows Notes

- **Run cargo in PowerShell or cmd, not Git Bash**. Git Bash's `/usr/bin/link` shadows MSVC `link.exe` and breaks linking.
- Consider placing the target directory on another drive or short path to avoid long paths and simplify cleanup:

  ```powershell
  $env:CARGO_TARGET_DIR = 'D:/cargo-target/kunlun'
  ```

- Windows Defender Firewall may prompt when dispatch, gateway, reply, order, quote, or data first listens on the network because they bind `0.0.0.0` by default. For local-only development, denying access does not affect loopback connections.
- Windows has no local UDS support here; same-host connections use loopback TCP, matching Linux defaults.

## 2. Build

```powershell
cargo build --workspace              # all crates (debug)
cargo build --workspace --release    # release
cargo build -p kunlun-account        # one service
```

Executables are under `$CARGO_TARGET_DIR/{debug,release}/`, or `target/` when unset:
`kunlun-gateway`, `kunlun-dispatch`, `kunlun-account`, `kunlun-order`, `kunlun-quote`, `kunlun-reply`, `kunlun-system`,
`kunlun-data`, `kunlun-position`, `kunlun-cli`, and `kunlun-secret` (generates password hashes, the database passwords, and the ClOrdID key for `.env`).
The desktop manager App has a workspace of its own (§2.2).

Build deployment directories and archives:

```powershell
.\scripts\dev\build-release.ps1            # native Windows target
.\scripts\dev\build-release.ps1 -Docker    # build Linux binaries with Docker
```

```bash
scripts/dev/build-release.sh               # native Linux target
```

Outputs `dist/kunlun-<version>-<target>/{bin,configs,deploy}` plus `.env.example`, and a `.zip` or `.tar.gz` archive.

A gateway CA with a fixed end date and its server certificate come from `scripts/dev/new-gateway-ca.ps1` (or
`new-gateway-ca.sh`), which runs `kunlun-secret tls-cert init-ca` and `issue-server --not-after ca` and checks the
result ([deployment.md §7.4](deployment.md#74-issue-the-gateway-server-certificate)); the local cluster needs none,
its gateway makes a development CA at every start.

The repository has one version, `[workspace.package] version` in the root `Cargo.toml`: every crate of the
workspace inherits it, and the manager-app (§2.2) repeats it in `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json`
and `package.json`. A release changes it in one commit tagged `vX.Y.Z`. `scripts/dev/check-versions.ps1` (or
`check-versions.sh`) fails when any of them differs; `pack-client` and `pack-manager` run it first. Protocol and
format versions (`protocol_version`) are separate and change on their own.
Server builds (`build-release`, `start-all -Build` / `--build`, `prepare-host.sh all`, the Dockerfile) pass
`--exclude kunlun-trading-app --exclude kunlun-chan`, so they never compile the desktop Apps.

### 2.1 App package

`pack-client` builds the end-user package of the trading App: `kunlun-trading-app` and `kunlun-cli`, the
connection profile as `connection.env` and its CA certificate as `certs/ca.pem`, the README, `.env.example` and
`certs/README.md` from `apps/kunlun-trading-app/package/`, the client protocol documents, the licenses and
`SHA256SUMS`. It runs `check-versions`, `cargo test --locked -p kunlun-client -p kunlun-trading-app`, then
`cargo build --release --locked -p kunlun-trading-app -p kunlun-cli`:

```powershell
.\scripts\dev\pack-client.ps1 -Profile dev -SkipTests   # package for the local cluster (...-dev), its CA from logs\gateway-dev-ca.pem
.\scripts\dev\pack-client.ps1 -Profile dev -SkipTests -Lang zh-CN -Tz Asia/Shanghai -Account A0010000001   # plus a .env
.\scripts\dev\pack-client.ps1 -Ca <ca-dir>\ca.pem             # release profile (the default) with another CA file
Get-Help .\scripts\dev\pack-client.ps1 -Detailed             # every option
```

```bash
scripts/dev/pack-client.sh --profile dev --skip-tests
scripts/dev/pack-client.sh --help
```

Outputs `dist/kunlun-trading-app-<version>-<target>[-<account>][-dev]/`, its `.zip` (Windows targets) or
`.tar.gz`, and `dist/SHA256SUMS`. The connection comes only from a profile in `configs/app-connection/`
(`-Profile release`, the default, or `dev`) or a file given with `-ConnectionFile`; the CA from the profile's
source (dev: the local gateway's `logs/gateway-dev-ca.pem`; release: `$env:KUNLUN_RELEASE_CA`, else `ReleaseCa`
of `scripts/dev/release.local.ps1`, else `kunlun-ca\ca.pem` in the user's home directory) or `-Ca`. The CA must exist, hold only CA certificates and no private key,
and a release CA must have at least 30 more days (`-AllowExpiringCa` accepts fewer); a dev CA stops working at
the next restart of the local gateway, so a `-Profile dev` package is for this machine only. `-Account`, `-Lang`,
`-Tz` and `-Password` write `.env` next to the executable (the password only with `-Account`, as
`KUNLUN_PASSWORD` in plain text, so the App logs in without typing; use it only for your own test packages); the
package's `SHA256SUMS` leaves out `.env` and the CA. The script fails when the package would contain a private key.
`-BinDir` packs already built executables without cargo, also those of a version directory such as
`dist\updates\windows\X.Y.Z` (checked against its manifest). Packages per client and the certificate flow are in
[deployment.md §7](deployment.md#7-tls). On Windows run the `.ps1`: the `.sh` builds only on Linux/macOS and
accepts only `--bin-dir` under Git Bash. Both log the `rustc -V` of the build.

A release for the App's online update comes from `-UpdateLayout <dir>` (`--update-layout`). It also writes
`update-manifest.json` into the package directory (every file with its size, SHA-256 and the executable flag,
plus version, platform, target triples, packing time, commit, release notes and `rustc -V` with the build host)
and copies the directory to `<dir>/<platform>/<version>/`, where the platform is `windows` or `macos` from the
target; an earlier copy of the same version is replaced, other versions stay. Only the release profile qualifies
(`-Profile dev` and `-ConnectionFile` are refused): its `connection.env` is listed in the manifest, so every
update replaces it, while the CA and `.env` are added to the package directory only after the copy, so the
version directory never holds a `*.pem` or `.env` (checked) and the zip to hand out is the version directory plus
`certs/ca.pem`. A protected path (`.env`, `ca.pem`, `certs/*.pem`, `logs/`, `.update/`) or a path outside the
manifest path rules stops the run. Before building it requires the
tag `v<version>` on HEAD and a clean `git status --porcelain`; after building, `kunlun-trading-app --version`
must print the version and `kunlun-trading-app --update-keys` at least one update public key
(`apps/kunlun-trading-app/update-keys/`). `-AllowUntagged` (`--allow-untagged`) turns the tag, clean-tree and
key checks into warnings for trial runs, whose output is never published. The manifest's commit is the short
HEAD (with `-dirty` when the tree is not clean), and the build receives the same value as `KUNLUN_APP_COMMIT`, so
the About window shows it too. The copy is unsigned: sign it on Windows with `kunlun-secret sign-update <dir>`
and check it with `kunlun-secret verify-update --pub <update.pub> <dir>`.

The profile `none` (`-Profile none`, `--profile none`) builds the neutral package that is published on GitHub: no
`connection.env`, no `certs/ca.pem` and no `.env`, but `connection.env.example` (the keys of
`configs/app-connection/connection.env.example`) and `certs/README.md`, with the names of the release profile. It
reads no connection file and no CA, is refused together with every option that would add one (`--ca`,
`--connection-file`, `--account`, `--update-layout`, ...), and leaves only the archive in `--out-dir`. It makes the
release checks (tag on HEAD, clean tree; `--allow-untagged` turns them into warnings for trial runs). For executables of
another operating system given with `--bin-dir`, pack-client.sh does not run them: the version comes from the
`update-manifest.json` of `--bin-dir`, and the update public keys are looked up in the executable's bytes. The release
workflow ([operations/release-github.md](operations/release-github.md)) builds these packages, and
`scripts/dev/make-connection-pack.ps1` (`.sh`) makes the connection pack that supplies the missing files.

`kunlun-secret sign-file <file>` signs any file with the update signing key (`<file>.minisig`, verified by the minisign
tool or by `kunlun-secret verify-file --pubkey <update.pub> <file>`); the release of the GitHub packages signs
`SHA256SUMS` with it (`scripts\dev\release-sign.ps1`, [deployment.md §7.10](deployment.md#710-trading-app-update-signing-key)).

Release notes are committed per version as `apps/kunlun-trading-app/package/release-notes/<version>.json`, so
the Windows and macOS builds of a tag read the same file, and reach the manifest through `-NotesFile`
(`--notes-file`): a UTF-8 JSON object with the string fields `en` and `zh-CN` (at least one), whose Chinese text
stays within GB2312, the character set of the App's Chinese font; non-ASCII characters are written as they are,
not as `\u` escapes. macOS releases are universal binaries: on a Mac with the rustup targets
`aarch64-apple-darwin` and `x86_64-apple-darwin`, `pack-client.sh --universal` builds both, combines them with
`lipo` and packs them as `universal-apple-darwin`.

```powershell
.\scripts\dev\pack-client.ps1 -UpdateLayout dist\updates -Ca <ca-dir>\ca.pem `
    -NotesFile apps\kunlun-trading-app\package\release-notes\X.Y.Z.json   # dist\updates\windows\X.Y.Z\
```

```bash
scripts/dev/pack-client.sh --universal --update-layout ~/dist/updates --ca ~/kunlun-ca/ca.pem \
    --notes-file apps/kunlun-trading-app/package/release-notes/X.Y.Z.json   # ~/dist/updates/macos/X.Y.Z/
```

A real release runs these steps through `scripts/dev/publish-update.ps1` in two separate runs: `-Build` checks
the tag `vX.Y.Z`, packs the Windows directory here and the universal macOS directory on the build Mac over ssh,
signs both and verifies them with the App's own check; `-Ca <ca.pem>` names the CA of the packages handed out
(Windows and Mac alike; it is copied to the Mac as `~/kunlun-ca/ca.pem`, the public file only).
`-Upload -Target <name>` (a target of the git-ignored `scripts/dev/release.local.ps1`, made from
`release.local.ps1.example`, or `-Target local` for a `start-all` cluster) places the signed directories into the update root of kunlun-system
and has it rescan. The build Mac, the signing key and the release CA come from the same file or from parameters.
Every step, the signing key, withdrawing a version and troubleshooting are in the runbook
[operations/release-trading-app.md](operations/release-trading-app.md);
`Get-Help .\scripts\dev\publish-update.ps1 -Detailed` lists every option. The release builds of `build-release`,
`pack-client`, `pack-manager` and `publish-update` add `--remap-path-prefix` flags after any `RUSTFLAGS` of the
caller (`scripts/lib/remap-paths.{ps1,sh}`), so the binaries name `~` and `kunlun` instead of the build machine's
home directory and checkout.

The App installs a downloaded release itself (`apps/kunlun-trading-app/src/update/`): it copies the staged
executable to `.update/helper-<to>/` in its folder and starts it with `--apply-update --target <folder> --from
<old> --to <new>`, then closes. That run opens no window and logs into `<folder>/logs/`: it waits for the App to
end, checks the staged files again, replaces the package's files with renames only (the replaced ones go to
`.update/backup-<old>/`, every move is written to `.update/journal.json` first), adds the keys the new
`.env.example` brings to `.env`, starts the new version with `--updated-from <old>`, and puts the old files back
and starts the old version with `--update-failed <reason>` when the new one does not confirm within 30 s. A start
of the App after an interrupted installation undoes it from the journal (`--apply-update --recover --target
<folder>` does the same without a window). `cargo test -p kunlun-trading-app update::` covers all of it in
temporary folders with stand-in processes; no window opens and nothing is started.

### 2.2 Manager App

`apps/kunlun-manager-app` is the desktop manager App: a React window (shadcn-admin, Vite, TanStack Router and
Query) in a Tauri 2 shell that calls kunlun-system through `kunlun-manager-client`. `src-tauri/` is a Cargo
workspace of its own (the root `Cargo.toml` excludes it), so workspace builds, the Dockerfile and `build-release`
never compile it. It needs Node.js 22.12 or newer, pnpm 9, `tauri-cli` 2 (`cargo install tauri-cli --version "^2"
--locked`) and, on Windows, Microsoft Edge WebView2 (Linux builds need the WebKitGTK 4.1 development packages).

```powershell
cd apps\kunlun-manager-app
pnpm install
pnpm lint; pnpm test; pnpm build      # eslint, vitest (pure logic), tsc + vite build
cd src-tauri; cargo test; cd ..       # the shell's bridge against the SDK's scripted kunlun-system
cargo tauri dev                       # window with hot reload (vite on :5173)
cargo tauri build                     # release executable and NSIS installer
```

`scripts\dev\pack-manager.ps1` runs these steps and assembles the portable directory, its zip, the installer and
`SHA256SUMS` under `dist\` ([deployment.md §7.9](deployment.md#79-manager-app-packages)); like `pack-client` it
takes `-Profile` (`release` by default), `-Ca` and `-ConnectionFile`, and the installer gets `connection.env` and
`certs\ca.pem` as resources. The App reads its connection from `connection.env` next to the executable
(`--connection-file <path>` for another file) and its personal settings from a `.env` (lookup order and keys:
[configuration.md §15](configuration.md#15-desktop-apps-connectionenv-env)); `cargo tauri dev` needs both staged
next to `src-tauri\target\debug\kunlun-manager-app.exe` (§2.3, and §4.6 for a local cluster). `pnpm test` also
renders the sign-in form. Interface texts exist in English and Simplified Chinese (`src/i18n/`), including the
error-code dictionary `src/i18n/error-codes.json`.

`scripts/dev/pack-manager.sh` is the Linux and macOS counterpart: it builds the bare executable
(`cargo tauri build --no-bundle`; `--universal` on macOS) and packs the portable directory and its `.tar.gz`, with the
same options (`--profile none`, `--ca`, `--connection-file`, `--allow-untagged`, ...). On Linux the build needs the
WebKitGTK 4.1 and GTK 3 development packages.

### 2.3 Running the Apps from source

The Apps read where to connect from `connection.env` next to their executable and the gateway's CA from
`certs\ca.pem` there; `cargo run` and `cargo tauri dev` put neither into the target directory, and the Apps never
take the connection from `.env` (the root `.env`'s `KUNLUN_GATEWAY_ADDR` and `KUNLUN_TLS_CA`, which the SDK
examples read, only produce a "… in .env is ignored" log line). The run scripts stage both from a profile of
`configs/app-connection/` and then start cargo. The profiles are git-ignored: make each one once from its template
(`dev.env.example` as it is; `release.env.example` with the deployment's gateway address).

```powershell
Copy-Item configs\app-connection\dev.env.example configs\app-connection\dev.env   # once
.\scripts\dev\start-all.ps1                                # the local cluster first: its gateway writes logs\gateway-dev-ca.pem
.\scripts\dev\run-client.ps1                              # trading App, -Profile dev, debug build
.\scripts\dev\run-client.ps1 -Profile release -Ca <ca-dir>\ca.pem      # the deployment's gateway with that CA
.\scripts\dev\run-client.ps1 -Profile dev -NoRun           # stage only; then cargo run -p kunlun-trading-app
.\scripts\dev\run-client.ps1 -Profile dev -- --env-file C:\tmp\a.env   # arguments after -- go to the App
.\scripts\dev\run-client.ps1 -Chan                        # kunlun-chan with the same connection (--chan of the .sh)
.\scripts\dev\run-manager.ps1                             # manager App: cargo tauri dev with the dev profile
.\scripts\dev\run-manager.ps1 -Profile release -Release    # cargo tauri build --no-bundle, then start it
```

```bash
scripts/dev/run-client.sh --profile dev                    # Linux/macOS: cargo run; Git Bash: hands over to the .ps1
scripts/dev/run-manager.sh --profile dev                   # Git Bash only (the manager App runs on Windows)
```

- They write `<target>\<debug|release>\connection.env` (one header line names the profile, the source file and the
  time) and `certs\ca.pem`, for the trading App and kunlun-chan under `$env:CARGO_TARGET_DIR` or `target\`, for the manager App
  under `apps\kunlun-manager-app\src-tauri\target\`. Once staged, plain `cargo run -p kunlun-trading-app`,
  `cargo run -p kunlun-chan` and `cargo tauri dev` use the same files.
- kunlun-chan keeps its settings and each account's working folder there too (`config\`, `accounts\`,
  [its README](../apps/kunlun-chan/README.md#files)): `cargo clean` deletes them. Its art is not in git and is copied or
  generated into `apps/kunlun-chan/characters/kunlun-chan/`.
- The dev profile's CA is `logs\gateway-dev-ca.pem`, which the development gateway writes anew at every start: run
  the script again after restarting the cluster. Without it the script stops with "start the local cluster with
  start-all.ps1 first".
- The release profile's CA is `-Ca`, `$env:KUNLUN_RELEASE_CA`, `ReleaseCa` of `scripts/dev/release.local.ps1` or
  `kunlun-ca\ca.pem` in the user's home directory; the CA checks of the packaging scripts apply (fewer than 30 days
  left needs `-AllowExpiringCa`).
- `-Release` with `-Profile dev` points `target\release\connection.env` at the local gateway (the script warns): an
  App started later from `target\release` connects there until the release profile is staged again.
- Without the scripts: `--connection-file <file>` (relative paths in that file resolve against its folder, so a
  hand-written file names the CA with an absolute path), or process environment variables, which override the file
  key by key: `$env:KUNLUN_GATEWAY_ADDR = '127.0.0.1:8888'; $env:KUNLUN_TLS_CA = "$PWD\logs\gateway-dev-ca.pem";
  cargo run -p kunlun-trading-app`. The keys and rules are in
  [configuration.md §15.1](configuration.md#151-connectionenv).
- `cargo test` does not read the staged files: the tests build their settings themselves.

## 3. Testing

| Level | Command | Coverage |
|---|---|---|
| All | `cargo test --workspace` | All unit, integration, and documentation tests |
| Unit | `cargo test -p <crate> --lib` | `#[cfg(test)]` tests within each crate |
| Integration | `cargo test -p <crate> --tests` | Per-crate `tests/`: common RedundantChannel end-to-end tests; service-level tests for order, reply, system, account, dispatch, gateway, data, and quote using real listeners and stub peers (data on SQLite: intake, spool and replay, retention, kill and restart, a reporter round trip, bar pages; quote: a whole trading day of fetches on a paused clock, subscriptions that outlive disconnects, catch-up after a gap, the data-source breaker against a loopback HTTP stub, its SQLite store with buffer and replay, kill and restart, and the trading calendar: its store and the import of the holiday file (`calendar_store`), the crawler against loopback stand-ins of the SSE and SZSE sites with its schedule, decisions, alerts, and admin actions (`calendar_crawl`), the calendar in control answers, pushes, queries, and admin queries `0x1A` (`calendar_service`); the instrument master: its store with atomic publications and the three-day retention (`instrument_store`), and the job on a clock the test sets with the recorded lists in `tests/fixtures/instruments/` (pre-open version with computed limits, confirmation, retries, fallback, giving up, days that do not trade, retention), the HTTP sources against a loopback stub, and the service with `source = "file"` pushing to a subscriber of `instruments` (`instruments`); data: instrument master pages from a SQLite quote file (`instruments_query`); gateway: instrument pages and notices against a stand-in kunlun-data and quote service (`instruments`); system: `instrument.days` and `instrument.list` through a stand-in kunlun-data (`instruments`); order and sim-core: bar-driven fills with volume limits, and the calendar replacing the engine's holidays at run time with its cache; gateway: market-data subscriptions across connections and bar pages against a stand-in quote service and kunlun-data; account: the off-hours queue through the A-share schedule on a clock file, with releases, restarts, blocked releases, halts, amendments, and expiry, and the calendar received over K30 from a stand-in quote service, cached, and moving queued orders off a day it closes (`calendar_link`)); the client SDK through an in-process gateway and dispatch (`kunlun-client`, `via_gateway`), and its update client against kunlun-system's client-update listener, directly and through a gateway (`update`, feature `update`); kunlun-system's manager functions against an in-process kunlun-data (`manager`, `directory`, `bank`, `pnl`, `emergency`, and `calendar` with a stand-in kunlun-quote answering K31) or a stand-in one (`store_faults`), and its launcher with the test executable as the restarted child (`launcher`); kunlun-data's system store (`system_store`); position's transfers and K27 answers (`funding`, `system_query`); the manager SDK against a scripted and a real kunlun-system (`kunlun-manager-client`: `protocol`, `system`); and `kunlun-cli` scripts against the real executable |
| End-to-end | `cargo test -p kunlun-e2e` | Generates temporary configs with dynamically allocated ports, starts production binaries for data (SQLite), position, system, account, dispatch, reply, order, and optionally gateway and quote, submits client-protocol orders, and verifies reports, account state, and the audit rows that reach kunlun-data. Covers fan-out, A-share partial fills and replace rejection, lossless duplicate-free reply/order restarts, and per-market halt/resume; through the gateway, SDK reconnect with backfill after a gateway restart, a non-retryable login rejection that ends reconnecting, and SDK dedup across order and reply restarts; positions and PnL at five levels against hand-computed figures, restarts, the order flow while position is down, missed reports read back from reply's FIX log, quotes from a file, every position record in the database (the figures and drawdowns of `position_pnl` equal to `/admin/pnl`), and SDK position queries through the gateway equal to position's admin figures; market data (`quote_flows`): bar-driven A-share fills up to the bar volume across quote and order restarts, position marks from pushed bars, SDK market-data subscriptions through the gateway that follow the connections and come back after a gateway restart (these use a stand-in quote service), and bar pages through the gateway from the bars the real kunlun-quote stored; the off-hours queue (`queue_flows`): A-share orders queued on a Wednesday evening, one canceled in the queue, account restarted while the other waits, and the 09:29 release through risk to order, accepted and filled on both sessions of the account; the trading calendar (`calendar_flows`): kunlun-quote imports the holiday file, upgrades its year from a stand-in SSE site agreeing with a stand-in SZSE site, and after a new year's notice is published applies that year and pushes it over K30 and K19, so account moves an order queued for 1 January to the next trading day, and a restarted account keeps it there from its cache with quote stopped, while kunlun-system's `calendar.status` (K31) shows quote's version to an admin and a manager and answers E6103 once quote is stopped, and its `quote.fetch_status` (K31) shows quote's fetch status to the admin and refuses the manager; the clients' trading targets (`target_flows`): an SDK client sets a target through the gateway and position answers it, measures it against the day's fills (targets query, and the cash query equal to `/admin/funding`), answers a stale version with 5013 and the same change again as a replay, keeps it across a position restart, and exports every change once to `position_target_event`; another connection of the account sees an order waiting in account's off-hours queue in its `Query Orders` answer; with `[targets] enabled = false` a target change and the targets query answer 4004 while the cash query is answered; manager functions through the gateway (`manager_flows`: users, funds, accounts and their rows in the system store; `directory_flows`: a new account trades after the next publication; `bank_flows`: an allocation booked by position and a recall applied in part; `pnl_flows`: fund PnL within the manager's funds and E6102 while position is down, and the max drawdown across a day: a round opened, the day rolled by a report of the next date, a falling price, the position flat and bought again, with the drawdown answers through the gateway (query kind 5 argument 3, kind 6 argument 1) at the row's own price equal to position's admin rows, the manager's `pnl.account_detail`, the end-of-day lines, and kunlun-data's `position_pnl` rows (final and live), unchanged across a position restart; `outage_flows`: kunlun-system's launcher restarts a crashed kunlun-data while a manager's write waits in the SDK's retry queue and an emergency suspension reaches dispatch and account, then the suspension is written first and the write goes through once); the risk control (`risk_flows`): A-shares enforced against the day's baseline (the day limit set to 50% through `risk.set_limit`, refusals 5015–5019 with their texts, a sell fill that frees no quota, a queued order refused at its release after the limit is lowered, the plan equal across an account restart, the `risk` publication carrying only the trading view, and the rows of `risk_baseline` and `risk_setting_event`), FX enforced on margin in the quote currency (an opening order holding 5% of its notional, a closing fill freeing nothing, a market order refused, USDJPY refused without JPY cash, and an intraday allocation raising the limit through `system.funding_adj`), and both markets in shadow passing the orders they would refuse while their use counts; the cost split (`cost_flows`): positions with their rounds through the gateway (query kind 5 argument 2) equal to position's admin rows and stored on kunlun-data's symbol rows, kept across a position restart, and shares allocated and recalled at a cost basis (EC and LC at the basis, the recall's realized PnL in the cumulative realized PnL with `RECALL-` matches, `ACQ-{txn_seq}-1` batches, `pnl.fund` `transfer_pnl`, E4005 `cost_basis_required` without a basis, the fund total unchanged by the transfers); the instrument master (`instrument_flows`): the real kunlun-quote builds it from the recorded lists (`source = "file"`, `exdiv = "file"`) on a clock file, kunlun-data reads its SQLite file, an SDK client reads the pre-open version page by page through the gateway (`instruments_all`, kunlun-data's pages cut at 5 rows), an admin reads the same day with `instrument.days` and `instrument.list`, the 09:20 confirmation reaches the logged-in connection as market notice 6 and answers a page held to the older revision `changed`, the industries read at 16:30 reach the client as the day's next revision and stay in the next days' versions, the next trading days leave the newest three ready days, the example frames of client-v1 §10.21 match the encoders, and a gateway without `[instruments]` answers the request with 4004 and declares no `instruments` feature |
| MySQL (opt-in) | `cargo test -p kunlun-data --test mysql -- --include-ignored` with `KUNLUN_TEST_MYSQL_URL` set | kunlun-data store contract, migrations, retention, and spool replay against a real MySQL 8.4, and the system store (`system_store_writes_reads_and_replays_on_mysql`); `#[ignore]` by default |
| MySQL, market data (opt-in) | `cargo test -p kunlun-quote --test mysql -- --include-ignored mysql` with `KUNLUN_QUOTE_TEST_MYSQL_URL`; `cargo test -p kunlun-data --test bars_query -- --include-ignored mysql` and `cargo test -p kunlun-data --test instruments_query -- --include-ignored mysql` with `KUNLUN_TEST_MYSQL_URL` | kunlun-quote's store (migrations in `_quote_migrations`, conditional upserts, the trading calendar's insert-ignore rows, the instrument master's publication and retention, buffer replay) and kunlun-data's bar and instrument pages read across databases (`[bars]`/`[instruments] source = "mysql_cross_db"`; `KUNLUN_TEST_MYSQL_QUOTE_DB` names the quote database, by default the URL's own) |
| Static analysis | `cargo clippy --workspace --all-targets` | Expected: zero warnings |
| Licenses and sources | `cargo deny check licenses bans sources` | Enforces the `deny.toml` allowlist |

Common variations:

```powershell
cargo test -p kunlun-common                 # shared library
cargo test -p kunlun-order -p kunlun-sim-core -p kunlun-sim-fx -p kunlun-sim-cna
cargo test -p kunlun-dispatch --test e2e    # one integration-test target
cargo test -p kunlun-common -- --nocapture  # display test output
```

- Integration tests bind port 0 or randomly available ports, can run in parallel, and do not conflict with locally running services.
- No test reaches the Internet: kunlun-quote is tested with recorded answers of its data sources (Tencent, Eastmoney,
  Sina: `services/quote/tests/fixtures/`), scripted sources (chains of three with `tests/chain.rs`), bar files, and
  loopback HTTP stubs; its instrument master with hand-built answers of Eastmoney's list and ex-dividend
  endpoints and Sina's node list (`services/quote/tests/fixtures/instruments/`); its trading calendar with pages saved from the SSE and SZSE sites
  (`common/src/market/trading_calendar/fixtures/`; the 2027 notice there is fictional) served by loopback
  stand-ins (`kunlun_e2e::fake_exchange` in the e2e tests).
- `calendar_flows` runs quote and order on the real clock, and quote reads the annual notices of last year to next
  year, so the scenario (built on the 2026 notice and a fictional 2027 one) runs only while the Shanghai date is in
  2026 or 2027 and skips itself otherwise. It drives the crawler with `POST /admin/calendar/check`, since a startup
  run during the session waits until 15:30.
- The `quote_flows` scenarios run on the real clock and make their bars relative to the current Shanghai time; they
  skip themselves within 30 minutes of the Shanghai midnight, where their bars would belong to the next trading day.
- The cluster always writes position's `[targets]` (`ClusterOptions::position_targets`, `true` by default, with no
  holiday file), so every scenario runs with targets kept. `target_flows` also sets
  `ClusterOptions::position_all_day_cna`: position's `[markets.cna]` trades every day of the week without sessions, so
  the target day is always the Shanghai date, the day its fills are booked on. Its first four scenarios, which read
  the target day, skip themselves within 30 minutes of the Shanghai midnight; the other two run at any time.
- `risk_flows` sets `ClusterOptions::risk` (`RiskOptions::plan(cna, fx)`: account's `[risk]` with a mode per market;
  `None` by default, so the other scenarios run without the risk engine) and `share_transfers_all_day` (system's
  `stock_transfer_cutoff = "23:59"`, so shares allocated at any time reach position as the day's opening position,
  the baseline of the A-share levels and of the sellable quantity). The cluster has no previous trading day: a
  scenario funds the account with risk off, then turns risk on with `Cluster::set_risk` and restarts account, which
  opens the risk day from the directory it applied at startup.
- `queue_flows` moves only account's queue clock: the cluster starts account with `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE`
  naming a file of its temporary directory (`QueueOptions`, `Cluster::set_queue_clock`), while order fills with its
  instant engine on the real clock, so the scenario runs at any time of day. The account integration test
  `offhours_queue` uses the same hook against stub peers.
- The tasks' daily evaluation follows kunlun-system's tasks clock: a separate process reads it from the file named by
  `KUNLUN_SYSTEM_TASKS_CLOCK_FILE` (an RFC 3339 instant such as `2026-11-13T08:00:01+08:00`, read on every tick),
  and kunlun-system's own tests inject a `ManualClock` through `bootstrap::start_with`
  (`services/system/tests/tasks.rs`); `POST /admin/tasks/evaluate` runs an evaluation at once. Only the task logic
  follows that clock; the rows keep real times.
- `task_flows` sets `ClusterOptions::tasks_clock` (with `manager` and `directory`): system's `[tasks]` is enabled and
  its clock file is moved with `Cluster::set_tasks_clock` over fixed dates. A manager assigns a task to two accounts of
  one fund, both trading sessions receive notification 7 and read it with query kind 11, the morning evaluation judges
  each account from the day-open figures (shares moved in from the fund's bank and the quotes file's previous close),
  a substantive change reopens an achieved account under a new revision, the day after the deadline closes the task,
  and removing it takes it out of kind 11 while its revisions and evaluations stay in kunlun-data. Position's day
  roll is not driven by the cluster, so a fill counting from the next day-open is checked on a dev host.
- The instrument master's schedule follows its own clock: a separate kunlun-quote process reads it from the file named
  by `KUNLUN_QUOTE_INSTRUMENTS_CLOCK_FILE` (an RFC 3339 instant, read at least every 200 ms), while bars, the calendar
  and every other part keep the system clock; kunlun-quote's own tests inject a `Clock` through `app::Deps`
  (`instruments_clock`) or into `JobParts`. `instrument_flows` sets `ClusterOptions::instruments`
  (`InstrumentOptions`: the clock's start and kunlun-data's `max_rows`, with `quote`): kunlun-quote reads a copy of the
  recorded lists (`Cluster::instruments_dir`), kunlun-data reads its SQLite file, the gateway serves `[instruments]`
  with `[market]` pointed at the cluster's kunlun-quote, and `Cluster::set_instruments_clock` moves the schedule over
  fixed dates of the development holiday file, so the scenario runs at any time of day.
- The manager scenarios use `ClusterOptions::manager` (system's store, manager listener and administration
  interface, the gateway's `[manager]`), `directory` (the daily directory and its consumers), `launcher_data`
  (kunlun-system's launcher starts kunlun-data and restarts it after `Cluster::crash_launched_data`), and
  `emergency` (the emergency journal); `Cluster::manager_client` logs in through the gateway with
  `kunlun-manager-client`, and `Cluster::system_rows` reads the system store's SQLite file.
- On machines with little memory, compiling every test binary of a crate at once may fail ("paging file is too
  small" on Windows): pass `-j 4` to `cargo test` and set `CARGO_BUILD_JOBS=4` for the e2e build of the services.
- On its first run, `kunlun-e2e` builds all services with `cargo build --bins` in the shared target directory. Set `KUNLUN_E2E_SKIP_BUILD=1` to skip an existing build. Tests run serially; child logs go under `logs/` in the test's temporary directory. Failed tests retain that directory and print its path. The e2e gateway uses a server certificate issued by a CA generated for each cluster, so clients keep trusting it across gateway restarts.
- Tests never read secrets from the repository: tests that load `configs/dev/clients.toml` generate their own
  password hashes at runtime and hand them to the spawned services through a temporary env file
  (`KUNLUN_ENV_FILE`). The e2e cluster generates its own `clients.toml` at runtime and copies only
  `configs/dev/instruments.toml`. A developer's `.env` or exported variables do not affect them.
- The MySQL tests of kunlun-data need a disposable database and an account that may create and drop tables in it
  (for example `kunlun_test` on the test server of [`deploy/mysql/`](../deploy/mysql/README.md)). Set the URL in
  the shell only, never in a file:

  ```powershell
  $env:KUNLUN_TEST_MYSQL_URL = 'mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required'
  cargo test -p kunlun-data --test mysql -- --include-ignored
  ```

  ```bash
  KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required' \
    cargo test -p kunlun-data --test mysql -- --include-ignored
  ```

  The tests run serially and empty the tables before each check. Throughput measurements are separate:
  `cargo test -p kunlun-data --test throughput -- --ignored --nocapture` (`sqlite`, or `mysql` with the URL set).
- The MySQL tests of kunlun-quote create and empty the quote tables in the database of `KUNLUN_QUOTE_TEST_MYSQL_URL`
  (a disposable one, for example the same `kunlun_test`):

  ```bash
  KUNLUN_QUOTE_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required' \
    cargo test -p kunlun-quote --test mysql -- --include-ignored mysql
  ```
- Windows can check Linux compilation with `cargo check -p kunlun-common --target x86_64-unknown-linux-gnu`. Other crates depend on `ring` and need a Linux C cross-compiler, so use `build-release.ps1 -Docker` or build on Linux.

## 4. Start All Services Locally

### 4.0 Create `.env`

Host addresses and client secrets are not stored in `configs/`. The configs reference them as `${NAME}`
and the services read the values from the git-ignored `.env` in the repository root (or from the process
environment, which takes precedence). Details: [configuration.md §1.8](configuration.md#18-environment-variables-and-env).

On a single development machine only the database password, the ClOrdID key, and the first manager-app admin's
password hash are needed; every host address defaults to `127.0.0.1`, and kunlun-quote keeps its store in a local SQLite file
(`KUNLUN_QUOTE_DB_BACKEND=sqlite`, the template value). The quickest way is to let `kunlun-secret` write a complete
`.env`: it asks for one password (twice, without echo), hashes it into the first manager-app admin's
`KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH`, and generates `KUNLUN_DB_PASSWORD`, `KUNLUN_QUOTE_DB_PASSWORD` and
`KUNLUN_SYSTEM_DB_PASSWORD` (used only with a MySQL store), and `KUNLUN_CLORDID_KEY`. The sample accounts get their
passwords in the manager app (§5).

```powershell
cargo build -p kunlun-secret
& "$env:CARGO_TARGET_DIR/debug/kunlun-secret.exe" env-example --fill --output .env
```

```bash
cargo build -p kunlun-secret
target/debug/kunlun-secret env-example --fill --output .env
```

To fill the values by hand instead, copy `.env.example` to `.env` and replace each placeholder with the
output of `kunlun-secret hash-password` (keep the single quotes; argon2 hashes contain `$`),
`kunlun-secret db-password`, or `kunlun-secret clordid-key`.

The template selects SQLite (`KUNLUN_DB_BACKEND=sqlite`, the file `data/data/kunlun.sqlite3`), so a single machine
needs no database server; `KUNLUN_DB_BACKEND=mysql` points kunlun-data at a MySQL server (§4.3).

Without `.env`, gateway, order, reply, dispatch and system still start, but kunlun-data stops at startup for the
missing `KUNLUN_DB_PASSWORD`, with an error such as
`configs/dev/data/data.toml: missing environment variables: KUNLUN_DB_PASSWORD; set them in .env (see .env.example)`,
and account needs `KUNLUN_CLORDID_KEY` (64 hex characters) and exits with code 2 when it is missing or malformed.
Without `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` kunlun-system creates no manager-app admin.

`start-all.ps1`, `start-all.sh` and the per-host scripts (`start-gateway-host.sh`, `start-proxy-host.sh`) load `.env`
(or `$KUNLUN_ENV_FILE`) before starting the services. For the two-host layout set the host variables in
each machine's `.env` (see [deployment.md](deployment.md)).

### 4.1 Start and stop

The `configs/dev/` configuration assumes all services share one host and communicate over loopback. Startup scripts launch in the order Trading Platform host → Middle Office host → Gateway host and wait for ports:

```powershell
.\scripts\dev\start-all.ps1 -Build          # build, then start (debug)
.\scripts\dev\start-all.ps1 -Release        # use the release build
.\scripts\dev\stop-all.ps1
```

```bash
scripts/dev/start-all.sh --build
scripts/dev/stop-all.sh
```

| Order | Service | Ports Awaited |
|---|---|---|
| 1 | quote (order, position, and gateway subscribe to it; account follows its trading calendar) | 9130, 9131 |
| 2 | order | 9999 |
| 3 | system (manager listener 7778, admin interface 7779, client-update listener 7780 serving `updates/trading-app`; launcher starts data, position, account, dispatch, then reply) | 7777, 7778, 7779, 7780 → 9110, 9111 → 9120, 9121 → 9101 → 9102, 8080 → 4880 |
| 4 | gateway (8888 and its backup ports 8889, 8890, `[gateway] backup_ports`; every port must be free, which the preflight check verifies) | 8888, 8889, 8890 |

- Logs: `logs/<svc>.log`, plus `logs/<svc>.stderr.log` on Windows. The previous log becomes `*.prev.log`. system launches data, position, account, dispatch, and reply, so their output joins `logs/system.log`. PIDs live under `logs/pids/`.
- Persistent data: `data/` for account WALs, order journals, system ranges, kunlun-data's SQLite file, spool, and dead letters (`data/data/`), kunlun-position's WAL, snapshots, end-of-day exports, and dead letters (`data/position/`), kunlun-quote's start counter, store of subscriptions, bars, and trading calendar, and calendar files (`data/quote/`), the calendars cached by order and account (`data/order/calendar/`, `data/account/calendar/`), and account's risk engines (`data/account/risk/`); reply FIX logs and related files under `logs/{UTC date}/` (position reads them back).
- gateway development CA certificate: `logs/gateway-dev-ca.pem`.
- The per-host scripts start the same groups on two machines: `start-gateway-host.sh` runs quote, order, and gateway
  (waiting for 9130 before order), `start-proxy-host.sh` the launcher group; `prepare-host.sh <gateway|proxy|all>`
  updates the checkout and builds what a host needs; `start-quote.sh` / `stop-quote.sh` start and stop quote alone.
- To disable the launcher, copy the configuration directory, set `[launcher] enabled = false` in `system.toml`, select it with `-ConfigDir` / `--config-dir`, and add `-Separate` / `--separate`. The scripts then start data, position, account, dispatch, and reply themselves, in that order, and stop them in reverse order.
- On Windows, `stop-all.ps1` forcibly terminates services because it cannot send an interceptable termination signal to another console. WALs, journals, and range records recover after restart. To observe graceful shutdown, run each service in a foreground terminal and press Ctrl+C:

  ```powershell
  & "$env:CARGO_TARGET_DIR/debug/kunlun-order.exe" --config configs/dev/order/order.toml
  ```

- To reset state, stop every service and delete the entire `data/` directory. **Do not delete only part of it**. For example, deleting only `data/system/` restarts order_id allocation from the beginning, colliding with current-day IDs in the order journal and causing new orders to be ignored as replays.

### 4.2 Three-Host Simulation

To validate cross-host configuration and firewall isolation, use Docker Compose to simulate the Gateway host, the Middle Office host, and the Trading Platform host with three containers; see
[`deploy/compose/README.md`](../deploy/compose/README.md).

### 4.3 kunlun-data locally

kunlun-data is the only service that talks to the database. For development, SQLite needs no server: it is the
backend of the template and of `.env.example`; keep any value in `KUNLUN_DB_PASSWORD`, which the config always
requires:

```dotenv
KUNLUN_DB_BACKEND=sqlite
KUNLUN_DB_PASSWORD='any-value'
```

```powershell
cargo run -p kunlun-data -- --config configs/dev/data/data.toml            # alone, without the launcher
cargo run -p kunlun-data -- db-check --config configs/dev/data/data.toml   # print database facts and exit
curl.exe -s http://127.0.0.1:9111/ready                                    # database, writer, and spool state
```

- The SQLite file, spool, and dead letters live under `data/data/` (`kunlun.sqlite3`, `spool/`, `dead-letter/`).
  The file and the tables are created on first start.
- account and dispatch report to `127.0.0.1:9110` (`[data_log] enabled = true` in `configs/dev`). Audit records
  then land in `audit_event` as well as in account's JSON Lines files. Without kunlun-data they keep running and
  only log throttled `[data_log]` warnings.
- With `KUNLUN_DB_BACKEND=mysql`, point `KUNLUN_DB_HOST` and the other `KUNLUN_DB_*` variables at a MySQL 8.4
  server; [`deploy/mysql/README.md`](../deploy/mysql/README.md) sets one up with Docker Compose. `db-check` then shows the
  server version, `time_zone` (`+00:00`), `require_secure_transport`, and the TLS cipher.
- The embedded migrations must match the database: a SQLite file created by a binary with a different migration
  (checksum mismatch) stops kunlun-data with exit code 6. In development, stop it and delete `data/data/kunlun.sqlite3`.

### 4.4 kunlun-quote locally

kunlun-quote (`configs/dev/quote/quote.toml`) serves 5-minute A-share bars to its subscribers: order (`order-cna`),
position (`position`), and the gateway (`gateway`). It also keeps the A-share trading calendar and pushes it to order
and to account (`account`, K30). The template works offline: the bars come from the recorded files in
`configs/dev/quote/bars_fixture/` (`kind = "file"`; `000001` on 2026-10-29 and 2026-10-30), the instrument master
from the recorded lists in `configs/dev/quote/instruments_fixture/`, and the calendar from
`configs/dev/quote/cna_holidays.txt`; nothing in the cluster reaches the Internet.

```powershell
cargo run -p kunlun-quote -- --config configs/dev/quote/quote.toml                     # alone
cargo run -p kunlun-quote -- --probe-only --symbol 000001                              # one request to each source, then exit
cargo run -p kunlun-quote -- db-check --config configs/dev/quote/quote.toml            # store facts, exit 0 when usable
cargo run -p kunlun-quote -- subs list --config configs/dev/quote/quote.toml           # stored subscriptions per subscriber
curl.exe -s http://127.0.0.1:9131/ready
curl.exe -s http://127.0.0.1:9131/admin/subscriptions                                   # subscribers, symbols, sessions
curl.exe -s "http://127.0.0.1:9131/admin/bars?symbol=000001"                           # bars in memory and their rev
curl.exe -s http://127.0.0.1:9131/admin/calendar                                        # trading calendar: years, pending, runs, alerts
```

- **Live data.** To fetch live bars, copy `configs/dev` to a directory of your own, configure the HTTP sources there
  (`configs/examples/quote-cn-vendors.toml` shows the sections with placeholders: kunlun ships no endpoint), point
  `KUNLUN_CONFIG_DIR` at it, and build with the vendor adapters when you use them
  (`KUNLUN_CARGO_FEATURES=kunlun-quote/cn-vendor-sources` in `.env`, which `start-all -Build` / `--build` passes to
  cargo; or `cargo build -p kunlun-quote --features cn-vendor-sources`). Read
  [deployment, Data sources](deployment.md#data-sources) first. A build without the feature refuses a configuration
  that names a vendor source, and every HTTP source refuses to start without its `base_url`.
- `--probe-only` sends one request to each source of the chain, and prints for each the outcome, the latency, the
  source's clock and its skew from the local clock, and the bars; it exits 0 only when bars came back from every
  source. With HTTP sources keep requests few: the schedule never sends more than one per second.
- After switching the sources of a store that already holds bars, stop the service and run
  `kunlun-quote bars-reset --yes` so that the next start fetches the history from the chain, or
  `kunlun-quote bars-refetch --dry-run`, then `--yes`, to rewrite the bars of another source
  ([configuration §14](configuration.md)).
- The after-close revision (`[markets.cna.revise]`) is off in the template: with it on (and
  `[markets.cna.source.sse] base_url` set) the service asks the exchange at 15:20 on trading days for the day's bars of
  the Shanghai symbols and makes them the exchange's; `GET http://127.0.0.1:9131/admin/fetch` shows `revise`
  ([configuration §14.18](configuration.md)).
- The store is `data/quote/quote.sqlite3` unless `.env` sets `KUNLUN_QUOTE_DB_BACKEND=mysql` with the
  `KUNLUN_QUOTE_DB_*` connection ([`deploy/mysql/README.md`](../deploy/mysql/README.md)); `kunlun-quote db-copy` copies
  the SQLite store into MySQL. Subscriptions are stored and last until their subscriber removes them, so a restart
  resumes fetching at once.
- **Trading calendar.** `[calendar] enabled = true` with `crawl = false` in the dev template: at its first start quote
  imports each year of `configs/dev/quote/cna_holidays.txt` (one `YYYY-MM-DD` per line) into its store and serves it;
  `POST /admin/calendar/import` adds a year. With `crawl = true` and the calendar sites configured it also crawls the
  SSE holiday notices and the SZSE month calendar on its schedule: a startup run 5 minutes after each start while this
  year, or from November on next year, has no applied version, and runs at 20:30 on the first of the month and daily
  from 10 December until next year is applied ([configuration §14.15](configuration.md#1415-calendar-a-share-trading-calendar);
  `POST /admin/calendar/check` runs the crawler now). order and account (`[calendar] source = "quote"`) follow it and
  cache it under `data/order/calendar/` and `data/account/calendar/`; the holiday file covers only the years the
  calendar does not.
- Deleting `data/` (§4.1) with the SQLite store also deletes the calendar's versions; the next start imports the
  holiday file again and numbers the calendar from 1, and order and account take it whatever its version.
- A-share orders in `configs/dev` use `[engine.cna] fill_mode = "instant"`: a limit order fills at its limit price on
  acknowledgment (a market order needs a reference price, `[engine.cna.reference_prices]`, and is refused without
  one). The recorded bars are of past days, so the bar-driven mode would not fill; with live bars set
  `fill_mode = "quote_bar"`: a Day limit order then fills on complete 5-minute bars that started after it was accepted
  and touch the limit (buy `low ≤ limit`, sell `high ≥ limit`), at the bar's open when that is better than the limit,
  otherwise at the limit, up to the bar's volume; new orders are accepted from 09:15 to 14:55 Shanghai time on trading
  days, and open Day orders expire at the close. FX orders keep the instant simulation at any time. In both modes,
  outside 09:29–14:55 Shanghai time on trading days (weekends and holidays included) account's off-hours queue keeps
  A-share orders and sends them to order at 09:29 of the next trading day (§4.5).
- Bar pages (CLI `bars`, the trading App's chart) come from kunlun-data, which reads kunlun-quote's bars. The dev
  `data.toml` reads kunlun-quote's SQLite file on the same machine (`[bars] source = "sqlite_file"`, read-only, the
  `KUNLUN_QUOTE_DB_SQLITE_PATH` both use); with both services on one MySQL server set `source = "mysql_cross_db"`.
  Otherwise pages answer `unavailable`.
- **Instrument master.** `[markets.cna.instruments] enabled = true` in the dev template, from the recorded lists
  (`source = "file"`, `fallback = "none"`, `exdiv = "file"`, `min_rows = 10`; 16 shares of the four boards): on trading
  days quote publishes the A-share instrument master at 08:00 (at once when it starts later without one), confirms it
  at 09:20, and keeps three ready days ([configuration §14.17](configuration.md)).
  `curl.exe -s http://127.0.0.1:9131/admin/instruments` shows the days; `cargo run -p kunlun-quote -- instruments fetch
  --force` publishes one now, also on a weekend. The dev `data.toml` reads it like the bars (`[instruments] source =
  "sqlite_file"`), and the dev gateway serves it (`[instruments]`): `kunlun-cli`'s `instruments`, `kunlun-cli manager
  instrument days|list`, the trading App's `商品` columns and the manager-app's `商品档` page read it.

### 4.5 Off-hours order queue locally

`configs/dev/account/account.toml` enables account's off-hours queue for A shares (`[offhours_queue]`,
[configuration §4.13](configuration.md#413-offhours_queue-off-hours-order-queue)): on trading days orders from 09:29 to
14:55 Shanghai time go to order at once; before 09:29, from 14:55, and on weekends and holidays they wait in account
and are released, in arrival order, at 09:29 of the next trading day. The holidays are kunlun-quote's trading calendar,
received over K30 (`[calendar] source = "quote"`), with `configs/dev/quote/cna_holidays.txt` for the years the calendar
does not cover; a new calendar moves waiting orders off a day it closes at once. Only day limit orders wait; IOC, FOK, and market orders are rejected with `5009`.

- **What the clients show.** kunlun-cli prints `<< STATUS [QUEUED until 2026-11-05 09:29:00 +08:00 (day 20261105)] ...
  39=A` for the queued order, `[CANCELED IN QUEUE]` after a cancel, and the release's `39=0 text="accepted"` with
  `ref=0` (every later status goes to every session of the account), followed by the order's reports; the trading App
  shows the order as `中台收单` (hover: the time it is sent). A cancel of a waiting order is answered by the `'4'` status alone, without a
  FIX `150=4`; A-share replaces are refused with `5008`, as after the open.
- **Inspect.** The summary's `offhours_queue` part shows each market's `state` (`queueing`, `direct`, `draining`,
  `blocked`), `depth`, `next_release`, `last_release`, and holidays (`holidays.calendar`: the calendar's `version`,
  `years`, `origin`, `link_up`); `type=queue` lists the waiting orders:

  ```powershell
  curl.exe -s "http://127.0.0.1:9100/admin/query?type=summary"
  curl.exe -s "http://127.0.0.1:9100/admin/query?type=queue&market=cna"
  curl.exe -s -X POST "http://127.0.0.1:9100/admin/queue/release?market=cna"     # inside the direct interval only, else 409
  curl.exe -s -X POST "http://127.0.0.1:9100/admin/queue/expire?order_id=<id>"   # expire one waiting order
  curl.exe -s -X POST "http://127.0.0.1:9100/admin/queue/reload"                 # read the holiday file again (merged with the calendar)
  ```

  The account log (`logs/system.log` under the launcher) shows `account.queue: order.queued`, `release.start`, and
  `release.done released=… last.at=…`.
- **Store.** Waiting orders live in `data/account/queue/offhours.wal` and survive restarts and the service-day
  rollover. Deleting `data/` (§4.1) empties the queue with everything else; never delete only that file while orders
  wait, or they stay `PendingNew` in the order cache. `[offhours_queue] enabled = false` sends every order straight to
  order; empty the queue before switching it off.
- **Trying the release during the day.** Move the A-share window a few minutes ahead in a copy of the account
  configuration (or temporarily in `configs/dev/account/account.toml`) and restart account; for example at 10:05:

  ```toml
  [offhours_queue.markets.cna]
  windows = [{ open = "10:15", until = "14:55" }]     # releases at 10:14, before the 10:15 open
  ```

  1. Send an A-share day limit order (`buy 600519 100 1688.00`): it is queued with `release_at=…T10:14:00+08:00`
     and `type=queue` lists it.
  2. Restart account (on one machine `stop-all` and `start-all`): `type=queue` still lists it.
  3. Send a second order and cancel it: `[CANCELED IN QUEUE]`, and nothing reaches order.
  4. At 10:14 the log shows `release.start` and `release.done`; order's journal shows the acceptance at 10:14:xx,
     and with `fill_mode = "quote_bar"` an order whose limit the 10:15–10:20 bar reaches fills on that bar
     (TransactTime 10:20).
  5. Put the default window (`open = "09:30"`) back and restart account.

  The window's release and `until` must stay inside order's `entry_window` (09:15–14:55), or order rejects the
  released orders with `5009`. On the two-host layout (§4.1: `start-gateway-host.sh` on the order host,
  `start-proxy-host.sh` on the host of the launcher group) edit the account configuration of the launcher host, restart its launcher group, and
  check `chronyc tracking` on both hosts first: the release follows the account host's clock, the first bar the
  order meets follows the order host's.
- **Moving the queue's clock.** For scripted checks account reads the queue's time from a file when
  `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` names one: an RFC 3339 instant such as `2026-11-05T09:29:00+08:00`, standing
  still until the file changes ([configuration §1.5](configuration.md#15-environment-variables)). Only the queue's
  decisions follow it (the summary shows `clock = "file:<path>"`); order keeps the real clock, so pair it with an
  order configuration that accepts orders at any time (`fill_mode = "instant"`), as the e2e test `queue_flows` does.
  Unset it afterwards.

### 4.6 Manager functions locally

`start-all` runs kunlun-system with its store, manager listener (7778), directory, and administration interface
(7779); the launcher starts kunlun-data, whose system store keeps the manager state in
`data/data/system.sqlite3` (`KUNLUN_SYSTEM_DB_BACKEND=sqlite`, the template value). On its first start kunlun-system
imports `configs/dev/clients.toml` and publishes it to dispatch, account and position.

1. The first admin `admin` comes from `KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH` in `.env`. `kunlun-secret env-example
   --fill` sets it to the hash of the password you entered; otherwise add it by hand (single quotes):
   `kunlun-secret hash-password`.
2. From a shell on the same machine, directly on 7778 or through the gateway:

   ```powershell
   $exe = "$env:CARGO_TARGET_DIR/debug/kunlun-cli.exe"
   & $exe manager --direct 127.0.0.1:7778 --user admin whoami
   & $exe manager --direct 127.0.0.1:7778 fund create B001 "Fund one" --manager mgr01
   & $exe manager --direct 127.0.0.1:7778 account create B001 "Client one" --markets cna,fx
   & $exe manager --ca logs\gateway-dev-ca.pem pnl fund
   ```

   The password comes from `--password`, `KUNLUN_MANAGER_PASSWORD`, or standard input; a create without a password
   prints a one-time password once. `kunlun-cli manager --help` lists every command (funds, users, accounts,
   banks, transfers, ledger, PnL, risk settings, tasks, trading calendar status, store status, audit).

   `pnl account-detail <account> [--market cna|fx] [--ccy CNY]` prints the account's rows, its symbols, lots and
   cash. The symbols table has `AVG_COST` (the established cost: FIFO cost of the open lots, fee and tax included,
   per share), then `LC` (the liquidation cost of the running round: its closes net of their fee and tax, per
   share), `SINCE` (the trading day the round started, `0` for a position held before tracking started, `-` while
   flat), and `ENDED_LC` (the liquidation cost of a round that ended on the trading day); a cost that does not
   exist (a flat position, a round that closed nothing, no round ended), or that a position service without rounds
   does not send, prints as `0`.

   The rows of `pnl fund` and `pnl accounts`, and the account and symbol rows of `pnl account-detail`, show the max
   drawdown (最大回撤) and recovery factor (恢复因子) of the node's P&L to date as the manager-app shows them, after
   `CUM_REALIZED` (before the bank transfer PnL of `pnl fund`; last on the symbol rows): `MDD` (the max drawdown
   amount at the row's mark), `MDD_PCT` (it over the row's `mdd_capital`, the deposits of the account or of the
   fund's accounts; `-` without deposits above zero), `RF` (the P&L since the window started over `MDD`, `0.00` when
   `MDD_PCT` shows `0.00%`), and `DD_SINCE` (the trading day the window started: a position's running round, an
   account's or a fund's first close). A flat position whose round ended on the day shows `0`, `0.00%`, `0.00`; a row
   without a window (a held position until its next close, or a position service without drawdowns) shows `-`.
   `--json` prints kunlun-system's answer as it is, with `lc`, `lc_qty`, `lc_amt`, `lc_fee`, `lc_tax`,
   `round_since_day`, `ended_lc`, `ended_qty`, `ended_mdd`, and `ended_round_pnl` on the symbol rows and
   `dd_since_day`, `dd_base`, `dd_peak`, `mdd`, and `mdd_capital` on the rows of every level
   ([internal protocols §19](protocols/internal.md#19-k27-system--position-pnl-lots-cash)).

   One fund's day as the manager-app's dashboard reads it, its ended days, and the ended days of one of its accounts:

   ```powershell
   & $exe manager --ca logs\gateway-dev-ca.pem pnl board A001 [--market cna] [--ccy CNY] [--all]
   & $exe manager --ca logs\gateway-dev-ca.pem pnl days A001 [--market cna] [--ccy CNY] [--from 20261105] [--to 20261124]
   & $exe manager --ca logs\gateway-dev-ca.pem pnl account-days A0010000004 [--market cna] [--ccy CNY] [--from 20261105] [--to 20261124]
   ```

   `pnl board` (`pnl.fund_board`) prints three tables: `fund:` the fund rows with the columns of `pnl fund` and the
   day summary (`CASH`, `INTRADAY_REALIZED`, `INTRADAY_UNREALIZED`, `SESSION` `1`/`0`), `cash:` the cash of the
   fund's accounts added up per currency (`CCY ACCOUNTS TRANSFERS FLOWS CASH`), and `symbols:` the symbol rows with the
   columns of `pnl account-detail` after their `ACCOUNT`: the active tracks (a quantity, a fill, a fee or a tax on the
   day, or a round that ended on it), every track with `--all`; then `== symbols=… session=cna:1`. `pnl days`
   (`pnl.fund_days`) prints one row per ended calendar day, weekends and holidays included (`SESSION` `0`): `DAY
   SESSION REV ACCOUNTS CARRY TRADING DAY_NET REALIZED UNREALIZED MARKET_VALUE CUM_REALIZED INTRADAY_REALIZED
   INTRADAY_UNREALIZED TRANSFERS FLOWS CASH MDD MDD_CAPITAL TRANSFER_PNL_DAY TRANSFER_PNL_CUM DERIVED`, `-` where a day
   has no value. `DERIVED` lists the parts of a day stored without a day summary that were worked out
   (`market_value`, `intraday`, `flows`, `transfers`) and the checks that failed (`cash_mismatch`,
   `transfers_mismatch`); a `check:` table then shows each account's derived flows and ledger transfers next to
   kunlun-position's cash of today (`ACCOUNT FLOWS POSITION_FLOWS TRANSFERS POSITION_TRANSFERS`) with `== check
   flows_match=… transfers_match=…`. `--to` defaults to the day before today, `--from` to three years before `--to`
   (at most three years; E4005 beyond). `pnl account-days` (`pnl.account_days`) prints one account's days with the same
   options and columns, from the account's own rows (`ACCOUNTS`, `TRANSFER_PNL_DAY` and `TRANSFER_PNL_CUM` show `-`:
   the bank transfer PnL belongs to the fund), `account=` in the `== days=…` line, and a `check:` table of that account
   alone. The column names stay English and do not follow the manager-app's labels.

   Transfers between a fund's bank and its accounts ([client-v1 §11.5](protocols/client-v1.md#115-operations)); a
   transfer of shares names its cost basis (成本计价) with `--cost-basis`, a transfer of cash takes none:

   ```powershell
   & $exe manager --direct 127.0.0.1:7778 transfer allocate B0010000001 --ccy CNY --amount 50000000 --reason monthly
   & $exe manager --direct 127.0.0.1:7778 transfer allocate B0010000001 --symbol 600519 --qty 1000 --cost-basis 1688 --reason seed
   & $exe manager --direct 127.0.0.1:7778 transfer recall B0010000001 --symbol 600519 --qty 500 --cost-basis 1712.5
   & $exe manager --direct 127.0.0.1:7778 transfer list
   & $exe manager --direct 127.0.0.1:7778 pnl fund
   ```

   `--cost-basis` is a price per share in the trading currency, without fee or tax, above 0 with at most four decimals;
   it is required with `--symbol` (also with `--zeroing`) and refused with `--ccy`. kunlun-cli checks it before
   sending anything (a usage error, exit code 2), as kunlun-system does (E4005 `cost_basis_required`,
   `cost_basis_not_allowed`, `cost_basis_invalid`). `transfer list` shows `BASIS` (the cost basis) and `TRANSFER_PNL`
   (the bank transfer PnL once the transfer applied: basis × shares minus the cost of the bank batches that left for
   an allocation, 0 for a recall; `-` otherwise), `ledger list` the `TRANSFER_PNL` of the event that booked it, and a
   transfer result and `ledger get` print `basis_px` and `transfer_pnl`. `pnl fund` appends `TRANSFER_PNL_DAY` and
   `TRANSFER_PNL_CUM`, the fund's bank transfer PnL of the row's trading day and in all, on its A-share CNY row (`-`
   elsewhere, and from a kunlun-system that does not report them).

   Risk settings of the current risk day ([client-v1 §11.5](protocols/client-v1.md#115-operations)):

   ```powershell
   & $exe manager --direct 127.0.0.1:7778 risk list --fund A001 --ccy CNY
   & $exe manager --direct 127.0.0.1:7778 risk get A0010000001
   & $exe manager --direct 127.0.0.1:7778 risk set-limit A0010000001 --ccy CNY --pct 50 --reason "half today"
   & $exe manager --direct 127.0.0.1:7778 risk set-limit A0010000001 --ccy USD --amount 50000.00
   & $exe manager --direct 127.0.0.1:7778 risk set-level A0010000001 --market cna --symbol 000002 --lower 0 --upper 5000
   & $exe manager --direct 127.0.0.1:7778 risk set-level A0010000001 --market cna --symbol 600519 --lower -20% --upper +10%
   & $exe manager --direct 127.0.0.1:7778 risk reset A0010000001 --market cna --symbol 600519
   & $exe manager --direct 127.0.0.1:7778 risk history --account A0010000001
   ```

   `--pct` is a share of the pool's baseline cash (0–100, at most two decimals), `--amount` a decimal amount of the
   currency; a level is a signed percentage of the baseline position (`-50%`, `+20%`) or a signed quantity (shares for
   A-shares, base-currency units for FX), and `--lower` and `--upper` apply to every `--symbol` given. `reset` takes
   `--ccy` (repeatable), `--market` with or without `--symbol`, or `--all`. A write names the settings version it is
   based on: without `--version` kunlun-cli reads the current one first and notes `== risk account=… version=… (read
   with risk.get)` on standard error. The local cluster runs A-shares in `shadow` mode (`configs/dev/account/account.toml`):
   refusals are only logged (`account.risk: shadow.would_reject` in `logs/system.log` under the launcher), and `plan` in the trading CLI
   shows the figures.

   Tasks of the funds ([client-v1 §11.5](protocols/client-v1.md#115-operations)); they need `[tasks] enabled = true`
   in `configs/dev/system/system.toml` (off in the template, so every `task.*` answers E4004 `not_available`):

   ```powershell
   & $exe manager --direct 127.0.0.1:7778 task create --fund A001 --market cna --symbol 600519 --name 贵州茅台 --qty '>=20000' --avg-cost '<=1650' --deadline 2026-11-20 --account A0010000001 --account A0010000002 --note "build in three days"
   & $exe manager --direct 127.0.0.1:7778 task list --fund A001 --state open
   & $exe manager --direct 127.0.0.1:7778 task get 12 --live
   & $exe manager --direct 127.0.0.1:7778 task update --task 12 --deadline 2026-11-25 --qty '>=25000' --add-account A0010000003
   & $exe manager --direct 127.0.0.1:7778 task remove --task 12 --account A0010000002 --reason "left the plan"
   & $exe manager --direct 127.0.0.1:7778 task history --task 12 --kind evals
   ```

   A goal is `>=v`, `<=v`, `≥v`, `≤v`, or `v` alone (quantity and value: at least; average cost: at most);
   `--value` is a decimal amount of the currency, `--qty` A-share shares in whole lots of 100. An update that names
   any goal replaces every goal. Without `--rev` an update or a removal reads the task first and notes
   `== task task_id=12 rev=3 (read with task.get)` on standard error. The evaluation runs at 08:00 Shanghai time;
   `curl -X POST http://127.0.0.1:7779/admin/tasks/evaluate` runs today's at once (only what today has not judged).
3. The manager-app (§2.2): `.\scripts\dev\run-manager.ps1 -Profile dev` stages `connection.env` (the dev profile:
   `127.0.0.1:8888`, backup ports 8889 and 8890) and `logs\gateway-dev-ca.pem` as `certs\ca.pem` next to
   `src-tauri\target\debug\kunlun-manager-app.exe` and starts `cargo tauri dev` (§2.3); run it again after a gateway
   restart, which changes the CA. For a direct connection pass a file of your own with
   `-ConnectionFile`, holding `KUNLUN_GATEWAY_ADDR=127.0.0.1:8888` and `KUNLUN_MANAGER_DIRECT_ADDR=127.0.0.1:7778`.
   Personal settings go into a `.env` next to the executable (or `--env-file`): `KUNLUN_MANAGER_USER=admin` and
   optionally `KUNLUN_GUI_LANG=zh-CN`.
4. A new account reaches dispatch and account with the next publication (08:00 Asia/Shanghai, or at once with
   **Publish now** in the App); then it logs in like the sample accounts.
5. To see an outage of kunlun-data: `taskkill /F /PID <pid of kunlun-data>` (the pid is in
   `http://127.0.0.1:7779/admin/launcher`). The launcher starts it again after 2 s; meanwhile manager writes are
   answered E6100 and retried with the same request id, and an admin can still suspend an account
   (`account emergency-suspend`, or `kunlun-system emergency suspend <account> --reason <text>` against 7779). Check
   `kunlun-system emergency status` and `curl.exe -s http://127.0.0.1:7779/ready`.

To start over, stop every service and delete `data/` as a whole (§4.1): the system store, the directory files of
dispatch, account and position, and the emergency journal belong together.

## 5. Development Sample Accounts

`configs/dev/clients.toml` contains public development samples and **must be used only for local development**:

| full_account | Status | Markets | Login Method |
|---|---|---|---|
| `A0010000001` | active | FX, China A-shares | Internet |
| `A0010000002` | active | FX, China A-shares | Internet |
| `A0010000003` | active | FX | Internet |
| `A0010000004` | active | China A-shares | Internet |
| `A0010000005` | suspended | FX, China A-shares | Disabled account: login is rejected with `2201`, for testing suspension flows |

- **Internet password**: none in the repository. kunlun-system imports these accounts once into a store without
  accounts, without passwords; log in to the manager app as the first admin (§4.0) and set one under 账户 → 重置交易密码,
  or run `kunlun-cli manager account reset-password <account> --new-password <pw>`. Logins are checked against
  kunlun-system's directory, so a store that already holds the accounts keeps their passwords.
- Sample instruments are in `configs/dev/instruments.toml`: `EURUSD`, `USDJPY`, `GBPUSD`, `600519`, `601318`, `000001`, and `300750`. order resolves unlisted instruments by symbol pattern.
- To add accounts or change passwords, use the manager app; accounts and passwords are kept by kunlun-system.

## 6. Submit Orders with the CLI

Exit codes: `0` success; `1` script failure from parse error, send failure, or `expect` timeout; `2` connection or login failure.

### 6.1 kunlun-cli (Internet through gateway TLS)

```powershell
$bin = "$env:CARGO_TARGET_DIR/debug"
& "$bin/kunlun-cli.exe" --account A0010000002 --ca logs/gateway-dev-ca.pem
```

| Option | Default | Description |
|---|---|---|
| `--addr` | `127.0.0.1:8888` | gateway address, `host:port`; the host is the TLS name and must be in the gateway certificate |
| `--backup-ports` | `8889,8890` | Backup ports of the gateway on the host of `--addr`, comma-separated (at most 4), tried in order while `--addr` cannot be connected to; `none` tries `--addr` alone. `== connected to …` names the address the login went through |
| `--account` | Required | full_account |
| `--password` | — | Uses `KUNLUN_PASSWORD` when omitted, then reads one line from standard input if still absent |
| `--ca` | — | Trusted CA PEM; development mode uses `logs/gateway-dev-ca.pem` |
| `--insecure-dev` | — | Skip server-certificate validation for local development only; either this or `--ca` is required |
| `--script` | — | Batch mode: execute the script line by line, then exit |
| `--linger-ms` | `500` | Milliseconds to continue receiving downstream messages after the script ends |
| `--show-heartbeat` | — | Also print the heartbeat round trip of each `ping` |
| `--reconnect` | off | Reconnect automatically after the connection is lost and fetch the reports missed meanwhile; without it the client stops at the first disconnect |

kunlun-cli is built on the client SDK (§7): the SDK handles TLS, login, heartbeats, report deduplication, and the optional reconnect.

### 6.2 Commands

The REPL and `--script` use the same syntax. Text after `#` is a comment; blank lines are ignored.

```text
buy  <symbol> <qty> <price|mkt> [market=fx|cna|auto] [tif=day|ioc|fok]
sell <symbol> <qty> <price|mkt> [market=...] [tif=...]
cancel  <order_id>
replace <order_id> px=<new price> | qty=<new quantity>
query orders | query order <order_id> | query since-seq <reply_seq> | query since-us <Unix microseconds>
query positions | positions            positions of the account with their rounds and drawdowns (answered by kunlun-position)
query pnl | pnl                        account PnL per market and currency with the account's drawdown
query order-pnls [order_id] | order-pnls [order_id]
                                       order PnL: the carry row and every order of today, or one order
query plan | plan                      the risk plan (answered by kunlun-account): risk day, market modes,
                                       the limit per currency, the inventory levels per symbol
query tasks | tasks                    the account's tasks (answered by kunlun-account): goals, deadline,
                                       status, and the newest daily judgement of each
md sub <symbol> [symbol ...]           subscribe A-share market data (the latest 5-minute bar)
md unsub <symbol> [symbol ...] | md unsub all
                                       unsubscribe some symbols or every symbol
md replace <symbol> [symbol ...]       make these symbols the whole subscription
md list                                symbols asked for and symbols the gateway confirmed
bars <symbol> from=<time> to=<time> [period=5m] [limit=N] [pages=N] [partial] [--utc]
                                       5-minute bars of the range, page by page
instruments [<code or prefix>] [day=YYYYMMDD] [all]
                                       the daily instrument master: rows of a code prefix, or every row with all
ping                                   send heartbeat
wait <ms>                              wait while continuing to print downstream messages
expect <login|exec|dup|status|reject|query|notify|md|md-result|md-notice|bars> [count=N] [timeout=ms]
                                       receive N more of this type since the previous matching expect; timeout fails the script
status | help | quit
```

- The server assigns every ClOrdID (FIX tag 11, 12 characters: `N` new order, `C` cancel, `R` replace); a client cannot choose one. Cancels and replaces name the original order by its `order_id`, which the `STATUS` acknowledgment and every report (tag 37) carry.
- Each sent request prints its `client_ref` (`ref=`); the `STATUS` or `REJECT` that answers the request carries the same value.
- Enter prices as decimal strings such as `1.08345`; `mkt` means market order.
- Command aliases: `b`, `s`, `c`, `r`, `q`.
- Position answers print one indented line per row with exact amounts (`day_pnl`, `carry`, `trading`, `fee`,
  `tax`, `day_net`, `realized`, `unrealized`, `value`, and the `cum_*` totals); `realized` and `unrealized`
  already include fee and tax. While kunlun-position is down they answer `status=6003(downstream_unavailable)`.
- `positions` asks query kind 5 with argument 3 ([client-v1 §5.4](protocols/client-v1.md#54-queryresponse-0x92)).
  Each position line shows its established cost `avg_cost=` and its round: `lc=` the liquidation cost of the
  running round, `since=` the trading day the round started (`0` for a position held before tracking started, `-`
  while flat), and `ended_lc=` the liquidation cost of a round that ended on the trading day, for example
  `… cost=170170 avg_cost=1701.7000 lc=1708.290000 since=20261030 ended_lc=0 avg_px=1700.0000 …`. A cost that
  does not exist (a flat position, a round that closed nothing, no round ended), or that a server without rounds
  does not send (a server that predates argument 3 answers with the plain positions), prints as `0`; `since=`
  prints `-` while flat.
- Under each position line a second line shows the round's max drawdown (最大回撤) and recovery factor (恢复因子),
  read at the row's own P&L to date (`cum_realized + unrealized` at the row's mark) with the functions
  kunlun-position uses: `mdd=` the max drawdown of the round, `mdd_pct=` it over the account's deposits in the row's
  currency, `rf=` the recovery factor (the round's P&L over the max drawdown; `0.00` when the max drawdown shows as
  `0.00%`), `dd_since=` the trading day the window started, `peak=` its highest P&L to date, `base=` the P&L to date
  at its start, and `ended_mdd=` the max drawdown of a round that ended on the trading day:

  ```text
  << QUERY request_id=3 status=0 last=true positions=1
       cna 600000 cash CNY day=20261124 qty=5000 … lc=10.293820 since=20261119 ended_lc=0 …
         mdd=6500 mdd_pct=0.65% rf=-0.16 dd_since=20261119 peak=5459.1 base=0 ended_mdd=-
  ```

  A flat position shows `mdd=0 mdd_pct=0.00% rf=0.00`. A figure that does not exist prints as `-`, never `0`: every
  figure of a held position not measured yet (its window starts at the next close) and of a server that predates
  the drawdowns, and `mdd_pct=` without deposits above zero in the row's currency.
- `pnl` asks query kind 6 with argument 1: each row ends with the account's drawdown in its market and currency,
  `rf=` over the P&L since the start day (`… cum_realized=1464.1 cum_fee=0 cum_tax=0 mdd=6500 mdd_pct=0.65% rf=-0.16
  dd_since=20261119`); `-` before the account's first close in that market and from a server without drawdowns.
- `positions` and `pnl` first read the cash (query kind 9, not printed and not counted by `expect query`): its
  `transfers` per currency are the deposits behind `mdd_pct=`. When it fails `mdd_pct=` prints `-` and the query is
  sent all the same.
- `plan` prints the risk plan's header (`plan day=2026-11-10 ready=1 synced_us=… version=8 markets=2 pools=1
  symbols=2`), one line per market (`cna mode=enforce ready=1`), one per currency (`CNY base=… limit_input=75%
  limit=… used=… remaining=… source=manager … markets=cna`), and one per symbol (`cna 600519 mode=enforce base=2000
  lower=1000 upper=3000 … qty_now=2300 wb=300 ws=0 buyable=400 can_sell=800 sellable=800 …`). A server without risk
  control answers `status=4004(unsupported_message)`. Risk refusals arrive as `STATUS` with codes 5015–5019 and the
  engine's `risk: …` text ([client-v1 §7.10](protocols/client-v1.md#710-risk-plan)).
- `tasks` prints the header (`tasks generation=1234 published_us=… last_eval_day=2026-11-12 count=2`), one line per
  task (`task=12 rev=3 cna 600519 name=贵州茅台 status=in_progress status_rev=3 goals=qty>=20000,avg_cost<=1650.00
  deadline=2026-11-15 last_trading_day=2026-11-13 judged_from=2026-11-12 changed=goals,deadline substantive=1
  prev=r2:… …`), and under a judged task its newest judgement (`eval day=2026-11-12 rev=2 status=in_progress late=0
  cost_exact=1 qty=12000 value=… avg_cost=… mark=1700.00(close) checks=qty:8000:unmet,avg_cost:19.592500:met`). A
  server that does not serve tasks (account without `[directory]`, or before its first publication) answers
  `status=4004(unsupported_message)`; Notification kind 7 (`tasks changed generation=… ids=…`) prints like any
  notification ([client-v1 §7.11](protocols/client-v1.md#711-tasks)).
- `md` subscriptions belong to the connection: they end when kunlun-cli exits, and with `--reconnect` the SDK
  subscribes them again after each login. Only A-shares have market data. A gateway without `[market]` answers
  `md` requests with `status=4004(unsupported_message)`.
- `bars` times are Shanghai time (`from="2026-11-02 09:30"`, quoted because of the space, or `2026-11-02T09:30`), or
  UTC with `--utc`; ranges are whole minutes and hold the bars lying wholly inside them. `period` takes seconds or
  `s`/`m`/`h`/`d` (only `5m` exists; others answer `unsupported_period`), `limit` the bars per page (0: the gateway's
  500), `pages` the most pages to read (200), and `partial` includes the bar still forming. Double quotes keep spaces
  inside one argument in every command.
- `instruments` reads the newest ready day of the instrument master (or `day=`) page by page and prints one
  `<< INSTRUMENT …` line per matching row (codes only, never `名称 (代码)`) and a summary (`== instruments day=… rev=…
  phase=… total=… today_status=… prices_current=… matched=…`); without a prefix only the summary, unless `all`. A
  gateway without the instrument master answers `4004` ([client-v1 §7.12](protocols/client-v1.md#712-instrument-master)).

### 6.3 Example Script

```text
# FX limit buy; wait for acceptance and fill
buy EURUSD 100000 1.08345 market=fx
expect status timeout=10000
expect exec timeout=10000
# China A-share order (100-share buy board lot); infer exchange from symbol
buy 600519 100 1688.00
expect exec timeout=10000
# Cancel order 2 (the order_id from its STATUS line), then query
cancel 2
query orders
# Positions and PnL, as booked by kunlun-position
positions
pnl
expect query count=3 timeout=10000
# Market data of 600519, then the day's 5-minute bars
md sub 600519
expect md-result timeout=10000
bars 600519 from="2026-11-02 09:30" to="2026-11-02 15:00"
```

```powershell
& "$bin/kunlun-cli.exe" --account A0010000001 --ca logs/gateway-dev-ca.pem --script .\my-orders.txt
```

### 6.4 Output and Deduplication

```text
<< LOGIN ok account=A0010000001 session_id=... text="..."
>> NEW ref=1 EURUSD 1 qty=100000 px=1.08345 market=fx tif=0
<< STATUS account=A0010000001 ref=1 order_id=1 clordid=Nrcrr9idbTdz 39=0 code=0 ...
<< EXEC reply_seq=1 fund=A001 account=0000001 34=1 150=F 39=2 order_id=1 clordid=Nrcrr9idbTdz EURUSD 1 qty=100000 ...
<< EXEC [DUPLICATE] [43=Y] reply_seq=... 49=KUNLUN-FX 56=KUNLUN-ORD 34=1 skipped
>> CANCEL ref=3 order_id=1
<< REJECT code=5012(order_already_closed) ref_type=0x11 ref=3 text="..."
>> MD SUB request_id=6 600519
<< MD RESULT request_id=6 status=0 active=600519 rejected=-
<< MD cna 600519 day=20261102 end_us=... O=1708.00 H=1712.50 L=1707.00 C=1710.00 vol=151254 final=1 prev_close=1700.00 fresh_until_us=... state=open
<< MD NOTICE kind=market_state market=cna state=break symbol=- until_us=... text=""
>> BARS 600519 from=2026-11-02 09:30 to=2026-11-02 15:00 tz=Asia/Shanghai period_s=300 limit=0 pages=200 partial=0
<< BARS page=1 request_id=7 result=ok bars=48 next_cursor=2026-11-02 15:00 has_more=0
     2026-11-02 09:35 O=... H=... L=... C=... vol=... final=1
== bars 600519 total=48 pages=1 result=ok end=complete next_cursor=2026-11-02 15:00
```

- `ref=` is the `client_ref` of the request a `STATUS` or `REJECT` answers (`0` when it answers no request of this session); `clordid=` is the server-assigned ClOrdID (`-` for a new order rejected before one was assigned) and `orig=` the original order's ClOrdID (tag 41) on cancel and replace reports.
- A status of an order in account's off-hours queue (§4.5) carries a mark after `<< STATUS`:
  `[QUEUED until 2026-11-05 09:29:00 +08:00 (day 20261105)]` (`39=A`; ` replaced` after an amendment),
  `[CANCELED IN QUEUE]`, `[EXPIRED IN QUEUE <reason>]`, or `[RELEASE REJECTED]`. Every status after the queued one,
  the release's `39=0 text="accepted"` included, has `ref=0`. `expect status` counts them like any other status.

- Parse reports with the FIX execution-report dialect. The fund comes from the frame header and is annotated when it differs from Tag 57.
- Deduplicate by trading day plus (49,56,34). Use the Tag 17 date; because 35=9 lacks Tag 17, derive its trading day from Tag 60 using the Tag 49 market's rollover rules. Mark duplicates `[DUPLICATE]` and replayed reports `[43=Y]`. With `--reconnect`, reports recovered after a reconnect are marked `[BACKFILL]`.
- Query answers split over several frames are printed once, after the last part.
- `OrderStatus` (`STATUS`) and fill reports (`EXEC`) originate from different services and have no cross-stream ordering guarantee.
- Market data prints as `<< MD RESULT` (the answer to `md sub|unsub|replace`, or the reject code that ended it),
  `<< MD` (the latest bar of a symbol: `final=0` while it forms, `state` of the market), and `<< MD NOTICE`. `md list`
  prints `== md desired=... active=...`. A `bars` command prints `>> BARS`, one `<< BARS` line per page with an
  indented line per bar, and a closing `== bars` line with the total and why the reading ended (`complete`, `failed`,
  `page_limit`); a page that is not `ok` names its result (and `reject=` code) but does not fail a script.

## 7. Client SDK

`sdk/client/rust` is the Rust client SDK (package `kunlun-client`): TLS login through the gateway,
order entry, queries, market-data subscriptions restored after every reconnect, bar pages, typed events,
heartbeats, automatic reconnect with backfill, report dedup, and English and Simplified Chinese descriptions. kunlun-cli, the e2e Internet client, and the gateway
integration tests use it; the [SDK README](../sdk/client/rust/README.md) covers the
API and event semantics. With the `update` feature, `kunlun_client::update` is the blocking client of the
trading App's update protocol ([update-v1](protocols/update-v1.md)): check for a newer release, fetch its
manifest and signature, and download its files from an offset, through the gateway (TLS) or directly to
kunlun-system's client-update listener from a loopback address; the trading App uses it.

```powershell
cargo test -p kunlun-client --all-features               # unit tests (in-memory transport and a scripted update server), via_gateway and update
cargo build -p kunlun-client --examples --all-features   # the examples
```

The examples read their connection settings from options or from `KUNLUN_GATEWAY_ADDR`,
`KUNLUN_TLS_CA` and `KUNLUN_ACCOUNT`, and the password from `KUNLUN_PASSWORD` (the desktop Apps do not: their
connection comes from `connection.env`, §2.3). Against locally started services (§4):

```powershell
$env:KUNLUN_PASSWORD = '<the account password set in §5>'
cargo run -p kunlun-client --example 01_login -- --addr 127.0.0.1:8888 --ca logs/gateway-dev-ca.pem --account A0010000001
```

| Example | Shows |
|---|---|
| `01_login` | TLS login, session ID, heartbeat round trip, login failure codes |
| `02_reports` | today's reports by query, live reports, FIX dialect fields |
| `03_events` | connection lifecycle events and notifications |
| `04_new_order` | FX and A-share limit and market orders |
| `05_cancel_replace` | replaces, cancels, 35=9 cancel rejects |
| `06_query_orders` | order queries, awaited and event-driven |
| `07_errors_i18n` | errors, reject codes, English and Simplified Chinese descriptions |
| `08_reconnect_gapfill` | reconnect, backfill, flagged duplicates (restart gateway or dispatch while it runs) |
| `09_template` | a self-contained starting point for a real program |
| `10_positions_pnl` | positions with their established and liquidation cost, account PnL per market and currency, order PnL |
| `11_market_data` | A-share market-data subscription, latest bars, notices, re-subscription after a reconnect |
| `12_bars` | 5-minute bars of a range in Shanghai time, page by page; the result kinds |

Outside this repository the SDK is a git dependency on a release tag; it is not published on crates.io
(`kunlun-client = { git = "https://github.com/fatfingererr/kunlun", tag = "v0.1.0" }`, Rust 1.94 or later). Clients trust the gateway through the CA certificate created with `kunlun-secret tls-cert`, and
the host of the gateway address they connect to is the TLS name: the gateway certificate must contain
that IP address or host name.

## 8. Troubleshooting

| Symptom | Cause and Resolution |
|---|---|
| `start-all` reports an occupied port | Run `stop-all`; if still occupied, locate the process with `Get-NetTCPConnection -LocalPort <port>` on Windows or `ss -ltnp` on Linux |
| Order rejected with `6003` after login | K4 handshake between dispatch and account is incomplete, or account is not running; inspect `logs/system.log` |
| A-share order rejected with `6000` `risk engine not ready: …` | account's risk engine waits for the risk day's baseline: kunlun-system's 08:00 (or catch-up) publication has not come, or kunlun-system cannot answer `risk_baseline` (kunlun-position down, or an earlier kunlun-system: `account.risk: baseline.refused`). `/admin/query?type=summary` shows `risk.shards[].need`; set `[risk.markets.cna] mode = "off"` and restart to trade without risk control |
| `task.*` answers E4004 `not_available` | kunlun-system runs with `[tasks] enabled = false` (the template); set it to `true` (it needs `[store]`, `[directory]`, and `[position_query]`) and restart kunlun-system |
| Order rejected with `5015`–`5019` | The account's risk plan of the day refused it (`plan` in kunlun-cli shows the figures); a manager changes the limit or the levels with `kunlun-cli manager risk …` or the manager-app's `风控` page |
| account or data exits at startup with `missing environment variables: ...` | `.env` is missing or lacks `KUNLUN_CLORDID_KEY` (account) or `KUNLUN_DB_PASSWORD` (data); create it as in §4.0 (`kunlun-secret env-example --fill --output .env`) |
| account exits with code 2 and `[clordid] key (KUNLUN_CLORDID_KEY in .env) ...` | The ClOrdID key is empty, not 64 characters, or not hex; set it with `kunlun-secret clordid-key` |
| data exits at startup with `missing environment variables: KUNLUN_DB_PASSWORD` | Add it to `.env` (`kunlun-secret db-password`); SQLite also needs a value |
| data `/ready` answers 503 with `actively refused` or `nothing is listening at KUNLUN_DB_HOST:KUNLUN_DB_PORT` | No MySQL at the configured address; data keeps running and spools. Start MySQL, fix `KUNLUN_DB_*`, or use `KUNLUN_DB_BACKEND=sqlite` |
| data exits with code 6 | A migration failed or the database holds a schema this binary does not know; see the `data.db: migration.failed` line. In development with SQLite, delete `data/data/kunlun.sqlite3` |
| account or dispatch reports `password_hash is not a valid PHC string` | `.env` still contains a placeholder, or an unquoted hash lost its `$` segments |
| Login rejected with `2200` | Unknown account or wrong password; the sample accounts have no password until an admin sets one (§5) |
| kunlun-cli certificate error | Point `--ca` to `logs/gateway-dev-ca.pem` written by the current gateway process; it regenerates at every startup. The host in `--addr` must be one of the development certificate's names: `localhost`, `127.0.0.1`, or the `KUNLUN_GATEWAY_HOST` address |
| An App started from source says it cannot find the CA certificate, or fails TLS verification after a cluster restart | Nothing staged next to the executable, or the staged `certs\ca.pem` is the previous gateway's development CA: run `run-client.ps1 -Profile dev` (or `run-manager.ps1`) again (§2.3) |
| New order rejected with `5009` | The market is halted by the system schedule or an order halt signal; inspect system logs. Outside 09:29–14:55 (§4.5) A-share IOC, FOK, and market orders get `market closed: only day limit orders are queued`, and an order whose next release lies more than `max_wait_days` ahead `market closed: next release beyond queue horizon` |
| A-share order still `39=A` (`中台收单`) after 09:30 | Its release waits: the summary's `offhours_queue.markets.cna.blocked` and the account log's `release.blocked rsn=` name why (`order_link_down`: order not running or unreachable; `halted`: an operational halt; `risk_not_ready`). It leaves as soon as the cause clears, or expires at 14:55 (`39=C`, `expired in queue: not_released_in_window`) |
| account logs `account.queue: holidays.coverage` | The year 30 days ahead is not covered. With `source=quote` in the line, kunlun-quote has not applied that year yet (its notice is not out, or waits in `/admin/calendar`); otherwise the holiday file lists no date of it: add the next year's holidays to `configs/dev/quote/cna_holidays.txt`, then `POST /admin/queue/reload` (and restart order and quote) |
| account's summary shows `holidays.calendar.origin = "file"` or `link_up = false` | kunlun-quote is not running, has `[calendar] enabled = false`, has no calendar yet, or refuses `account` (`account.calendar: request.refused code=2207`: missing from `[registry.subscribers]`); the queue uses its cache or the holiday file meanwhile |
| account logs `account.queue: clock.file` | `KUNLUN_ACCOUNT_QUEUE_CLOCK_FILE` is set: the queue follows that file instead of the system clock (§4.5); unset it |
| New order rejected with `6000` | account has no order_id range yet or the instrument master is not ready; confirm system is running |
| Report does not appear at the client | Check `logs/<UTC date>/reply-deadletter.bin` for validation failures and inspect dispatch `/metrics` counters |
| A-share limit order stays open | With `fill_mode = "quote_bar"` it fills only on complete 5-minute bars of kunlun-quote that touch its price (§4.4): outside the Shanghai sessions, with quote stopped, or for a symbol quote does not know it rests, and Day orders expire at the close. Check `http://127.0.0.1:9131/admin/subscriptions` (subscriber `order-cna`) and `logs/quote.log` |
| A-share order rejected with `market is closed` or `order entry closed for the day` | `quote_bar` accepts orders from 09:15 to 14:55 Shanghai time on trading days (holidays from kunlun-quote's trading calendar, `order.calendar: applied` in `logs/order.log`, and `configs/dev/quote/cna_holidays.txt` for the years it does not cover). With the off-hours queue on (the `configs/dev` default) such orders wait in account instead; this answer means the queue is off, or its window releases outside order's `entry_window` |
| quote exits with code 2 or 6 | 2: configuration (`quote.toml`, the holiday or instrument file, `KUNLUN_QUOTE_DB_BACKEND=mysql` without `KUNLUN_QUOTE_DB_PASSWORD`); 6: the store (a migration failed or the database holds a schema this binary does not know; an unreachable MySQL only switches writes to the local buffer); see the `quote.db:` lines |
| quote's `/admin/calendar` shows `calendar.fetch.failed` or `calendar.layout.changed` | With `crawl = true`: the machine cannot reach the configured calendar sites, or a page changed; the calendar in force stays. Set `[calendar] crawl = false`, or import a year with `POST /admin/calendar/import` |
| quote logs `source_degraded` and fetches pause | The data source answered with a blocking status (403, 429, 456) or failed `trip_after` times in a row; the breaker retries after a growing backoff (`/admin/source`) |
| `md sub` answered `status=4004(unsupported_message)` | The gateway runs without `[market]`, or the client is connected to dispatch directly |
| `bars` pages answer `unavailable` | kunlun-data cannot read kunlun-quote's bars: `[bars] source` (`/ready` of kunlun-data shows `bars`), see §4.4 |
