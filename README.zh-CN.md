<!-- translation-of: README.md sha256:7b634db30d53 -->
[English](README.md) | **简体中文** | [繁體中文](README.zh-TW.md)

<a name="top"></a>

<div align="center">

<h1>
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/brand/logo-mark.svg" alt="" width="120"><br>
  昆仑
</h1>

<h3>面向外汇与中国 A 股的模拟交易平台：Rust 服务、FIX 4.4 撮合模拟器，以及桌面交易端与经理人端 App。</h3>

[![CI](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml)
[![Audit](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/fatfingererr/kunlun?display_name=tag&sort=semver)](https://github.com/fatfingererr/kunlun/releases/latest)
[![Last commit](https://img.shields.io/github/last-commit/fatfingererr/kunlun)](https://github.com/fatfingererr/kunlun/commits/master)

[![License: MIT](https://img.shields.io/github/license/fatfingererr/kunlun)](LICENSE)
[![Rust 1.94+](https://img.shields.io/badge/rust-1.94%2B-orange?logo=rust)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-blue)](#-下载)
[![Docs: EN | 简体 | 繁體](https://img.shields.io/badge/docs-EN%20%7C%20%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94-informational)](https://fatfingererr.github.io/kunlun/zh-cn/)

[![Documentation site](https://img.shields.io/badge/docs-website-0b7285?logo=readthedocs&logoColor=white)](https://fatfingererr.github.io/kunlun/zh-cn/)
[![Getting started](https://img.shields.io/badge/guide-getting%20started-0b7285)](https://fatfingererr.github.io/kunlun/zh-cn/getting-started/)
[![Downloads](https://img.shields.io/github/downloads/fatfingererr/kunlun/total?label=downloads)](https://github.com/fatfingererr/kunlun/releases)
[![Stars](https://img.shields.io/github/stars/fatfingererr/kunlun?style=social)](https://github.com/fatfingererr/kunlun)

<a href="#-重点功能">重点功能</a>&nbsp;&bull;&nbsp;<a href="#-实际操作">实际操作</a>&nbsp;&bull;&nbsp;<a href="#-快速开始">快速开始</a>&nbsp;&bull;&nbsp;<a href="#-下载">下载</a>&nbsp;&bull;&nbsp;<a href="#-架构">架构</a>&nbsp;&bull;&nbsp;<a href="#-文档">文档</a>&nbsp;&bull;&nbsp;<a href="#-贡献与安全">贡献</a>

<img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-overview-dark-en.png" alt="昆仑交易终端：下单表单、带成交与价格线的 5 分钟 K 线，以及委托列表" width="860">

</div>

> [!IMPORTANT]
> **免责声明。** 昆仑仅供学习、研究与模拟使用。它的撮合引擎是模拟器：不连接任何券商或交易所，也不执行任何真实交易。它显示的任何内容都不构成投资建议，价格、K 线与盈亏都可能延迟、错误或不完整。本软件依 MIT 许可证按“现状”提供，不得用于管理他人资金或经营受监管业务，与任何交易所、数据提供方或金融机构（包括昆仑银行〔Bank of Kunlun〕）均无关联。请阅读 [DISCLAIMER.zh-CN.md](DISCLAIMER.zh-CN.md)。

## ✨ 重点功能

- **两个市场，一个平台：** 外汇与中国 A 股（上交所、深交所）经由同一个 TLS 网关；委托依次经过客户端 → dispatch → account → order，FIX 4.4 回报原路返回。
- **只有模拟，没有真实交易：** 外汇与 A 股撮合引擎；A 股委托可立即成交，或按 5 分钟 K 线成交（触价规则，成交数量不超过该 K 线的成交量）。不连接任何券商或交易所。
- **风控与中台收单：** 每个账户的当日额度与库存水平，每个市场可设为关闭、试运行或强制；交易时段外送出的 A 股当日委托先等待，于下一个交易日 09:29 送出。
- **五个层级的持仓与盈亏：** 先进先出批次，含手续费与税；总计、基金、账户、商品与委托的盈亏，最大回撤与恢复因子。
- **走势图上看自己的成交：** 交易 App 中有 5 分钟 K 线、昨收、成交量分布、成交箭头与委托价格线。
- **基金管理：** 经理人 App 中有基金、经理人、账户、银行、转账、账本、含目标与期限的任务、每日盈亏仪表板与系统公告。
- **几分钟内离线运行：** `configs/dev/` 中的模板配置读取录制的 K 线，所有存储都使用 SQLite；无需网络，也不需要数据商。

<table>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-overview-en.png" alt="交易终端" width="260"></a><br><b>交易终端</b><br>下单表单、5 分钟 K 线、委托</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-order-entry-en.png" alt="下单" width="260"></a><br><b>下单</b><br>从 K 线取价，按 L 买入</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#chart"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-chart-fills-en.png" alt="带成交的 K 线" width="260"></a><br><b>带成交的 K 线</b><br>成交箭头、成交量分布、价格线</td>
  </tr>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#positions"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-positions-en.png" alt="持仓与盈亏" width="260"></a><br><b>持仓与盈亏</b><br>FIFO 批次、回撤、恢复因子</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#plan"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-plan-en.png" alt="计划与风控额度" width="260"></a><br><b>计划与风控额度</b><br>目标与当日额度</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-cn/gallery/#manager"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/manager-overview-en.png" alt="昆仑经理人" width="260"></a><br><b>昆仑经理人</b><br>基金、银行、风控、任务、每日盈亏</td>
  </tr>
</table>

<p align="right"><a href="#top">返回顶部</a></p>

## 🎬 实际操作

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-order-entry-en.gif" alt="从 K 线取价、用键盘下单并查看委托列表（模拟成交）" width="860">
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/manager/manager-risk-en.gif" alt="在昆仑经理人中设置账户的当日交易额度与库存水平" width="860">
</p>

<sub>截图与录像中的委托、成交、持仓、基金与账户都是模拟的。</sub>更多截图见[图库](https://fatfingererr.github.io/kunlun/zh-cn/gallery/)。

<p align="right"><a href="#top">返回顶部</a></p>

## ⚡ 快速开始

在一台机器上离线运行：模板配置 `configs/dev/` 读取录制的行情数据，由模拟引擎撮合委托，所有存储都使用 SQLite。需要 Rust 1.94 或更新版本；Windows 上需要 MSVC 构建工具，并在 PowerShell 中运行 cargo。

```powershell
# Windows（PowerShell）
cargo build --workspace --bins
.\target\debug\kunlun-secret.exe env-example --fill --output .env    # 输入的密码就是管理员 admin 的密码
.\scripts\dev\start-all.ps1
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

<details>
<summary>Linux</summary>

```bash
# Linux
cargo build --workspace --bins
target/debug/kunlun-secret env-example --fill --output .env          # 输入的密码就是管理员 admin 的密码
scripts/dev/start-all.sh
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

</details>

用 `trader-pass-1` 登录后输入 `buy EURUSD 100000 1.08345`：模拟外汇引擎会立即成交，任何时间都可以。A 股委托（`buy 600519 100 1688.00`）在交易日上海时间 09:29 至 14:55 之间成交，其他时间进入中台收单队列等待。这只是简要流程；[完整指南](https://fatfingererr.github.io/kunlun/zh-cn/getting-started/)（[docs/getting-started.zh-CN.md](docs/getting-started.zh-CN.md)）逐步说明每个步骤、交易 App、经理人 App、走势图、测试以及三主机模拟。

<details>
<summary>行情数据来源</summary>

昆仑不附带任何数据来源地址，默认读取录制文件。昆仑与任何网站、数据商或交易所均无关联。第三方接口并非公开 API，随时可能变更或拒绝访问；你必须自行取得数据的使用权，并遵守各网站的条款。数据不附带任何关于准确、及时或完整的保证。[configs/examples/quote-cn-vendors.toml](configs/examples/quote-cn-vendors.toml) 以占位符示范 HTTP 来源的配置；数据商适配器只在启用 cargo 特性 `kunlun-quote/cn-vendor-sources` 时编译。

</details>

<p align="right"><a href="#top">返回顶部</a></p>

## 📥 下载

[GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest) 上的每个版本都提供两个 App 的便携安装包，涵盖 Windows（x86_64）、macOS（universal，Intel 与 Apple silicon）与 Linux（x86_64）。安装包不含连接设置：你所连接的网关的运营者会给你一个连接包和一个账号。

| | Windows x64 | macOS（Intel 与 Apple silicon） | Linux x86_64 |
|---|---|---|---|
| 昆仑交易终端 | 支持 | 支持 | 实验性 |
| 昆仑经理人 | 支持（含安装程序） | 实验性 | 实验性 |

各服务与命令行工具（`kunlun-cli`、`kunlun-secret`）运行在 Linux 上（以 systemd 部署），Windows 用于开发。

- **运行前先验证：** 每个版本都带有已签名的 `SHA256SUMS` 与构建来源证明（[如何验证](docs/getting-started.zh-CN.md#使用发布安装包)）。
- **未做代码签名：** 首次启动时，Windows SmartScreen 与 macOS Gatekeeper 可能给出警告；上面的验证才是确认文件就是该版本所发布文件的方法。

## 🧭 架构

```mermaid
flowchart LR
  CL(["客户端<br/>App · kunlun-cli · SDK"]) -- "TLS :8888" --> GW
  subgraph A["网关主机"]
    GW["网关服务<br/>kunlun-gateway"]
  end
  subgraph B["中台主机"]
    DP["分发服务<br/>kunlun-dispatch"] --> AC["账户服务<br/>风控 · 中台收单<br/>kunlun-account"]
    AC --> SY["系统服务<br/>经理人后端<br/>kunlun-system"]
    RP["回报服务<br/>kunlun-reply"] --> DP
    PO["仓位服务<br/>持仓与盈亏<br/>kunlun-position"]
    DA[("数据服务<br/>MySQL 或 SQLite<br/>kunlun-data")]
  end
  subgraph C["交易主机"]
    OR["订单服务<br/>外汇与 A 股撮合引擎<br/>kunlun-order"]
    QU["行情服务<br/>5 分钟 K 线<br/>kunlun-quote"]
  end
  GW --> DP
  AC -- 委托 --> OR
  OR -- "FIX 4.4 回报" --> RP
  RP -. 副本 .-> PO
  QU -. K 线 .-> OR
  QU -. K 线 .-> PO
  QU -. K 线 .-> GW
  SY -.-> DA
  PO -.-> DA
```

*图 1：各服务及其主要连接（已简化；数据与行情的链路用虚线表示）。完整的连接矩阵 K1–K31 与生命周期见 [docs/architecture.md](docs/architecture.md)（英文）。*

<details>
<summary>完整拓扑（ASCII）与说明</summary>

```text
        Internet clients (TLS)
               │ K1 :8888
   ┌──── 网关主机 ─────┐
   │  kunlun-gateway   │
   └────────┬──────────┘
            │ K2 :8080 relay
 ┌──────────▼──────────────────────── 中台主机 ─────────────────────────────────┐
 │  kunlun-dispatch ──K4 127.0.0.1:9101──► kunlun-account ──K7──► kunlun-system │
 │        ▲                                      │                    ▲         │
 │        │ K6b 127.0.0.1:9102                   │                    │ K10     │
 │  kunlun-reply :4880 ───────────────────────────┼────────────────────┘         │
 └────────▲──────────────────────────────────────┼───────────────────────────────┘
          │ K6a FIX 4.4 reports                   │ K5 :9999 orders (K8 heartbeat on the same port)
 ┌────────┴────────────────── 交易主机 ──────────▼───────────────────────────────┐
 │  kunlun-order :9999   market resolver → { FX engine, A-share engine } → FIX   │
 │        │ K19 127.0.0.1:9130 bars of the symbols with resting A-share orders   │
 │        ▼                                                                      │
 │  kunlun-quote :9130   5-minute bars → order, position (K18), gateway (K22)    │
 └────────┬──────────────────────────────────────────────────────────────────────┘
          │ K21
          ▼ recorded bar files (default), or the HTTP sources you configure
```

- 委托的路径是客户端 → dispatch → account → order；回报的路径是 order → reply → dispatch，dispatch 把回报推送给该账户的每个会话，并转发给 account。
- 服务之间的每条链路都使用 `RedundantChannel`（序号、发件箱、ack/nack、重连后重发）；每一跳都在下游确认后才向上游提交，因此 account 至少收到每份回报一次，并按 FIX 标签（49、56、34）去重。
- 回报一律是 FIX 4.4；账户由 4 个字符的基金代码加 7 位账号组成。
- 中台主机上的 `kunlun-data`（K11 `127.0.0.1:9110`，图中未画）存储 account 与 dispatch 上报的日志事件与审计记录，由 system 最先启动。它是唯一连接数据库的服务，业务路径从不等待它。
- 中台主机上还有 `kunlun-position`（`127.0.0.1:9120`，图中未画）：从 reply 收到每份回报的副本（K14，从不延迟回报），从 reply 的 FIX 日志补回漏收的副本，维护持仓与盈亏并发送给 kunlun-data（K17），回答 dispatch 转来的客户端持仓、账户盈亏与委托盈亏查询（K15）。它的标价来自 kunlun-quote 推送的 K 线（K18，中台主机 → 交易主机 `:9130`）。
- 交易主机上的 `kunlun-quote` 为三个订阅方声明的 A 股商品提供 5 分钟 K 线：order（K19，有挂单的商品）、position（K18，需要标价的商品）与 gateway（K22，网关主机 → 交易主机 `:9130`，所有已连接客户端订阅的并集）。订阅持续到订阅方将其移除为止。
- 行情类请求由 gateway 自己回答：订阅属于连接；K 线分页与每日商品档分页来自 kunlun-data（K23，网关主机 → 中台主机 `:9110`），它以只读方式读取 kunlun-quote 的表。

</details>

## 🧩 组件

| 组件 | 说明 | 指南 |
|---|---|---|
| 昆仑交易终端 | 桌面交易 App（egui）：委托、持仓、计划、任务、含成交的 5 分钟走势图、已签名的在线更新 | [使用说明](apps/kunlun-trading-app/package/README.md)（英文） |
| 昆仑经理人 | 桌面经理人 App（Tauri 与 React）：基金、经理人、账户、银行、风控、任务、系统公告 | [使用说明](apps/kunlun-manager-app/package/README.zh-CN.md)（[English](apps/kunlun-manager-app/package/README.md)） |
| 昆仑酱 | AI 交易搭档（egui）：以交易 App 的走势图、委托表单与表格为底，加上一位会聊天、画图、在图上讲解，并用你接上的模型操作同一个账户的角色；从源码运行 | [README](apps/kunlun-chan/README.md)（英文） |
| `kunlun-cli`、`kunlun-secret` | 命令行客户端；密码、证书与更新签名 | [docs/development.md](docs/development.md)（英文） |
| SDK | `kunlun-client`（交易）、`kunlun-manager-client`（经理人） | [交易](sdk/client/rust/README.zh-CN.md)、[经理人](sdk/manager/rust/README.md)（英文） |

使用 Rust 2021（最低版本 1.94）、egui、Tauri 2、React 19，以及 MySQL 8.4 或 SQLite 构建。

<details>
<summary>服务与库（九个服务）</summary>

| 服务 | 主机 | 职责 |
|---|---|---|
| `kunlun-gateway` | 网关主机 | 互联网客户端入口：TLS 终止、连接防护，把客户端连接转发给 dispatch；行情由它自己提供：按连接订阅 5 分钟 K 线（来自 kunlun-quote）、K 线分页与每日商品档分页（来自 kunlun-data），以及每个新商品档版本的通知 |
| `kunlun-dispatch` | 中台主机 | 会话管理：互联网客户端（经 gateway）登录、委托上行、回报与状态分发 |
| `kunlun-account` | 中台主机 | 账户服务：委托受理关卡、委托编号分配、分片风控（每个账户按币种的当日交易额度与按商品的库存水平，由经理人设置；每个市场可设为关闭、试运行或强制）、委托与回报缓存（WAL）、每日下发中的账户任务（查询与变更通知）；中台收单：交易时段外送出的 A 股当日限价单在 account 中等待，于下一个交易日 09:29 按到达顺序送出 |
| `kunlun-reply` | 中台主机 | 回报接收：校验 FIX 回报、分配 reply_seq、转发给 dispatch |
| `kunlun-system` | 中台主机 | 协调：委托编号与 reply_seq 号段、按市场暂停交易、委托心跳、启动子进程（kunlun-data 崩溃后重启）；经理人 App 的后端：用户、基金、账户、基金银行及其账本、账户的风控设置与每日风控基准、基金的任务（按截止日期为每个账户与商品设置目标，每天 08:00 判定）、每日下发给 dispatch、account 与 position、基金盈亏、从 kunlun-data 读取的商品档、紧急暂停账户、系统公告，以及交易 App 的已签名更新版本；其数据由 kunlun-data 存储 |
| `kunlun-data` | 中台主机 | 数据服务，唯一能访问共享数据库 `kunlun`（MySQL 或 SQLite）的服务：存储业务日志事件、审计记录以及持仓与盈亏，数据库不可用时先写本地暂存；以只读方式从 kunlun-quote 的 K 线回答 gateway 的 K 线分页，并从 kunlun-quote 的商品表回答商品档查询 |
| `kunlun-position` | 中台主机 | 持仓与盈亏：把每笔成交按先进先出记入批次（含手续费与税），按市场与币种计算五个层级（总计、基金、账户、商品、委托）的盈亏、最大回撤与恢复因子，用 kunlun-quote 推送的 K 线标价，导出到 kunlun-data，回答客户端的持仓查询 |
| `kunlun-order` | 交易主机 | 委托外壳：按市场分派到外汇与 A 股模拟撮合引擎，生成 FIX 4.4 回报；A 股委托立即成交（`instant`），或按 kunlun-quote 的 5 分钟 K 线成交（`quote_bar`：触价规则，按限价或更优的 K 线开盘价成交，数量不超过该 K 线的成交量） |
| `kunlun-quote` | 交易主机 | 行情：按计划从录制文件（默认）或你配置的 HTTP 来源读取订阅方（order、position、gateway）声明的商品的 A 股 5 分钟 K 线，并把每根新的或有变化的 K 线推送给它们；维护 A 股交易日历；在交易日 08:00 生成每日 A 股商品档（名称、状态、昨收、涨跌停），09:20 确认；有自己的存储（MySQL 数据库 `kunlun_quote` 或 SQLite） |

此外还有模拟撮合引擎库（`kunlun-sim-core`，市场规则在 `kunlun-sim-fx` 与 `kunlun-sim-cna`，以及 A 股委托的 K 线撮合）、kunlun-data 与 kunlun-quote 共用的数据库库 `kunlun-db`、风控引擎库 `kunlun-risk`（供 kunlun-account 使用，附日志工具 `risk-wal`）、kunlun-system 数据库的表结构 `kunlun-system-schema`、三个桌面 App、两个 Rust SDK 与两个命令行工具：

- **昆仑交易终端**（`kunlun-trading-app`，egui）：委托、持仓及其盈亏、含目标与当日风控额度的计划、账户的任务、委托商品的 5 分钟走势图与账户成交、来自商品档的商品名称、已签名的在线更新。
- **昆仑经理人**（`kunlun-manager-app`，Tauri 与 React）：基金、经理人、账户、银行、转账、账本、盈亏、风控、任务、商品档、系统公告；经由 gateway 连接 kunlun-system。
- **昆仑酱**（`kunlun-chan`，egui）：以交易 App 的走势图、委托表单与表格组成的 AI 交易搭档；模型可以是支持 Agent Client Protocol 的代理，或你自己的 OpenAI 兼容 API。
- **SDK**：`kunlun-client`（交易客户端协议）与 `kunlun-manager-client`（经理人协议）。
- **工具**：`kunlun-cli`（互联网客户端，包括 `kunlun-cli manager`）与 `kunlun-secret`（为 `.env` 生成密码哈希、数据库密码与 ClOrdID 密钥，gateway 的私有 CA 与 TLS 证书，更新签名）。

</details>

<details>
<summary>目录结构</summary>

```text
common/                 kunlun-common: wire protocol, FIX report dialect, market and account models,
                        reliable channels, stub interfaces
services/               gateway, dispatch, account, order, reply, system, data, position, quote
libs/                   simulated matching engines (kunlun-sim-core, kunlun-sim-fx, kunlun-sim-cna), database
                        library (kunlun-db), risk engine (kunlun-risk), kunlun-system's database schema
                        (kunlun-system-schema)
apps/                   kunlun-trading-app (desktop trading App), kunlun-manager-app (desktop manager App),
                        kunlun-chan (AI trading partner)
tools/                  kunlun-cli (command-line client), kunlun-secret (secrets, certificates, signing keys)
sdk/                    kunlun-client (trading SDK), kunlun-manager-client (manager SDK)
tests/e2e/              kunlun-e2e: end-to-end tests that start the real service binaries
configs/dev/            offline template configuration and shared sample data (no addresses or secrets)
configs/examples/       configuration examples (HTTP market-data sources, with placeholders)
configs/app-connection/ connection profiles of the desktop Apps (dev: local gateway; release: packaged into releases)
.env.example            template of the git-ignored .env with host addresses, secrets, and database settings
deploy/systemd/         systemd units for the nine services
deploy/compose/         configuration overrides for docker-compose.dev.yml
deploy/mysql/           MySQL 8.4 test server (Docker Compose)
deploy/README.md        three-machine installation guide
scripts/dev/            start and stop (start-all, stop-all, and the per-host prepare-host, start-gateway-host,
                        start-proxy-host), build-release, pack-client, pack-manager, run-client, run-manager,
                        new-gateway-ca, publish-update, announce, check-versions, third-party-licenses
scripts/ci/             repository checks of CI: links, translation headers, machine-specific strings
.github/                CI workflows, Dependabot, issue and pull request templates
docs/                   documentation
Dockerfile              builder and runtime image used by docker-compose.dev.yml
docker-compose.dev.yml  three-machine simulation
```

</details>

<p align="right"><a href="#top">返回顶部</a></p>

## 📚 文档

文档网站 [fatfingererr.github.io/kunlun](https://fatfingererr.github.io/kunlun/) 提供英文、简体中文与繁體中文。所有文档都以英文为原文。

| 从这里开始 | 网站 | 仓库 |
|---|---|---|
| 快速入门 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/getting-started/) | [docs/getting-started.zh-CN.md](docs/getting-started.zh-CN.md) |
| 使用发布安装包 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/downloads/) | [docs/getting-started.zh-CN.md](docs/getting-started.zh-CN.md#使用发布安装包) |
| 交易终端使用说明 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/features/trading-terminal/) | [使用说明](apps/kunlun-trading-app/package/README.md)（英文） |
| 经理人使用说明 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/features/manager/) | [使用说明](apps/kunlun-manager-app/package/README.zh-CN.md) |
| 架构 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/architecture/) | [docs/architecture.md](docs/architecture.md)（英文） |
| 配置 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/reference/configuration/) | [docs/configuration.md](docs/configuration.md)（英文） |
| 协议 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/reference/) | [docs/protocols/](docs/protocols/client-v1.md)（英文） |
| 术语表 | [网站](https://fatfingererr.github.io/kunlun/zh-cn/glossary/) | [docs/glossary.md](docs/glossary.md) |

<details>
<summary>全部文档</summary>

所有文档都以英文为原文。标有“简体中文”或“繁體中文”的文档另有简体中文或繁体中文译本；深度参考文档（配置、协议、架构）只有英文。

| 文档 | 内容 |
|---|---|
| [docs/getting-started.md](docs/getting-started.md) | 从克隆仓库到在交易 App 中下单，全程离线（[简体中文](docs/getting-started.zh-CN.md)、[繁體中文](docs/getting-started.zh-TW.md)） |
| [docs/architecture.md](docs/architecture.md) | 服务、拓扑、连接矩阵 K1–K31、委托与回报的生命周期、持仓与盈亏、行情、经理人功能、风控、任务、每日商品档、可靠性 |
| [docs/development.md](docs/development.md) | 构建、测试、在本机运行全部服务、命令行工具、SDK 示例 |
| [docs/configuration.md](docs/configuration.md) | 每个配置段与键、`clients.toml`、`instruments.toml`、App 的 `connection.env` 与 `.env` |
| [docs/deployment.md](docs/deployment.md) | 部署模式、端口与防火墙、启动顺序、NTP、TLS、持久化数据、监控、各功能的上线步骤 |
| [deploy/README.md](deploy/README.md) | 在三台主机上以 systemd 逐步安装 |
| [docs/operations/release-trading-app.md](docs/operations/release-trading-app.md) | 发布可在线更新的交易 App 版本（[简体中文](docs/operations/release-trading-app.zh-CN.md)） |
| [docs/operations/release-github.md](docs/operations/release-github.md) | 在 GitHub Releases 发布某个版本的安装包、连接包、为用户开通（[简体中文](docs/operations/release-github.zh-CN.md)） |
| [docs/protocols/client-v1.md](docs/protocols/client-v1.md) | 客户端帧 v1：登录、消息、行情、K 线与商品档分页、目标、风控计划、任务、经理人协议 |
| [docs/protocols/update-v1.md](docs/protocols/update-v1.md) | 交易 App 更新协议：版本、清单与签名、文件下载 |
| [docs/protocols/fix-dialect.md](docs/protocols/fix-dialect.md) | 昆仑的 FIX 4.4 执行回报方言 |
| [docs/protocols/internal.md](docs/protocols/internal.md) | 内部协议 K2、K4–K19、K22–K28、K30、K31 |
| [services/system/PROTOCOL.md](services/system/PROTOCOL.md) | kunlun-system：号段、控制、每日下发、启动器、紧急通道、管理接口 |
| [docs/error-codes.md](docs/error-codes.md) | 拒绝码与错误目录 |
| [docs/glossary.md](docs/glossary.md) | 术语表，含各 App 的中文用语 |
| [configs/README.md](configs/README.md) | 配置文件与查找规则 |
| [apps/kunlun-trading-app/package/README.md](apps/kunlun-trading-app/package/README.md) | 昆仑交易终端使用说明（简体中文版筹备中） |
| [apps/kunlun-manager-app/package/README.md](apps/kunlun-manager-app/package/README.md) | 昆仑经理人使用说明（[简体中文](apps/kunlun-manager-app/package/README.zh-CN.md)） |
| [apps/kunlun-chan/README.md](apps/kunlun-chan/README.md) | 昆仑酱：运行方式、接上模型、文件与源码结构 |
| [sdk/client/rust/README.md](sdk/client/rust/README.md) | 交易客户端 SDK `kunlun-client`（[简体中文](sdk/client/rust/README.zh-CN.md)，部分翻译） |
| [sdk/manager/rust/README.md](sdk/manager/rust/README.md) | 经理人 SDK `kunlun-manager-client` |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 构建、测试、提交与签署规则、翻译（[简体中文](CONTRIBUTING.zh-CN.md)） |
| [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) | 贡献者公约 2.1（[简体中文](CODE_OF_CONDUCT.zh-CN.md)） |
| [SECURITY.md](SECURITY.md) | 漏洞报告、威胁模型、更新签名公钥（[简体中文](SECURITY.zh-CN.md)） |
| [DISCLAIMER.md](DISCLAIMER.md) | 关于模拟、投资建议、受监管用途与行情数据的条款（[简体中文](DISCLAIMER.zh-CN.md)、[繁體中文](DISCLAIMER.zh-TW.md)） |
| [NOTICE](NOTICE) | 第三方资源、录制的测试数据、名称与关联关系 |
| [CHANGELOG.md](CHANGELOG.md) | 各版本的变更 |

</details>

## 🚧 项目状态

昆仑目前是 0.x 版本，由一位维护者以尽力而为的方式维护：不承诺 issue、拉取请求（PR）或提问的响应时间。在 1.0 之前，协议、配置键、存储格式与 API 可能在次版本之间发生不兼容的变化；变更记录见 [CHANGELOG.md](CHANGELOG.md)。

## 🤝 贡献与安全

欢迎报告问题、提问与提交拉取请求；请先阅读 [CONTRIBUTING.zh-CN.md](CONTRIBUTING.zh-CN.md)，较大的变更请先开 issue 讨论。拉取请求中的每个提交都要带 DCO 的 `Signed-off-by` 行。安全漏洞请通过 GitHub 的[私密漏洞报告](https://github.com/fatfingererr/kunlun/security/advisories/new)提交，切勿开公开 issue（[SECURITY.zh-CN.md](SECURITY.zh-CN.md)）。昆仑的开发借助 AI 编程助手，主要是 Claude Code；每项变更在合并前都由维护者审阅，借助助手完成的提交会在 `Co-Authored-By` 尾注中注明（[AI 辅助贡献的规则](CONTRIBUTING.zh-CN.md#ai-辅助的贡献)）。所有参与者都须遵守[行为准则](CODE_OF_CONDUCT.zh-CN.md)。

## 📃 许可证

MIT；见 [LICENSE](LICENSE)。第三方资源及其许可证列在 [NOTICE](NOTICE) 中。昆仑是模拟器：使用之前请阅读[免责声明](DISCLAIMER.zh-CN.md)。

<p align="right"><a href="#top">返回顶部</a></p>
