+++
title = "常见问题"
description = "关于昆仑是什么与不是什么、数据从哪里来、连接包、安装 App、平台、语言与隐私的解答。"

[extra]
translation_of = "site/content/faq.md"
source_sha = "3cb0854cf416"
+++

## 这是真实交易吗？ {#real-trading}

不是。昆仑是供学习、研究与模拟使用的模拟器。它的撮合引擎是按简单规则成交委托的库；它不连接任何券商或交易所，也不执行任何真实交易。委托、成交、持仓、余额、银行与转账都只存在于模拟环境中。它显示的任何内容都不构成投资建议。请阅读{{ link(to="about/disclaimer", text="免责声明") }}。

## 价格从哪里来？ {#data}

昆仑不附带任何行情数据来源。它的默认配置从文件中读取少数几只证券录制的 5 分钟 K 线，这些文件只用于测试解析器和离线运行系统；它们不是数据产品，也不会持续更新。本站的截图使用合成的 K 线，并标注为模拟数据。你可以自行配置 HTTP 来源，但这样你必须拥有该数据的权利，并遵守其提供方的条款。昆仑与任何网站、供应商或交易所均无关联。

## 什么是连接包？ {#connection-pack}

你下载的发布包中不含任何连接设置。运行你所连接网关的人（运营者）会给你一个连接包：`connection.env`（地址与备用端口）和 `certs/ca.pem`（网关私有证书颁发机构的证书），外加一个账户与第一个密码。把这两个文件放在程序旁边，并通过另一个渠道向运营者确认 `ca.pem` 的 SHA-256。如果一切由你自己运行，{{ link(to="getting-started", text="快速入门") }}说明了如何生成它们。

## Windows 提示“Windows 已保护你的电脑”，macOS 拒绝打开 App，为什么？ {#smartscreen}

发布包没有用 Authenticode 证书或 Apple Developer ID 做代码签名。在 Windows 上选择“更多信息”，再选择“仍要运行”；在 macOS 上用 `xattr -dr com.apple.quarantine <folder>` 一次性移除已解压文件夹的隔离标记。请先按{{ link(to="downloads", text="下载") }}页的说明校验下载的文件。

## 支持哪些平台？ {#platforms}

| 组件 | 支持 | 实验性 |
|---|---|---|
| 服务、`kunlun-cli`、`kunlun-secret` | Linux（用 systemd 部署）；开发时可用 Windows | |
| 交易终端 | Windows、macOS | Linux 桌面 |
| 经理人 App | Windows | macOS、Linux 桌面 |

## App 支持哪些语言？ {#languages}

英文与简体中文；交易 App 默认使用英文，在**设置**中切换。App 内嵌的是其中文字体的 GB2312 子集，因此无法显示繁体中文。本站、README、免责声明与快速入门指南也有繁体中文版。

## App 会把我的数据发送到别处吗？ {#privacy}

App 只连接其 `connection.env` 中指定的网关；交易 App 也只向同一个网关检查更新。设置、日志与缓存都保存在可执行文件旁边。如果你勾选**记住账号与密码**，密码会以明文保存在可执行文件旁的 `.env` 中。本站不加载任何第三方脚本、字体或统计分析，也不设置 cookie；GitHub Pages 本身会保留访问日志。

## 我能用它交易他人的资金吗？ {#other-peoples-money}

不能。不得使用昆仑管理属于他人的资金，或经营任何受监管的业务，例如经纪、资产管理、交易场所运营或行情数据转发。将它改造为实盘交易的人，须独自负责法律与数据提供方所要求的许可与批准。

## 这个项目要花多少钱，采用什么许可证？ {#license}

昆仑免费开源，采用 {{ link(to="about/license", text="MIT 许可证") }}。它只有一位维护者，以尽力而为的方式工作，不承诺响应时间。

## 如何报告缺陷或安全问题？ {#reporting}

缺陷与问题请在 GitHub 上开一个 issue。漏洞请通过 GitHub 的私密漏洞报告私下报告，切勿在公开 issue 中提出；参见{{ link(to="about/security", text="安全") }}与{{ link(to="about/contributing", text="参与贡献") }}。
