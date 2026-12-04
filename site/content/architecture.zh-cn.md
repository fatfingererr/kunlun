+++
title = "架构"
description = "三台主机、从客户端到撮合引擎再返回的委托路径、FIX 4.4 回报，以及服务之间的可靠通道。"

[extra]
translation_of = "site/content/architecture.md"
source_sha = "b9615ae600c6"
+++

昆仑以九个服务运行在三台主机上。只有网关主机上的网关面向互联网；其他服务通过私有网络相互通信。客户端（两个 App 与 `kunlun-cli`）通过 TLS 连接到网关。

{{ figure(id="D01", alt="三台主机及其服务的示意图：网关主机上是 gateway，中台主机上是 dispatch、account、reply、system、data 与 position，交易主机上是 order 与 quote；实线表示委托与回报，虚线表示行情与数据", caption="三台主机上的服务。实线传送委托与回报，虚线传送行情与数据。") }}

## 三台主机

| 主机 | 服务 | 角色 |
|---|---|---|
| 网关主机 | `kunlun-gateway` | 互联网入口：TLS 终结、连接防护、按连接的行情订阅、K 线分页与商品档分页 |
| 中台主机 | `kunlun-dispatch`、`kunlun-account`、`kunlun-reply`、`kunlun-system`、`kunlun-data`、`kunlun-position` | 会话、含风控的账户处理、回报接收、协调与经理人后端、数据库、持仓与盈亏 |
| 交易主机 | `kunlun-order`、`kunlun-quote` | 模拟撮合与行情 |

开发时，所有服务从 `configs/dev/` 运行在同一台机器上；用 Docker Compose 的三容器模拟可以重现三台主机的布局。

## 委托的路径

1. 客户端把委托发送给网关（TLS，端口 8888，备用端口 8889 与 8890）。
2. 网关把它转发给 **dispatch**，由 dispatch 管理会话与登录。
3. Dispatch 把它交给 **account**，由 account 分配委托编号并执行风控：账户每个币种的当日交易额度与每个商品的库存水平，每个市场可设为关闭、试运行或强制。在交易时段外送出的 A 股当日限价委托在这里的中台收单中等待。
4. Account 把它发送给 **order**，order 按市场分发给模拟的外汇或 A 股撮合引擎。
5. 引擎的结果以 **FIX 4.4 成交回报**的形式返回给 **reply**，reply 校验、编号后转发给 dispatch。
6. Dispatch 把回报推送给该账户的每个会话，并把一份副本转发给 account；**position** 从 reply 收到每条回报的副本，并把它记入先进先出批次。

{{ figure(id="D02", alt="一笔委托从客户端经 gateway、dispatch、account 与 order，再以 FIX 回报经 reply 与 dispatch 返回的旅程示意图", caption="一笔委托及其回报的旅程。") }}

## 可靠性

两个服务之间的每条链路都是可靠通道：消息带序号，在被确认之前留在发件箱中，重新连接后会再次发送。每一跳只有在下游确认之后才向上游提交，所以 account 至少会收到每条回报一次，并按 FIX 标签 49、56 与 34 去重。`kunlun-data` 是唯一连接数据库的服务，业务路径从不等待它：数据库不可用时，它先把数据暂存起来。

## 行情

`kunlun-quote` 提供它的三个订阅方所声明的 A 股商品的 5 分钟 K 线：order（挂单所涉商品）、position（它要标价的商品）与网关（已连接客户端订阅内容的并集）。默认情况下它读取录制文件；HTTP 来源是需要你自行配置的选项。网关自己回答客户端的行情请求，从数据服务读取 K 线分页与每日商品档。

## 持仓、盈亏与经理人

`kunlun-position` 把每笔成交记入含手续费与税的先进先出批次，并按市场与币种在五个层级（总计、基金、账户、商品、委托）保存盈亏，含最大回撤与恢复因子。`kunlun-system` 是经理人 App 的后端：基金、经理人、账户、银行及其账本、风控设置、任务、向其他服务每日下发目录、公告，以及交易 App 的签名更新发布。

## 延伸阅读

- 完整的连接矩阵、生命周期与可靠性设计见{{ link(to="reference/architecture", text="架构参考文档", en=true) }}（英文）。
- {{ link(to="features/services", text="服务与工具") }}列出每个服务的作用。
- {{ link(to="reference", text="参考文档") }}索引了配置、部署与协议文档。
