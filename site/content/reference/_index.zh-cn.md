+++
title = "参考文档"
description = "深度参考文档：配置、部署、开发、错误码、协议、SDK 与安装指南，均为英文。"
template = "docs_index.html"

[extra]
kind = "reference"
translation_of = "site/content/reference/_index.md"
source_sha = "bea225c50745"

[[extra.docs]]
name = "architecture"
title = "架构参考文档"
summary = "服务与职责、部署拓扑、连接矩阵 K1 至 K31、委托及其回报的生命周期、持仓与盈亏、行情、经理人功能、风控、任务、每日商品档，以及可靠性设计。"

[[extra.docs]]
name = "configuration"
title = "配置"
summary = "各服务的每个配置段与配置键、clients.toml 与 instruments.toml，以及两个 App 的 connection.env 与 .env。"

[[extra.docs]]
name = "deployment"
title = "部署"
summary = "部署模型、端口与防火墙规则、启动顺序、时间同步、TLS、持久化数据、监控，以及各项功能的上线步骤。"

[[extra.docs]]
name = "development"
title = "开发"
summary = "构建与测试、在本地运行整个系统、命令行工具与 SDK 示例。"

[[extra.docs]]
name = "error-codes"
title = "错误码"
summary = "客户端协议的拒绝码与错误目录。"

[[extra.docs]]
name = "glossary-raw"
title = "术语表（原文）"
summary = "仓库中原样编写的术语表，含中文界面所使用的术语。"

[[extra.docs]]
name = "protocols/client-v1"
title = "客户端协议 v1"
summary = "客户端帧 v1：登录、消息、行情、K 线与商品档分页、目标、风控计划、任务与经理人协议。"

[[extra.docs]]
name = "protocols/update-v1"
title = "更新协议 v1"
summary = "交易 App 的更新协议：发布版本、清单及其签名，以及文件下载。"

[[extra.docs]]
name = "protocols/fix-dialect"
title = "FIX 方言"
summary = "昆仑的 FIX 4.4 成交回报方言。"

[[extra.docs]]
name = "protocols/internal"
title = "内部协议"
summary = "服务之间的协议：K2、K4 至 K19、K22 至 K28、K30 与 K31。"

[[extra.docs]]
name = "protocols/system"
title = "kunlun-system 协议"
summary = "kunlun-system 的号段、控制、每日目录、启动器、紧急通道与管理接口。"

[[extra.docs]]
name = "sdk-client"
title = "客户端 SDK"
summary = "用于交易客户端协议的 Rust SDK kunlun-client。"

[[extra.docs]]
name = "sdk-manager"
title = "经理人 SDK"
summary = "用于经理人协议的 Rust SDK kunlun-manager-client。"

[[extra.docs]]
name = "deploy"
title = "在三台机器上安装"
summary = "用 systemd 在三台机器上逐步安装各服务，以及 MySQL 测试服务器。"

[[extra.docs]]
name = "configs"
title = "配置文件"
summary = "仓库中的配置文件及其查找规则。"
+++

这些文档是深度参考文档。它们只有英文版，与仓库中的文档相同；每个标题下的摘要说明了它涵盖的内容。完整内容请打开英文页面。
