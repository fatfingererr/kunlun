# Glossary

Terms are grouped by topic. See [protocols/](protocols/) for protocol details and [configuration.md](configuration.md) for configuration keys.

## Chinese Terms

The Simplified Chinese texts of the Apps, the client SDK, and the `*.zh-CN.md` documents use mainland
terminology and the product words of the 简体中文 column below. The tests of the trading App and of kunlun-chan
(`src/i18n.rs`), the client SDK (`sdk/client/rust/src/i18n.rs`), and the manager App (`src/i18n/translate.test.ts`) refuse one shared
list of words in the Simplified Chinese texts: 设定, 汇出, 档案, 连线, 载入, 备援, 讯息, 栏位, 回传, 点选 (the
Traditional-script words; the texts say 设置, 导出, 文件, 连接, 加载, 备用, 消息, 列, 返回, 点击), 部位 (a position is
持仓), and 钱包 and 分行 (a bank is 银行, a fund 基金). These avoided words apply to the 简体中文 column only: the
Traditional Chinese documents (`*.zh-TW.md`) use the 繁體中文 column, where 設定, 匯出, 檔案, 連線, 載入, 備援, 訊息,
欄位, 回傳 and 部位 are the right words, and never the Simplified wording or the name 崑崙. The App interfaces have no
Traditional Chinese texts; the 繁體中文 column serves the documents and the documentation site.

| English | 简体中文 | 繁體中文 | Notes |
|---|---|---|---|
| Kunlun | 昆仑 | 昆侖 | The project; `kunlun` in names and identifiers; the Chinese texts write 昆仑 / 昆侖 without the Latin name |
| Kunlun Trading Terminal | 昆仑交易终端 | 昆侖交易終端 | The trading App, `kunlun-trading-app` |
| Kunlun Manager | 昆仑经理人 | 昆侖經理人 | The manager App, `kunlun-manager-app` |
| Kunlun-chan | 昆仑酱 | 昆侖醬 | The AI trading partner, `kunlun-chan`; the player can give her another name |
| Bank of Kunlun | 昆仑银行 | 昆侖銀行（Bank of Kunlun） | An organization of a similar name that the project is not affiliated with ([DISCLAIMER.md](../DISCLAIMER.md)) |
| Community | 社群 | 社群 | |
| Fund | 基金 | 基金 | |
| Fund manager, manager | 经理人（基金经理人） | 經理人（基金經理人） | |
| Admin | 管理员 | 管理員 | |
| Account, trading account | 账户（交易账户） | 帳戶（交易帳戶） | |
| Fund bank, bank | 银行（基金银行） | 銀行（基金銀行） | |
| Fund / defund | 入金 / 出金 | 入金 / 出金 | Between the outside and a fund's bank |
| Allocation / recall | 划拨 / 回收 | 調撥 / 回收 | Between a fund's bank and an account; both are transfers (转账, 轉帳) |
| Ledger | 账本 | 帳本 | |
| Order | 委托 | 委託 | |
| Position | 持仓 | 部位 | The position service kunlun-position is 仓位服务 (部位服務) |
| Report (execution report) | 回报 | 回報 | |
| Instrument | 商品 | 商品 | A column showing a code with its name reads `名称 (代码)` |
| Instrument master | 商品档 | 商品檔 | |
| Risk control | 风控 | 風控 | The Traditional text writes 風險控管（風控） at its first mention |
| Task | 任务 | 任務 | |
| Plan | 计划 | 計畫 | |
| Target | 目标 | 目標 | |
| Notification | 通知 | 通知 | |
| System announcement | 系统公告 | 系統公告 | |
| Profit and loss | 盈亏、损益 | 損益 | 盈亏 for totals (今日盈亏, 至今盈亏, 区间盈亏), 损益 for the parts that add up to them (已实现损益, 基准损益, 交易损益, 银行转移损益); the Traditional text says 損益 for both |
| Off-hours queue | 中台收单 | 非交易時段收單（佇列） | |
| Remote MySQL primary | 远端 MySQL 主库 | 遠端 MySQL 主庫 | The MySQL server that holds `kunlun_system` when kunlun-data's system store has `backend = "mysql"`; while it is unreachable a local SQLite buffer takes the writes |
| NAS | — | — | Only in names: the remote MySQL primary is called NAS in the key `[system_store] nas_write_timeout_ms`, the `durable` value `"nas"` of K28, the field `nas` of kunlun-data's `/ready`, and identifiers such as `Durability::Nas`. Documents and the Apps say remote MySQL primary |

- **今日 and 当日.** The trading App says 今日 for the current trading day (今日盈亏, 今日未实现, 今日已实现); the
  manager App says 当日 (当日盈亏, 当日已实现), and its tests refuse 今日 in its texts.
- **Funds.** The trading App's **Funds** tab is 资金: the account's cash and trading limit per currency. The manager
  App's **Funds** page is 基金.
- **Services.** The Apps name services by role, not by their binaries: 行情服务 (kunlun-quote), 分发服务
  (kunlun-dispatch), 账户服务 (kunlun-account), 订单服务 (kunlun-order), 仓位服务 (kunlun-position), 系统服务
  (kunlun-system), 数据服务 (kunlun-data). In Traditional Chinese: 行情服務, 分發服務, 帳戶服務, 訂單服務, 部位服務,
  系統服務, 資料服務.
- **Interface labels in Traditional text.** A Traditional Chinese document that quotes a label of an App writes the
  label as the App shows it, in backticks, with the English label for the reader: the positions tab is
  `持仓` (`Positions`), the orders tab `委托` (`Orders`).

### General technical words

The words below differ between the two Chinese scripts' usual wording; the Traditional documents use the right-hand
column. The wording check of `scripts/ci/check_translations.py` reports the left-hand words in a `*.zh-TW.md` file.

