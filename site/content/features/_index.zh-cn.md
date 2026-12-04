+++
title = "功能"
description = "昆仑包含什么：交易终端、经理人 App，以及它们背后的服务与工具。"
template = "section.html"

[extra]
translation_of = "site/content/features/_index.md"
source_sha = "81964e40fa01"
+++

昆仑由三个协同工作的部分组成。每个部分都只是模拟：不连接任何券商或交易所，也不会执行任何真实交易。

## 交易终端

{{ link(to="features/trading-terminal", text="昆仑交易终端") }}是账户持有人用来交易的桌面 App。它可以发送外汇货币对与中国 A 股的限价委托并跟踪委托，显示持仓及其盈亏、含目标与风控额度的计划、账户的任务，以及该商品的 5 分钟 K 线，K 线上标出账户自己的成交。

## 经理人

{{ link(to="features/manager", text="昆仑经理人") }}是运营社群的人使用的 App：创建基金、经理人与账户，给银行入金，向账户划拨资金，设置风控额度，定义任务，查看各基金的每日盈亏，并发布维护公告。

## 服务与工具

{{ link(to="features/services", text="服务与工具") }}是两个 App 所连接的对象：TLS 网关、会话与委托路由、含风控的账户处理、模拟撮合引擎、仓位与损益、行情，以及唯一访问数据库的数据服务。命令行客户端与两个 Rust SDK 使用与 App 相同的协议。

## 接下来去哪里

- 在{{ link(to="gallery", text="图库") }}中查看 App 的实际运行。
- 按{{ link(to="getting-started", text="快速入门") }}在一台机器上离线运行整个系统。
- 在{{ link(to="downloads", text="下载") }}页下载 App（你需要网关运营者提供的连接包）。
- 在{{ link(to="architecture", text="架构") }}中了解各部分如何配合。
