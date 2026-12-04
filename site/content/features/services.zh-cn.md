+++
title = "服务与工具"
description = "昆仑背后的九个 Rust 服务、命令行客户端、两个 SDK 与密钥工具。"

[extra]
translation_of = "site/content/features/services.md"
source_sha = "785e0b2a93d7"
+++

昆仑由九个 Rust 服务、一个命令行客户端、两个 Rust SDK 和一个密钥工具组成。这些服务运行在三台机器（A、B 与 C）上；开发时则用模板配置把它们全部运行在同一台机器上。

## 九个服务

| 服务 | 机器 | 作用 |
|---|---|---|
| `kunlun-gateway` | A | 来自互联网的唯一入口：TLS、连接防护，把客户端连接转发给 dispatch；它还提供行情（5 分钟 K 线订阅、K 线分页与每日商品档） |
| `kunlun-dispatch` | B | 会话：客户端登录、委托上行，以及回报与状态的分发 |
| `kunlun-account` | B | 账户处理：委托受理关口、委托编号、分片风控（每个币种的当日交易额度与每个商品的库存水平，每个市场可设为关闭、试运行或强制）、委托与回报缓存、账户的任务，以及 A 股当日限价委托的中台收单 |
| `kunlun-reply` | B | 回报接收：校验 FIX 回报、编号并转发给 dispatch |
| `kunlun-system` | B | 协调与经理人 App 的后端：号段、交易暂停、子进程启动、用户、基金、银行、账本、风控设置、任务、每日下发、公告，以及交易 App 的签名更新发布 |
| `kunlun-data` | B | 数据服务，也是唯一能访问共享数据库（MySQL 或 SQLite）的服务：日志事件、审计记录、持仓与盈亏 |
| `kunlun-position` | B | 按先进先出批次计算的持仓与盈亏，按市场与币种统计，含最大回撤与恢复因子，标价取自 5 分钟 K 线 |
| `kunlun-order` | C | 委托外壳：按市场分发给模拟的外汇与 A 股撮合引擎，并生成 FIX 4.4 回报 |
| `kunlun-quote` | C | 行情：来自录制文件（默认）或你所配置的 HTTP 来源的 A 股 5 分钟 K 线、交易日历与每日商品档 |

一笔委托依次经过客户端、dispatch、account、order；它的回报依次经过 order、reply、dispatch。任意两个服务之间的每条链路都是带序号、发件箱与确认的可靠通道。参见{{ link(to="architecture", text="架构") }}。

## 模拟撮合

撮合引擎是库（`kunlun-sim-core`、`kunlun-sim-fx`、`kunlun-sim-cna`）。外汇委托在任何时间都立即成交。A 股委托立即成交，或按 5 分钟 K 线成交（触价规则，成交价取限价或更优的 K 线开盘价，数量不超过该 K 线的成交量）；在交易时段外送出的当日限价委托会在中台收单中等待，到下一个交易日再处理。昆仑不连接任何券商或交易所。

## 工具与 SDK

- **`kunlun-cli`** 是互联网协议的命令行客户端：登录、发送与撤销委托、查询持仓与盈亏、订阅 K 线。`kunlun-cli manager` 可完成经理人 App 能做的一切。
- **`kunlun-secret`** 生成部署所需的密钥：用于 `.env` 的密码哈希、数据库密码与委托编号密钥，网关的私有 CA 与 TLS 证书，以及更新签名密钥。
- **SDK**：`kunlun-client`（交易客户端协议）与 `kunlun-manager-client`（经理人协议），均为带示例的 Rust 库。

## 行情

昆仑不附带任何数据来源地址；它的默认配置读取录制文件。它与任何网站、供应商或交易所均无关联。如果你配置 HTTP 来源，你必须拥有该数据的权利，并遵守其提供方的条款。

## 延伸阅读

- {{ link(to="reference", text="参考文档") }}包含配置、部署与开发指南以及各项协议，为英文。
- {{ link(to="getting-started", text="快速入门") }}在一台机器上运行这些服务。
