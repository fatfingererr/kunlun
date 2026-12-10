# Changelog

All notable changes to Kunlun are listed here, newest first. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/); versions follow [Semantic Versioning](https://semver.org/),
and while the version is 0.x a minor version may contain incompatible changes. One version number covers the whole
repository: the services, the SDKs, the tools and both desktop Apps.

## [Unreleased]

### Added

- Kunlun-chan (昆仑酱), a third desktop App (`apps/kunlun-chan`): an AI trading partner built from the trading App's
  chart, order forms and tables. She chats, watches the symbols you hold and follow, trades the account in rounds by the
  rules of her persona, draws on the chart and explains her replies there one sentence at a time. The model is an agent
  of the Agent Client Protocol or an OpenAI-compatible API. It is run from source (`run-client -Chan`) and is in no
  release package; the character's art is not in the repository.
- Trading App: the symbol field lists matching instruments in a drop-down, `查询` opens a window to find one by code,
  name, board or industry, and arrows beside a price move it by a step kept for each market.
- `kunlun-trading-app` is a library as well as an executable, so that another App can be built from its parts.
- The instrument master carries the industry of every share to the clients: each row of `InstrumentsResponse` (`0xA4`)
  ends with `industry`, which earlier clients skip. kunlun-quote reads the industries from a source of their own
  (`[markets.cna.instruments] industries`, off by default; `industries_at`, `industries_days`), puts them into the
  newest ready day and carries them into every later version. They can be read by hand with
  `POST /admin/instruments/industries` or `kunlun-quote instruments industries`.

### Changed

- Trading App: the quantity is cleared whenever another symbol is recognised in the order form, and the percentage
  buttons also stand under the new quantity of the Replace Order panel for A-share orders.
- `kunlun-cli manager` prints the fields of an object in the order of their names in every build.

## [0.2.2] - 2026-12-04

### Added

- Traditional Chinese (繁體中文) versions of the README, the disclaimer and the getting-started guide
  (`README.zh-TW.md`, `DISCLAIMER.zh-TW.md`, `docs/getting-started.zh-TW.md`); the glossary has a Traditional Chinese
  column, and the server packages carry `DISCLAIMER.zh-TW.md`. English stays the only original.
- Translation checks: `scripts/ci/check_translations.py` knows the `.zh-TW.md` suffix, requires a language bar that
  lists every existing version of a document, and checks the wording of Traditional Chinese texts (Simplified-only
  characters and the name 崑崙 are errors, Simplified-only words are warnings); `scripts/ci/check_links.py` resolves the
  documentation site's `@/` links; unit tests for both are in `scripts/ci/tests/` and run in CI.
- A documentation site in English, Simplified Chinese and Traditional Chinese, built with Zola from `site/` and the
  repository documents (`scripts/site/build.sh` or `build.ps1`), checked on every pull request and deployed from
  master to GitHub Pages by the `Site` workflow: a menu of four entries with Advanced and About lists, a language
  switcher (EN, 简中, 繁中) and the architecture diagram in each language.
- The icons of both Apps are listed in `NOTICE` as original artwork under the MIT License.
- Windows executables carry their icons: `kunlun-trading-app.exe` and `kunlun-cli.exe` the trading App's icon
  (`apps/kunlun-trading-app/assets/icon.ico`, drawn by `make_icon.py` in every size from 16 to 256 pixels) with their
  version information (product, description, version, copyright) in Properties > Details, and the manager App's
  installer and uninstaller the manager App's icon.

### Changed

- The README is redesigned (in English, Simplified Chinese and Traditional Chinese): logo, badges, navigation bar,
  highlights, a Mermaid architecture diagram, a shorter quick start and a downloads table; the service table, the full
  topology, the directory layout and the document list moved into collapsible sections.
- `CONTRIBUTING.md` describes the Traditional Chinese documents, the language bar and the wording check; the pull
  request template asks to keep the documentation site and its translations in step with the README.
- Documentation: the three hosts are named Gateway host, Middle Office host and Trading Platform host (网关主机,
  中台主机, 交易主机; 閘道主機, 中台主機, 交易主機) throughout the READMEs and the guides.
- Documentation: the Chinese texts write the project name as 昆仑 / 昆侖, without the Latin name.
- Documentation: the READMEs and the documentation site show screenshots and recordings of the Apps; the site opens
  in Simplified Chinese.
- Trading App: the About window is laid out as two tables whose columns line up. The first is about the App (version,
  build, author, Twitter, issues, copyright, license, embedded fonts, third-party licenses); the second shows the
  connection settings: server, certificate file, certificate name, its expiry (now a row of its own) and the
  connection file. The certificate rows are labelled `凭证证书`, `凭证名称`, `凭证到期` (`Cert file`, `Cert name`,
  `Cert expires`) instead of CA. A missing or unusable certificate, or invalid settings, are explained below the
  table. The disclaimer moved to the bottom of the window.
- Trading App: the login panel's remember box is labelled `记住账户密码` (was `记住账号与密码`), like the account field
  `账户`.

## [0.2.1] - 2026-12-04

### Added

- Trading App: **Remember account and password** (`记住账号与密码`) on the login panel. Ticked, a successful login
  saves its account and password in the `.env` next to the executable (the password in plain text); unticked, the
  next successful login removes the saved password. A failed login saves nothing.
- Trading App: **Open the log folder** (`打开日志目录`) under the log file named by a login message, which shows the log
  file in the file manager (selected on Windows and macOS), ready to send to the operator.

### Fixed

- Trading App: a CA certificate that does not fit the server no longer pauses the login with a countdown as soon as the
  App opens. The update check at start stays quiet when it fails on the certificate; the first login shows the error and
  only then pauses the next tries.

## [0.2.0] - 2026-12-03

### Added

- GitHub Releases: a release workflow builds the packages of both Apps for Windows (x86_64), macOS (universal) and
  Linux (x86_64), without any connection settings or CA, writes one `SHA256SUMS`, attests where each file was built
  (build provenance) and creates a draft release; a manual run is a rehearsal that creates no release. The packages
  of the Linux trading App and of the manager App on macOS and Linux are experimental. The maintainer runbook is
  `docs/operations/release-github.md`; `docs/getting-started.md` explains how to verify and use the packages.
- `pack-client` and `pack-manager` take the profile `none`, which packs without `connection.env`, CA and personal
  settings and adds `connection.env.example`; `pack-client.sh` checks the update public keys of an executable of
  another operating system in its bytes instead of running it.
- `scripts/dev/pack-manager.sh`: the manager App as a portable `tar.gz` on Linux and macOS (universal).
- `scripts/dev/make-connection-pack.ps1` and `.sh`: the connection pack (`connection.env`, `certs/ca.pem`, first
  steps and checksums) that connects the Apps of a GitHub download to an operator's gateway.
- `kunlun-secret sign-file` and `verify-file`: sign any file with the update signing key and verify the signature
  (the format of the minisign tool).
- `scripts/dev/release-sign.ps1`: verifies the attestations and checksums of a draft release, signs its
  `SHA256SUMS` and, with `-UpdateLayout`, builds the update directories from the release's executables.
- A macOS build check in CI.

### Fixed

- Quote subscriptions: a pushed batch numbered before a `sync` answer but arriving after it is delivered instead of
  dropped. Its bars already came with the answer's catch-up; its notices (such as a degraded or recovered data
  source) were lost, so marks could miss the fallback to the last trade.