| English | 简体中文 | 繁體中文 |
|---|---|---|
| default | 默认 | 預設 |
| configuration, settings | 配置、设置 | 設定（設定檔、設定項目） |
| server | 服务器 | 伺服器 |
| database | 数据库 | 資料庫 |
| gateway | 网关 | 閘道 |
| network | 网络 | 網路 |
| connection | 连接 | 連線 |
| port | 端口 | 連接埠 |
| address | 地址 | 位址 |
| certificate | 证书 | 憑證 |
| signature | 签名 | 簽章 |
| cryptographic key | 密钥 | 金鑰 |
| hash | 哈希 | 雜湊 |
| checksum | 校验和 | 檢查碼 |
| release (GitHub) | 发布 | 發佈 |
| install | 安装 | 安裝 |
| file | 文件 | 檔案 |
| document, documentation | 文档 | 文件 |
| repository | 仓库 | 儲存庫 |
| log | 日志 | 日誌 |
| user | 用户 | 使用者 |
| software | 软件 | 軟體 |
| window | 窗口 | 視窗 |
| log in | 登录 | 登入 |
| interface | 界面、接口 | 介面 |
| support | 支持 | 支援 |
| program | 程序 | 程式 |
| source code | 代码 | 程式碼 |
| template | 模板 | 範本 |
| component | 组件 | 元件 |
| function, variable | 函数、变量 | 函式、變數 |
| memory, cache | 内存、缓存 | 記憶體、快取 |
| queue | 队列 | 佇列 |
| protocol | 协议 | 協定 |
| column | 列 | 欄位 |
| message, information | 消息、信息 | 訊息、資訊 |
| return, response | 返回 | 回傳 |
| backup (adjective) | 备用 | 備援 |
| load | 加载 | 載入 |
| export, import | 导出、导入 | 匯出、匯入 |
| click | 点击 | 按一下 |
| animation, screenshot | 动画、截图 | 動畫、截圖 |
| real-time, sample, demo | 实时、示例、演示 | 即時、範例、示範 |
| data source | 数据来源 | 資料來源 |
| license | 许可证 | 授權條款 |
| 5-minute bar | 5 分钟 K 线 | 5 分鐘 K 線 |

Pull Request, issue and commit stay in English in Traditional text. In Chinese, 文件 means a file in Simplified text and
a document in Traditional text, so a translation never carries the word over unchanged.

## Accounts and Clients

| Term | Description |
|---|---|
| Fund | Four alphanumeric characters (`A-Z`, `0-9`), such as `A001`; FIX reports use Tag 57 (TargetSubID). |
| Account | Seven digits, left-padded with zeros, such as `0000001`; FIX reports use Tag 1 (Account). |
| full_account | Four-character fund plus seven-digit account, 11 characters total, such as `A0010000001`. Primary key for client records, session binding, sharding, and all account processing except report deduplication. Wire format is fixed at 11 bytes; no account is eleven `0x00` bytes. Rust type: `kunlun_common::account_id::FullAccount`. |
| `clients.toml` | Client-record file (`FileClientRepository`) containing full_account status (`active`/`suspended`/`closed`), market entitlements, and argon2 password hash. With `[directory]` on, kunlun-system imports it once into its empty store and dispatch and account take their client data from its publications instead. |
| Internet client | Client that logs in with account and password through gateway over TLS/K1. |
| session | One authenticated client connection bound to one full_account. Order account must equal session account; one full_account may have multiple sessions. |
| session_id | u64 allocated by dispatch: startup Unix seconds in high bits and an increasing 24-bit suffix, unique across restarts. Appears in `LoginResponse` and K4 envelopes. |
| Slow consumer | Session whose downstream queue remains full through the grace period; dispatch closes it as `SlowConsumer`. |

## Manager Functions

| Term | Description |
|---|---|
| manager-app | Desktop App (`apps/kunlun-manager-app`) of admins and managers; connects through the gateway (first frame `0x02`, relayed over K24 to kunlun-system) with `kunlun-manager-client`. `kunlun-cli manager` runs the same operations from a shell. |
| Community (社群) | The organization that runs kunlun and holds several funds; its admins see and manage every fund. |
| admin / manager | The two roles of manager-app users (`sys_user`). An admin acts for the community and may do everything, including the emergency suspension; a manager (fund manager, 基金经理人) works only inside the funds assigned to them. Trading accounts are not users. |
| Fund (manager functions) | A fund code with a name, status, bank, and the next free account number (`sys_fund`); accounts of the fund are the code followed by a 7-digit number that is never reused. |
| Operation (op) | One manager request (`fund.create`, `transfer.allocate`, `pnl.fund`, …): JSON `{"op", "request_id", "params"}` in a `0x30` frame. |
| request_id | Idempotency key of a manager write (1–36 of `[A-Za-z0-9_-]`): a repeat by the same user gets the original answer marked `replayed`. Distinct from the `u32` request id in the frame, which only pairs answers with requests on one connection. |
| Retry queue / pending panel | The manager SDK keeps a write that was answered with a retriable error (E6100, E6102) or whose answer was lost, and sends it again with the same `request_id` (1 s doubling to 15 s, at most 10 minutes, at most 20 waiting); the manager-app shows these entries in its pending panel. |
| Resume token | Single-use token of a manager session, valid while it is connected and 5 minutes after; the SDK logs in with it after a reconnect instead of the password. |
| Store | kunlun-system's single writer of its domain: it validates an operation against the state in memory, builds a write set, has kunlun-data store it (K28), and only then applies and answers. |
| Store mode | `normal`, `in_doubt`, `data_unavailable`, `data_starting`, `degraded`, or `blocked`; every mode but `normal` refuses writes (E6100, or E9200 when blocked). |
| Write set | One change of kunlun-system's domain as stored by kunlun-data in one transaction: `epoch`, `write_set_uid`, contiguous store sequence numbers, inserts, whole-row upserts, deletes. A repeated `write_set_uid` is answered `duplicate`. |
| System store | kunlun-data's part that keeps `kunlun_system` (a remote MySQL primary with a SQLite buffer, or a local SQLite file) for kunlun-system: write sets (K28) and `system_*` queries (K12). |
| Epoch | Writer number kunlun-data raises at every `open` of kunlun-system's store; write sets of an older epoch are refused (E9201), so only the newest kunlun-system process writes. |
| Fund bank | Cash per currency and A-share batches with their cost held by a fund (`bank_cash`, `bank_lot`); split into free, reserved (pending allocations) and recalling amounts. |
| Fund / defund / zeroing | Admin moves between the outside (`EXT`) and a fund bank; zeroing takes everything free. |
| Allocation / recall | Transfer from a fund bank to an account, or back. Requested any time, carried by the next full publication's `funding` view, and decided by kunlun-position: applied, applied in part (recall), or rejected. A cut shortfall is recorded and never becomes a new request. Shares move at the transfer's cost basis (成本计价, next rows). |
| 成本计价 (cost basis) | The price per share, without fee or tax, at which a transfer of shares between a fund bank and an account moves (`cost_basis` of `transfer.allocate` / `transfer.recall` and of the K26 `funding` entry; `ledger_txn.basis_px`): a decimal above 0 with at most four decimals, required for shares, not allowed for cash (E4005 `cost_basis_required`, `cost_basis_not_allowed`, `cost_basis_invalid`). An allocation opens the account's lots at the basis (EC = the basis); a recall closes the oldest lots at it (it enters LC, and the difference to the lots' cost is realized by the account). The manager-app prefills it with the account's mark of the symbol (`标价`) when it has one, marked as prefilled for the user to check before submitting. A transfer stored without one moves at the original cost. |
| 银行转移损益 (bank transfer PnL) | What a fund bank gains (positive) or gives up (negative) by moving shares at a cost basis: on an allocation, basis × shares − cost of the batches that left (price × shares plus their part of the batch fee and tax); 0 on a recall. Written on the transaction's `applied` event and state (`transfer_pnl`), and summed per fund in `pnl.fund` (`transfer_pnl {day, cum}` on the A-share CNY row). A fund's total PnL = Σ its accounts' PnL + its bank transfer PnL, whatever the basis. |
| `ACQ-` batch | A bank batch made by a recall of shares: `ACQ-{txn_seq}-1` holds every share a recall at a cost basis brought back, at the basis without fee or tax, acquired (`origin_day`) on the trading day the result was written. A recall without a cost basis returns its lots to the batches they came from, and only lots the bank does not know become `ACQ-{txn_seq}-{n}` at their own cost. |
| Ledger | Append-only record of every bank and transfer movement: transactions (`ledger_txn`), state events (`ledger_event`), postings per holder and bucket that add up to zero per event (`ledger_posting`), and share lot movements (`ledger_lot`); corrections are reversing transactions. |
| Holder | Owner of a posting: `EXT` (outside), `B:<fund>` (bank), or `A:<account>`. |
| Daily directory | kunlun-system's publication of the account data to the trading services at the publication times (08:00), at start for a missed time, and on demand. |
| Publication / generation | One directory publication and its number; generations only grow. Its manifest names the reason (`scheduled`, `catch_up`, `manual`, `security`, `emergency`, `risk`, `task`), the views, and their digests. |
| View | Part of a publication for one consumer: `auth` (logins, password hashes, DMA; dispatch), `trading` (status, markets, name, risk settings, tasks; account), `funding` (pending transfers; position). |
| Last-applied file | The publication a consumer applied last (`directory-auth.json`, `directory-trading.json`, `directory-funding.json`), restored at start. |
| Security publication | Publication made at once with only the changes that tighten access (suspension, closed account, new password hash, fewer markets) on top of the newest one. |
| Emergency suspension | Suspension of an active account by an admin while kunlun-data is unavailable or a write is in doubt: journaled locally, pushed at once as an emergency publication to dispatch and account, and written to `kunlun_system` as the first write once kunlun-data is back ("pending database write" until then). |
| Emergency journal | `data/system/emergency.jsonl`: append-only lines with a CRC-32 holding each emergency suspension and its publication, synced before anything is pushed or answered; archived as `emergency-<UTC>.persisted.jsonl` once written. Holds password hashes. |
| Reconciliation | Daily comparison (`[store] reconcile_at`) of kunlun-system's bank and account balances with kunlun-data's totals of the ledger tables; a difference blocks the store. |