### Security

- Manager App web interface: npm dependencies updated within their declared ranges, which resolves the known
  advisories of its lock file (`pnpm audit`: none).

## [0.1.0] - 2026-12-02

The first public release.

### What Kunlun is

- A simulated trading platform for FX and China A-shares (SSE, SZSE) in nine services: a TLS client gateway,
  sessions and report fan-out (dispatch), accounting with an order gate, risk control and an off-hours order queue
  (account), simulated matching with FIX 4.4 execution reports (order), report intake (reply), coordination and the
  manager back end (system), the database service (data), positions and P&L (position) and 5-minute market data with
  the A-share trading calendar and the daily instrument master (quote).
- Reliable links between the services: sequence numbers, outboxes, acknowledgments and resend after reconnect, with
  every report delivered at least once and de-duplicated by its FIX tags.
- Positions and P&L at five levels (total, fund, account, symbol, order) per market and currency, from FIFO lots with
  their fees and taxes, with established and liquidation cost, max drawdown and recovery factor.
- Fund management: funds, managers, trading accounts, fund banks with an append-only ledger, allocations and recalls
  at a cost basis, the daily directory publication, the daily risk baseline, per-account trading limits and inventory
  levels, tasks with a daily judgement, system announcements, and the emergency suspension of accounts.
- **Kunlun Trading Terminal** (`kunlun-trading-app`): orders, positions, the plan with targets and the day's risk
  limits, funds, tasks, notifications, a 5-minute chart with the account's fills, instrument names, column settings,
  PNG and PDF export, screenshots, English and Simplified Chinese, and signed online updates.
- **Kunlun Manager** (`kunlun-manager-app`): every manager function, the funds' daily P&L dashboard, the risk
  control, tasks, instrument master, trading calendar, quote subscriptions and announcements pages, in English and
  Simplified Chinese.
- The Rust SDKs `kunlun-client` and `kunlun-manager-client`, the command-line tools `kunlun-cli` and
  `kunlun-secret`, systemd units, a three-host Docker Compose simulation and a MySQL 8.4 test server.

### Changed

- **Market data is offline by default.** kunlun-quote reads recorded files unless configured otherwise; the
  repository holds no data-source address, the HTTP source endpoints have no defaults, and the default User-Agent
  names kunlun-quote and the project. The vendor adapters are compiled only with the cargo feature
  `kunlun-quote/cn-vendor-sources`; `configs/examples/quote-cn-vendors.toml` shows their configuration with
  placeholders.