## Risk Control

| Term | Description |
|---|---|
| Risk control (风控) | account's checks of every order of a tracked market against the account's risk plan of the day: a trading limit per currency and inventory levels per symbol, set by managers in kunlun-system. See [architecture §4.12](architecture.md#412-risk-control-kunlun-account-libskunlun-risk). |
| Risk day (风控日) | The day a risk plan holds for: the Asia/Shanghai date of the first `scheduled` or `catch_up` publication of the day (08:00, every day). One per account, shared by every market. It starts from its baseline and the default settings; settings belong to their risk day. Independent of the markets' trading days and of account's service trading day. |
| Baseline (基准) | The cash per currency and the positions a risk day starts from, read by kunlun-system from kunlun-position after the day's transfers are booked (K7 `risk_baseline`), stored in `risk_baseline`. Each market's rules pick their figures: A-shares the position at the open (`q_open`), FX the position at the read and the quote currency's cash less the unrealized loss of FX positions. The effective baseline cash is `max(0, base_cash − adj_margin + adj_funding)`, the last being the day's net transfers since the baseline. |
| Limit pool (额度池) | One account × one currency: its baseline cash, its trading limit, and its use. Every market whose orders use the currency shares it (A-shares CNY; FX the pair's quote currency, so EURUSD and GBPUSD share USD). |
| Trading limit (额度, 当日交易额度) | The most a limit pool may be used in one risk day: a percentage of the effective baseline cash (default 100 %) or an amount up to it. An order whose use would take the pool's use above it is refused with 5015. |
| Used (已用) | A limit pool's use in the risk day: the use of every order held (working orders count in full) adjusted at their fills, less what cancels, expiries, and rejections gave back; a fill of the other side gives nothing back. `remaining = limit − used` may be negative. The manager-app's `已用（估）` is kunlun-system's estimate from kunlun-position's fills and working orders; the exact figure is query kind 10's. |
| Inventory level (库存水平) | The lowest (`lower`) and highest (`upper`) position allowed in one symbol, each a signed percentage of the absolute baseline position added to it or a quantity; a side given as 0 has no level. Default −50 % / +50 %; a symbol neither held at the baseline nor set has `[0, 0]`. A manager's setting stays from day to day until changed or reset. A buy with the working buys above `upper` is refused with 5016, a sell with the working sells below `lower` with 5017. A-shares cannot go below 0. |
| Market rules (市场规则) | The part of the risk engine that differs by market (`MarketRules`: `CnaRules`, `FxRules`): which pool an order uses and how much, its open and close parts, fills, releases, replaces, what a new risk day keeps, the baseline figures, the market's own refusals (T+1 sellable 5018, market orders 5019), and the level rules. The core is the same for every market. |
| Open part (开仓部分) | The part of an order that opens or adds to a position, as opposed to the part that closes one (平仓部分). A-share buys open and sells close; an FX buy first closes a short (working buys included), an FX sell first closes a long, the rest opens. Only the FX open part uses its pool, at the margin rate (`margin_bp`). |
| Risk mode | Per market: `off` (orders pass unchecked), `shadow` (试运行: checked, recorded, and counted in the pool, never refused; `account.risk: shadow.would_reject`), `enforce` (refusals answered). A market missing from `[risk.markets]` is `off`. |
| Plan (计划) | The trading App's tab of what the account plans to do (its targets, which refuse nothing) and what it may do today (its risk plan, which refuses orders). The risk plan is query kind 10 (body kind 8: header, markets, limit pools, symbols); Notification kind 6 says it changed. |
| `risk` publication | A directory publication of the `trading` view alone, made within a second after an account's risk settings changed (a `risk.*` write or an intraday funding adjustment). It never starts a risk day. |
| Risk log (风控 WAL) | Each shard engine's write-ahead log `{data_dir}/risk/shard-{n}/risk-{generation}.wal` with `snapshot.bin`: every hold, refusal, fill, release, and setting as computed, flushed before an order of the batch leaves; read with `risk-wal`. |

## Tasks

| Term | Description |
|---|---|
| Task (任务) | What a manager asks one or more accounts of one fund to reach in one symbol by a deadline: one to three goals, an optional name and note. Kept, revised, and judged by kunlun-system (`task`, `task_account`, `task_revision`, `task_eval`); read-only for the accounts, which see it in the trading App's `任务` tab (query kind 11). It refuses no order. See [architecture §4.13](architecture.md#413-tasks-kunlun-system). |
| Assignment (指派) | One account on one task, with its own status, the revision that status belongs to (`status_rev`), its `judged_from`, and its last judgement (`last_eval`). Removing an account from a task ends its assignment; adding it again starts it over. |
| Goal of a task (目标) | A comparison (`gte` ≥ or `lte` ≤) of one figure of the account's cash-class position in the symbol with a value: the quantity (数量; A-shares whole lots of 100 shares), the market value (市值; quantity × price, in minor units of the symbol's currency), or the average cost (均价; carried cost per unit). Every goal of a task must be met. Not the trading target (目标) of a client (Orders and Reports). |
| Deadline (期限) | The last day a task's goals may be reached. What the account holds at the close of the deadline day is judged the next morning; a task not achieved then is missed. For A-shares the trading App and the manager-app also show the last trading day on or before it. |
| Status (进行中 / 达成 / 未达成) | `in_progress`, `achieved` (every goal met at a judgement), `missed` (a judgement after the deadline with a goal not met). The last two are final. A task is `open` while an assignment is in progress, `closed` once all are final. |
| Removal (撤销) | A manager withdraws a whole task (state `removed`; it takes no further change, E5104) or takes accounts off it. Closing an account or a fund removes its assignments with a revision of kunlun-system (`op = system`). |
| Task revision (版本, `rev`) | The number of a task's content, raised by one by every write that changes something; each revision stores the full content after it in `task_revision`. A write names the `rev` it was based on (E4103 otherwise). Unrelated to the `rev` of a trading target. |
| Substantive change (实质修改) | A change of the market, the symbol, the goals, or the deadline: it needs a deadline of today or later, puts every staying account under the new revision, in progress and judged from that day (final ones are reopened), and the task carries the previous goals and deadline (`prev`). A change of the name, the note, or the accounts alone keeps every status. |
| Evaluation day (评估日) | The day of a daily judgement: at `[tasks] evaluate_at` (08:00 Asia/Shanghai, every day) kunlun-system judges the due assignments from the figures of that day's open (`q_open`, `prev_close`, the carried cost), that is the close of the day before (`close_day`). One `task_eval` row per assignment and day. |
| Judged from (判定起算日) | `judged_from`: the day an assignment was assigned or reopened. It is never judged itself; the first judgement is on the next evaluation day, from the close of that day. |
| Gap (差额) | Of a task's goal: `goal − current`, positive when the figure must rise, negative when it must fall; the judgement stores it per goal with `met`, and the trading App and the manager-app show it live from the current position. |
| `task` publication | A directory publication of the `trading` view alone, made within `[tasks] publish_merge_ms` (a second) after tasks changed (a write or an evaluation). |

## Orders and Reports

| Term | Description |
|---|---|
| order_id | u64 order ID allocated by account from a system range; every new, cancel, and replace request receives its own, never reused. FIX Tag 37 is decimal; cancel/replace reports carry the original order's ID. Cancels and replaces name the original order by it. `0` means rejected before allocation. |
| client_order_id (ClOrdID) | FIX Tag 11, assigned by account; clients can neither generate nor set one. Exactly 12 ASCII characters: prefix `N` (new order), `C` (cancel request), or `R` (replace request) plus 11 base-62 digits (`0-9A-Za-z`, case-sensitive). The digits are a Feistel format-preserving permutation of the message's `order_id` (or request ID), keyed by the ClOrdID master key and the account service trading day, so ClOrdIDs are unique within the trading day and undecodable without the key. Stored in the account WAL. See [client-v1 §3.2](protocols/client-v1.md#32-server-assigned-clordid). |
| orig ClOrdID | The original new order's `N` ClOrdID, reported in Tag 41 on cancel/replace reports and 35=9; it stays the same after replaces. |
| client_ref | u32 correlation number the client library assigns to each new order, cancel, and replace; nonzero (`0` → `4005`). The server only echoes it in the answering `OrderStatus` or `Reject`; it is not FIX, not a ClOrdID, and not checked for uniqueness. `Reject` carries a query's `request_id` in the same field. |
| ClOrdID master key | `KUNLUN_CLORDID_KEY`: 32 bytes as 64 hex characters, from `kunlun-secret clordid-key`, in the `.env` of the host that runs account. Unchanged within a trading day, rotated only between trading days, and identical on every account instance that serves the same accounts. See [configuration §4.12](configuration.md#412-clordid-clordid-master-key). |
| Range | Inclusive contiguous IDs allocated by system, default 1,000,000 per block, for `order_id` or `reply_seq`. Distribution logs prevent reuse across restarts. |
| reply_seq | Report sequence allocated by reply from a system range, maximum u48. Stored in Ver=11 and client `ExecReport` headers as u64. Default step 1; contiguous within a range, and reply restart switches ranges. |
| ExecID | Tag 17 formatted `{F\|A}{yyyymmdd}{10-digit sequence}`: `F` for FX, `A` for China A-shares, dated by market trading day and allocated by order. |
| ExecReport | Execution report: internal `kunlun_common::engine::ExecReport`, wire FIX 4.4 `35=8`, and client downstream `ExecReport` (`0x90`) containing raw FIX. |
| CancelReject | Cancel/replace rejection, FIX `35=9`. |
| OrderStatus | account-generated client status (`0x91`): accepted (`New`) or rejected (`Rejected` + reject_code); for off-hours queue orders also queued (`PendingNew` `'A'`), canceled in the queue (`'4'`), and expired in the queue (`'C'`). It has an independent source from FIX reports and no ordering guarantee against them. |
| Off-hours queue (中台收单) | account's queue for the orders of a market that arrive outside its direct intervals (A shares: before 09:29, from 14:55, and on non-trading days, Shanghai time). Queued orders are stored in `{data_dir}/queue/offhours.wal`, answered with `OrderStatus 'A'`, and released before the open. See [architecture §4.1](architecture.md#41-new-order) and [configuration §4.13](configuration.md#413-offhours_queue-off-hours-order-queue). |
| Direct interval (直送区间) | `[open - release_lead_s, until)` of a queue window on a trading day (A shares `[09:29, 14:55)`): orders take the direct path while nothing of the market waits in the queue. |
| Release (放行) | The release task sending a market's queued orders, in arrival order and paced, through risk to order at `open - release_lead_s` (A shares 09:29). An order rejected at its release gets `release: <reason>`; orders still waiting at the end of the direct interval expire. |
| Order-entry gate | account checks before acceptance: quantity, price, fields (including a nonzero `client_ref`), account, market, entitlement, instrument, and limits (static checks), then halt, downstream connectivity, and risk-engine readiness (dispatch checks; of these an off-hours queue order passes only the operational-halt check, then the order type, trading units, queue limits, and the risk pre-check, before it is queued). The order ID and ClOrdID are assigned after the gate. |
| reject_code | Client-visible u16 business rejection in `LoginResponse`, `OrderStatus`, and `Reject`; FIX Tag 58 begins `K{code} {slug}`. See [error-codes.md](error-codes.md). |

## Markets

| Term | Description |
|---|---|
| Market | `fx` or `cna` (China A-shares). Client field: `0` auto, `1` FX, `2` A-shares. |
| Exchange | A-share exchange: `sse` (Shanghai Stock Exchange, MIC `XSHG`) or `szse` (Shenzhen Stock Exchange, MIC `XSHE`); FIX Tag 207. |
| Venue | Execution venue = market plus exchange for A-shares. |
| Symbol pattern | Six-digit A-share symbols beginning with `60`/`68` map to SSE and `00`/`30` map to SZSE. The `90`/`20` prefixes identify B-shares and are not inferred as A-shares. Six uppercase letters indicate FX when both three-letter halves are ISO 4217 currencies. |
| MarketResolver | order market-resolution chain: configuration override → symbol pattern → instrument file (`instruments.toml`); reject rather than guess if unresolved. |
| Trading day | Calculated from market time zone and rollover: FX convention is 17:00 New York; A-shares use the Shanghai calendar day. Journals, WALs, Tag 34, and ExecID rotate by trading day. |
| Price (mantissa/scale) | Integer mantissa plus decimal scale, value = mantissa × 10^-scale; `(108345, 5)` = `1.08345`. FIX decimal places equal scale. |
| Order halt | Per-market pause in order flow. system pushes `stop_sending{market, causes}`, account drains and returns `ready`, and `resume_sending` resumes. Triggered by session schedules or order `Stop` heartbeat. |
| Halt cause | Why system halts a market, listed in `stop_sending` `causes`: `schedule` (scheduled halt, outside the session schedule) or `order_stop` (operational halt, order `Stop`). A market whose schedule account's off-hours queue owns ignores scheduled halts and stops only for operational ones; a push without causes counts as operational unless its `reason` is `schedule`. |
| Bar (5-minute bar) | A-share price bar of kunlun-quote: open, high, low, close, and volume (in shares) of the five minutes ending at `bar_end_us`; the bar covers `(bar_end − 300 s, bar_end]`. A trading day has 48. |
| Forming / final bar | A bar is forming while its five minutes run and until 30 s after its end by the source's clock; then it is final (complete). Forming bars are pushed with `final = false` and again as they change. |
| rev | Revision of a bar's content, from 1, raised on every change. Subscribers process bars idempotently by `(symbol, bar_end_us, rev)`. |
| fresh_until | Time (`fresh_until_us`) until which kunlun-quote vouches for a symbol's or a market's price; derived from its fetch schedule, so it covers the lunch break, the night, and non-trading days. |
| quote_bar fill mode | `[engine.cna] fill_mode = "quote_bar"`: A-share orders fill on complete bars that start at or after their acceptance: limit orders when the bar touches the limit, at the bar's open when that is better and otherwise at the limit, market orders at the bar's reference price, each bounded by the bar's volume. `instant` (the program default) fills at once. |
| Volume pool | The volume of one bar and side shared by every order that bar fills, by price then time priority; what one order takes is not available to the next. |

## Instrument Master

| Term | Description |
|---|---|
| Instrument file (`instruments.toml`) | Static trading settings shared by order, account, position and kunlun-quote: which symbols are enabled, quantity bounds, FX instruments, exchange overrides and price scale. Edited by hand; the account gate and order's market resolution depend on it. Not the daily instrument master. |
| Instrument master (商品档) | Daily A-share reference data that kunlun-quote fetches on every trading day (`[markets.cna.instruments]`): code, name, board, exchange, trading status, flags, previous close, price limits, order sizes, listing date, share counts and industry of every listed share of the configured boards. Stored per trading day and revision in the quote database (`quote_instrument_day`, `quote_cna_instrument`), read by kunlun-data (`[instruments]`), served to clients by the gateway (`0x23`/`0xA4`) and to managers by kunlun-system (`instrument.days`, `instrument.list`). Reference only: no order is refused because of it. |
| Board | Listing board of an A-share: `sse_main` (1, Shanghai main board), `star` (2, STAR Market), `szse_main` (3, Shenzhen main board), `chinext` (4, ChiNext), `bse` (5, Beijing Stock Exchange, not collected by default). Decides the price-limit percentage and the order sizes (100/100 on the main boards and ChiNext, 200/1 on STAR, 100/1 on BSE). |
| Price limit (涨跌停) | Highest and lowest price an exchange accepts for a share on a day: the base price ± the board's percentage (10% main boards, also for ST/\*ST shares; 20% STAR and ChiNext; 30% BSE), rounded half up, the lower limit at least 0.01. A share within its first trading days after listing (5 on SSE/SZSE, 1 on BSE) has none (flag `no_limit`). |
| Previous close / base price (昨收) | The price the day's limits are computed from: the previous trading day's close, or the ex-dividend reference price on an ex-date. |
| Ex-dividend reference price | Base price on an ex-dividend or ex-rights date: `(10 × close − cash per 10 shares) / (10 + bonus and transferred shares per 10 shares)`, rounded half up; the day's ex-dividend list comes from the source (`exdiv`). |
| Pre-open version (盘前版) | The day's first version, fetched at `fetch_at` (08:00 Shanghai time). Before the opening auction the sources still show the previous day, so kunlun-quote computes the limits itself from the previous close (`limit_source` computed) unless the source already serves the new day. |
| Confirmed version (确认版) | The version published at `confirm_at` (09:20) with the primary source's own base prices and limits (`limit_source` source); `mismatch` counts its differences from the version it replaced. A version fetched by hand (`POST /admin/instruments/fetch`, `kunlun-quote instruments fetch`) has the phase `manual`. |
| Instrument master revision (rev) | Version number of one trading day's master, from 1, raised by every publication of that day; a publication replaces the day's rows and header in one transaction. Pages are read against one `(trading_day, rev)`: a page asked with an older `rev` is answered `changed`. |
| Industry (产业) | Classification of a share in the daily master, two levels joined by `·` (`有色金属·工业金属`) or one name. Read by kunlun-quote from its own source (`industries`) after the close and carried into every version; on the client wire the last field of a row. The trading App's order form finds shares by it. |
| Day status | State of one trading day's master: `pending` (being fetched, written at the day start), `ready` (a revision is published), `failed` (no version by `deadline`, 15:00), `non_trading`. The newest three ready days are kept; a failed day never deletes older ones. |
| Instrument flags | Bits of a row: `risk_warning` (ST), `delisting_risk` (\*ST), `delisting_period` (退市整理), `new_listing`, `ex_dividend`, `ex_rights`, `unprofitable` (`-U`), `weighted_voting` (`-W`), `no_limit`; mostly derived from the exchange's short name. |
| InstrumentsUpdated (market notice kind 6) | Market notice the gateway sends to every logged-in client connection when kunlun-quote publishes a version (`instruments day=… rev=… phase=… rows=…`); a signal to read the master again, not a message for the user. |
| Today check | Client rule for "is today's master ready": compare the Shanghai date with `latest_day`/`latest_status` of any page (`ready`, `not_started`, `pending`, `failed`, `non_trading`). While the held version is not today's on a trading day, names and flags stay valid but the previous close and limits are hidden. |
| 商品 / `名称 (代码)` | Display rule of both Apps: a column or title that shows a code together with its name is called `商品` (`Instrument` in English) and reads `贵州茅台 (600519)`: the name exactly as the source gives it (prefixes such as `*ST`, `C`, `XD`, suffixes such as `-U`, full-width forms and double spaces kept), never shortened, then the code in parentheses; a trade class follows (`贵州茅台 (600519) 融资`). Without a name (a code not in the master, no master loaded, a server without the master, FX) the code stands alone. Code input fields stay code-only, and a click on a `商品` cell still picks the code. The command-line tools print codes only. |

## FIX Reports

| Term | Description |
|---|---|
| kunlun FIX 4.4 execution-report dialect | FIX emitted by order, validated by reply, and decoded by clients/account. Report-only; no FIX order entry. See [protocols/fix-dialect.md](protocols/fix-dialect.md). |
| CompID | Tag 49 SenderCompID: `KUNLUN-FX`/`KUNLUN-CNA`; Tag 56 TargetCompID: `KUNLUN-ORD`. |
| Tag 34 (MsgSeqNum) | Increments from 1 per (49,56) each trading day and persists in the order journal. |
| 43=Y (PossDupFlag) | Replayed report; preserves tags 49, 56, 34, 17, and 60, updating only 52. |
| Dedup key (49,56,34) | Unique with trading day and stable across replay. account and clients deduplicate by `(49,56,34) + trading day`, never reply_seq, which may differ on replay. |
| 38/14/151 | OrderQty / CumQty / LeavesQty. Nonterminal `151 = 38 − 14`; terminal `151 = 0`, canceled or expired quantity = `38 − 14`. |
| FIX log | Raw FIX persisted by reply at `{logs}/{UTC YYYYMMDD}/reply-fix.log`. |
| Dead letter | Report rejected by reply validation (`reply-deadletter.bin`, magic `KLRDLv1\0`); acknowledged normally but not forwarded. |

## Connections and Reliability

| Term | Description |
|---|---|
| K1–K10 | Link IDs: K1 Internet client → gateway; K2 gateway → dispatch relay; K4 dispatch ↔ account; K5 account → order; K6a order → reply; K6b reply → dispatch; K7 account → system; K8 system → order heartbeat; K9 system readiness probes; K10 reply → system. See [architecture §3](architecture.md#3-connection-matrix). |
| K18, K19, K22, K23 | Market-data links: K18 position → quote, K19 order → quote, K22 gateway → quote (subscription control, pushed bars and instrument master versions), K23 gateway → data (bar and instrument master pages). K21 is kunlun-quote's requests to the external sources (K-line endpoints, the instrument master's list and ex-dividend endpoints). See [internal protocols §11–§12](protocols/internal.md). |
| relay | Internet client connection relayed from gateway to dispatch over K2, one TCP connection per client. |
| RelayHeader | 32-byte header at each relay connection start: magic `KLRH`, client IP, port, and accept time. |
| frame v1 | Client protocol `[u32 BE len][u8 msg_type][payload]`. See [client-v1](protocols/client-v1.md). |
| RedundantChannel | Reliable inter-service channel with sequence numbers, outbox, ack/nack/reject, multiple slots, reconnect, and replay. |
| envelope | RedundantChannel wire envelope beginning `0xC4`, containing channel ID, sequence, and payload. |
| label | Channel name matching `[redundant_channel.overrides.<label>]`: `account_link` (K4), `order_forward` (K5), `reply_intake` (K6a), `reply_dispatch` (K6b), `system` (K7/K10/K25/K26), `position_quote` (K18), `order_quote` (K19), `gateway_quote` (K22), `gateway_data` (K23), `quote_intake` (kunlun-quote's listener), `system_store` (K28 and K12 of kunlun-system), `position_admin` (K27). |
| slot | Physical connections per channel; cross-host K5/K6a use two (active and standby), same-host channels use one. |
| Acknowledgment model | `cumulative`: advance after server processing; `resend`: replay during retention, server deduplicates by business key and may Reject; `fire_and_forget`: do not await acknowledgment. |
| commit | Server declares a sequence processed and advances cumulative acknowledgment. kunlun commits upstream only after downstream acknowledgment. |
| outbox | Client queue of unacknowledged frames, replayed after reconnect. |
| Hello/HelloAck | K4 application handshake carrying `LINK_PROTOCOL_VERSION` (3). account answers only a Hello of its own version, and dispatch treats the link as ready only after a HelloAck of its own version. HelloAck includes account `boot_id`, allowing dispatch to detect restart and resend `SessionOpened`. |
| ReplyForward | K4 upstream message carrying an unchanged Ver=11 report from dispatch to account. |
| Ver=11 | reply → dispatch report frame: `[11][reply_seq u48][fund 4][account 7][FIX]`, 18-byte header. |
| Ver=6 | system ↔ order heartbeat: `[u32 len=2][6][status]`, with Alive/Start/Stop status. |
| PayloadKind | First envelope payload byte: `0x01` FIX report (K6a), `0x06` Ver=11 (K6b), `0x10` log and audit batch (K11), `0x11` data query (K23), `0x12` client position query (K15), `0x13` position records (K17), `0x19` client target change (K15), `0x14` quote query, `0x15` subscription control, `0x16` pushed market events (K18, K19, K22), `0x17` kunlun-system's position queries (K27), `0x18` system store requests (K28). On kunlun-system's own listener the first byte is a kind instead: `0x01`–`0x05` ranges and control, `0x06` directory push, `0x07` directory acknowledgment. |
| Subscriber | A service subscribed at kunlun-quote under an allowlisted name: `order-cna` (K19), `position` (K18), `gateway` (K22). A subscription is keyed by subscriber, market, and symbol and lasts until it is removed; a disconnect is not a removal. |
| Desired set | The symbols a subscriber needs now, computed from its own state; `sync` declares it as the complete set, and kunlun-quote removes everything outside it. |
| Catch-up | Bars returned in a control answer after each item's `since_us`, filling a gap in the pushes; `server_epoch` (start counter of kunlun-quote) and `push_seq` (number of a push batch in the subscriber's session) reveal the gaps. |
| journal | order's current-day append-only accepted requests, raw reports, and acknowledgment high-water marks; written before transmission. |
| WAL | account OrderCache/ReplyCache write-ahead log, mmap-backed by trading-day directory, restoring orders, reports, dedup sets, and ranges. |
| shard | account hashes full_account to a fixed worker, preserving per-account order/report processing order. |
| PassThroughRisk | Risk engine that approves everything: account's engine without `[risk]`, with `engine = "passthrough"`, or with every market `off`. With a tracked market each shard runs the risk engine of `libs/kunlun-risk` (`PlanEngine`). |
| launcher | system child-service launcher: data → position → account → dispatch → reply, TCP readiness probes, reverse-order shutdown; kunlun-data is started again after a crash (not after exit codes 0, 2, 6; at most 5 restarts within 10 minutes). |
| position track | One position of kunlun-position: account × symbol × trade class, with its FIFO lots. The symbol level of PnL. |
| FIFO lot | An open part of a position at its opening price, carrying its unreleased opening fee and tax; closing fills release lots oldest first. |
| carry row | The order-level row of a position that holds the lots opened on earlier trading days; `order_id` 0 in client answers, node key `C\|…` in the database. |
| fifo_rev | FIFO revision of a position track's trading day: incremented whenever the day is rebuilt in ExecID order (a fill out of order, or a late fill of a kept earlier day). The current matches in `position_fifo_match` are those with `rev` equal to the symbol row's `fifo_rev`. |
| mark | The price positions are valued at: manual mark, fresh quote, last trade, or previous close, in that priority. |
| realized / unrealized / day_net | Realized and unrealized PnL already include fee and tax; `day_net = day_pnl − fee − tax`, where `day_pnl` is the gross mark-to-market PnL of the day. The trading App splits a position's PnL into `至昨未实现` + `基准损益` + `交易损益` = `持仓损益 (至今)` (next row), the right side being `unrealized` at the live mark plus the day's `realized`. |
| P&L columns (trading App) | How the trading App splits a position's PnL, with `C` the live mark: `至昨未实现` = `unrealized + realized − day_net` = `q_open × (prev_close − cost per share of the lots held at the open)`, the same all day; `至昨已实现` = `cum_realized − realized`, what the position realized before today (fees and taxes included); `基准损益` = `q_open × (C − prev_close)`, what the position of the open would have made without a trade; `今日未实现` + `今日已实现` + `费税` = `交易损益` = the server's `trading` at `C` less fee and tax, `费税` being `−(fee + tax)` of the day; `今日盈亏` = `基准损益` + `交易损益` = `day_net` at `C`; `至今盈亏` = `至昨已实现` + `至昨未实现` + `今日盈亏` = `cum_realized + unrealized` at `C`. The split of `交易损益` measures the day by its own trades: kunlun-position matches the day's fills of the position against each other, first in, first out, in ExecID order, whatever it held at the open (query kind 5 with argument 1, `PositionIntraday`; the App asks argument 2, `PositionCosts`, which adds the round). `今日已实现` = the round trips (sold notional − bought notional of the matched shares), which no price moves; `今日未实现` = the unmatched fills, all of one side, against `C` (`open_qty × C − open_cost`), so a day that only sells, also the shares of the open, has them there. Once a position is flat, `基准损益` and `今日未实现` move the other way with `C` and `今日盈亏` stays. kunlun-data keeps the matched figures of each symbol row (`intraday_*` columns of `position_pnl`, migration 0004). Without them (a server that predates them) a position with `qty = q_open`, no fee or tax and no `trading` has both zero and any other shows the two empty (`尚未获取当日成交数据`). The positions tab also lists a flat position while its `今日未实现`, `今日已实现` or `费税` is not zero (or, the first two not known, it traded today), or while a round of it ended that day (next rows), until the next trading day starts. Header hovers show the formulas, cell hovers the same with the row's numbers. `建仓成本` is the server's FIFO cost `avg_cost`. The last two columns, after the `%` of `至今盈亏`, are `最大回撤` and `恢复因子` of the row's round, and the account summary has the same two of the account's A-share CNY window (next rows). |
| round (一轮) | A position track from the fill (or the lots booked without a fill: an opening file, a transfer in) that takes it away from zero to the close that brings it back to zero. A fill that crosses zero is split as FIFO splits it: its closing part ends the round, the rest starts the next one. At zero the liquidation cost and the start day reset. The round follows the fills in ExecID order, so a late or out-of-order fill gives the same result. Only symbol rows (position tracks) have one. See [client-v1 §5.4](protocols/client-v1.md#54-queryresponse-0x92) (`PositionCosts`). |
| 起算日 / 上线前持仓 (start day / held before tracking) | The trading day the running round started (`since_day`, `round_since_day` in K17/K27 and the database). `0` with a position (`上线前持仓`, Held before tracking): the position was held before kunlun-position started tracking it, and its closes count from then on. A flat track has no running round. |
| 建仓成本 (EC, established cost) | The FIFO average cost of a position: the cost of the lots still open, their opening fee and tax included, divided by the quantity (`avg_cost`, truncated to the symbol's price scale + 4 places). It moves with every opening fill and, as FIFO takes the oldest lots, with every close. Shown in the trading App's positions tab (`建仓成本`, hover: the average opening price without charges and the start day) and the manager-app's PnL page; the spread `%`, the chart's `EC`/`ECT` lines and the average-cost goal of a task use it. Stored as `avg_cost` of the symbol rows; there is no separate column. |
| 平仓成本 (LC, liquidation cost) | The average price of the running round's closes, net of their charges: a long round `(Σ price × qty − fee − tax) ÷ Σ qty` over its sells, a short round `(Σ price × qty + fee + tax) ÷ Σ qty` over its buys, truncated like `avg_cost`. Blank until the round closes part of the position; reset when the position is back at zero. A recall of shares at a cost basis closes the oldest lots at the basis, like a sale without fee or tax: LC takes the basis, and the realized PnL (basis × qty − cost of the lots taken) goes to the realized PnL of earlier days (`至昨已实现`, `cum_realized`). A transfer without a cost basis (requested before transfers carried one) moves at the lots' original cost: its recall closes at the cost of the lots taken (their fee and tax included), with no realized PnL. The round that ended last on the trading day is kept (`ended_lc`, `ended_qty`) until the rollover: the trading App shows it in grey on the flat row and in the hover (`今日结束的上一轮`) of a row that crossed zero; the manager-app likewise. LC is not a PnL figure: `(LC − EC) × qty` is not the realized PnL, since EC is the cost of the lots left, not of the lots closed. Stored in the `lc` columns of `position_pnl` (the `is_final = 1` row holds the day's value) and `position_pnl_history`. |
| 最大回撤 (MDD, max drawdown) | The largest fall of a node's P&L to date (`至今盈亏`, `cum_realized + unrealized`, fees and taxes included) below its highest value within a window: an amount, and in percent of the deposits (`初始资金`: the account's net cash allocations in the row's currency; for a fund the sum over its accounts, for the total over every account) in basis points rounded half away from zero, shown with two decimals; no percentage without deposits above zero. A position's window is its round: it starts when the position leaves zero and ends when it is back at zero, and the drawdown of the round that ended stays until the next trading day (`ended_mdd`). The window of an account, a fund, or the total starts at its first close and never resets; drawdowns do not add up, so each node measures its own series. A window takes a point at the close of every trading day and at a round's end, and before each close the day's adverse point: a long position valued at the day's low and a short one at the day's high (the range of the day's 5-minute bars, with the quantity at the close; for an account, a fund, or the total the sum of its positions there, an upper bound), which can deepen the fall but never raises the high. A read during the day folds in today's low or high so far and extends the window with the live P&L without changing it, so when the price recovers the figure falls back to the value counted so far (the trading App's hover `已计入最大回撤`: the closes and each day's low or high, today's so far included). Windows measured before the daily ranges were kept are recomputed once from kunlun-data's bars (`drawdown_basis`). kunlun-position keeps the windows (query kind 5 argument 3, kind 6 argument 1; `dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital` on the rows of K27 and the database). See [architecture §4.6](architecture.md#46-positions-and-pnl). |
| 恢复因子 (Recovery factor) | The P&L of the drawdown window divided by its max drawdown amount: for a position the round's P&L (`本轮盈亏`, `至今盈亏` now minus at the round's start), for an account or a fund the P&L since the window's start day (`区间盈亏`). In hundredths rounded half away from zero, shown with two decimals, negative while the window is at a loss; `0.00` when the max drawdown is 0 and also when it shows as `0.00%`. Unlike the P&L to date divided by the drawdown, its numerator starts with the window, as the drawdown does. |
| 成交均价 (avg fill price) | In the trading App's orders list: the average fill price of the order (FIX 6), without charges. In the positions tab's hovers: the average opening price of the open lots (`建仓成本`) or of the round's closes (`平仓成本`), without charges. |
| target (目标) | A client's trading target for one A-share symbol and one trading day: a side (buy or sell) and an amount to trade. kunlun-position keeps one per account, symbol, and target day, set and cleared with `TargetSet` (`0x14`) (in the trading App, with the `目标` dialog that a row's `计` opens for the row's symbol and the plan tab's `＋目标` for any six-digit A-share symbol typed into its `代码` field, which starts with the order form's symbol) and read with query kind 8; it ends at the rollover with an `expire` record. Every change is kept in `position_target_event`. See [client-v1 §7.9](protocols/client-v1.md#79-targets). |
| target day (目标日) | The trading day a target belongs to: the day of the change when it is made on a trading day before the end of the market's latest session (A-shares 15:00), otherwise the next trading day of the server's trading calendar. The trading App marks a target day that is not today with `(明日)` (the next Shanghai calendar day) or `(MM-DD)`. |
| rev / base_rev | `rev` is the version of a target key (account × market × symbol): raised by every set, clear, and expiry, never reset; a `revise` keeps the `rev` of its `expire` and numbers itself with `revision`. `base_rev` is the version a change was based on (the `rev` of the symbol's row the client read, 0 without a row; the trading App's `目标` dialog keeps the row it opened with, also when it sends the change again); a stale one is answered `5013` with the current row, which the dialog loads into its fields (`目标已被其他连接修改，已重新加载`). |
| completion rate (完成率) | The day's traded amount signed by the target's side (bought − sold for a buy target, sold − bought for a sell target; fills only, without charges) divided by the target amount, in percent with two decimals; it can be negative or above 100%. Working orders never count. |
| working orders (在途) | Open A-share orders of a symbol and side with quantity left to fill, as the trading App knows them: accepted and partly filled orders, orders queued off hours, orders with a cancel or replace on its way, and an order just sent from the App while the server has not numbered it, for at most 10 seconds and only while the connection has not dropped. Orders of the other side are shown but never enter a target's figures. |
| `建仓` / `平仓` windows | The trading App's order windows, opened with a row's `建` and `平`; their side follows the row's direction. On a long row `建` buys and `平` sells the T+1 sellable shares; on a short row `建` sells, adding to the short, and `平` buys it back in whole lots (at most the short less the working buys; an odd lot is left and named); on a row without a position (plan tab only) `建` takes the side of the symbol's target, else buys, and `平` is off. A sell of `建` has no sellable cap; only buys are checked against the available cash. |
| gap (差额) | What is left of a target after the working orders of its side: target amount − signed traded amount − amount of the working orders of the target's side; it can be negative. In the `建仓`/`平仓` windows it is the base of the percentage field and its 0–100% buttons when the window's side is the target's; a gap of zero or less turns the percentage off (`已达成目标（含在途）`). |
| `*` (after a percentage) | After a completion rate (the plan tab's `完成率`, the `目标` dialog's preview, the target line of the `建仓`/`平仓` window of the target's side): orders of the target's side are working and the rate counts fills only; on the plan tab its hover shows the rate including those orders (`含在途`). In the `建仓`/`平仓` windows the same mark follows the percentage field (`%*`) and the order's share of the gap (`差额 52.80%*`) when their base already has the working orders of the window's side deducted. |
| Chaos mode | Simulation engine randomly rejects, acknowledges only, or acknowledges and fills by weight; reproducible with a fixed seed. |