- **The template configuration `configs/dev/` runs on one machine without a network**: recorded bars and instrument
  lists, A-share orders filled at once (`fill_mode = "instant"`), and every store in SQLite (`.env.example` selects
  `KUNLUN_DB_BACKEND=sqlite`, kunlun-data reads kunlun-quote's SQLite file).
- The start scripts read `KUNLUN_CONFIG_DIR` (the configuration directory) and `KUNLUN_CARGO_FEATURES` (the cargo
  features of the server builds) from `.env`. The per-host scripts are `prepare-host.sh <gateway|proxy|all>`,
  `start-gateway-host.sh`, `start-proxy-host.sh` and their `stop-` counterparts; `announce.ps1` needs `-Target`.
- Release settings (targets, the macOS build host, the CA and the signing key) come from the git-ignored
  `scripts/dev/release.local.ps1`; release builds strip the build machine's paths from the binaries
  (`--remap-path-prefix`).
- Simplified Chinese interface texts use mainland terminology: a position is 持仓 and the position service 仓位服务
  in both Apps.
- The recorded exchange pages used by the trading-calendar tests are reduced to the parts the parser reads.
- `kunlun-quote bars-refetch` asks the primary source of `[markets.cna.source]` when no `--source` is given, and
  needs `--source` when that primary is not an HTTP source (the `file` source of the templates).
- Repository layout: the desktop Apps are in `apps/` (`apps/kunlun-trading-app`, `apps/kunlun-manager-app`), the
  simulated matching engines in `libs/kunlun-sim-core`, `libs/kunlun-sim-fx` and `libs/kunlun-sim-cna`.
- Every crate except the two SDKs is marked `publish = false`; the SDKs are used as git dependencies on a release tag.
  The crates share their metadata (authors, license, repository, minimum Rust version 1.94) and lints from the
  workspace.

### Security

- Manager logins count failures per username and source address, so a lock affects only the address it came from;
  an address that fails repeatedly backs off (`[manager] source_backoff_after`, `source_backoff_ms`), and the gateway
  counts refused manager logins toward blocking the address.
- Trading logins run one password check whether or not the account exists, report a disabled account only to the
  right password, and delay the next logins of an account after repeated failures without locking it
  (`[login_backoff]`).
- dispatch's DMA listener is off unless `[dma] enabled = true`; order accepts connections only from
  `[order] allowed_peers`.
- The `Debug` output of logins, credentials, client records and DMA settings hides passwords, hashes, signatures and
  keys.

### Added

- `DISCLAIMER.md`, `NOTICE`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, `SECURITY.md`, `docs/getting-started.md` and a
  generic release runbook (`docs/operations/release-trading-app.md`), with Simplified Chinese translations; the
  disclaimer is also shown on both Apps' login screens and in their About windows.
- Third-party license texts (`THIRD_PARTY_LICENSES.html`, generated with `cargo about`) in the release packages, both
  Apps' packages and the container images.
- Continuous integration on GitHub Actions: formatting, clippy with and without `cn-vendor-sources`, the tests on Linux
  (and on Windows for the public repository), the minimum Rust version, cargo-deny for both Cargo workspaces, the
  manager App's web interface and Tauri shell, the repository checks of `scripts/ci/` (links, translation headers,
  machine-specific strings), gitleaks and the DCO sign-off of pull requests; a weekly dependency audit, Dependabot,
  and issue and pull request templates.

## 0.0.x summary

Versions before 0.1.0 were not published. The trading App's release notes of these versions are in
`apps/kunlun-trading-app/package/release-notes/`.

- **0.0.6** (2026-11-26): fill arrows on the trading App's chart, back to the chart's first day; max drawdown and
  recovery factor of positions, accounts and funds; system announcements as notices and banners in both Apps; the
  order form shows only price errors.
- **0.0.5** (2026-11-18): the Apps read the gateway address and CA from their package (`connection.env`,
  `certs/ca.pem`) and check the CA certificate; gateway CAs with a fixed end date (`new-gateway-ca`); screenshots in
  the trading App.
- **0.0.2–0.0.4** (2026-11-17): risk control (daily trading limits and inventory levels, shadow and enforce modes);
  tasks; the A-share trading calendar; the daily instrument master; positions, plan and tasks views with
  established and liquidation cost and intraday P&L; trading targets; gateway backup ports with client failover; ranked
  K-line sources and the after-close revision of Shanghai bars; the quote subscriptions page; chart zoom and the
  day's average fill cost; the start-up update check.
- **0.0.1** (2026-11-06): the nine services, simulated FX and A-share matching with FIX 4.4 reports, server-assigned
  ClOrdIDs, the client SDK, `kunlun-cli` and `kunlun-secret`, the trading App, positions and P&L, 5-minute market
  data, the off-hours order queue, the manager functions with the manager App and its SDK, and signed online updates
  of the trading App.
