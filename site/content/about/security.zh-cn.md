+++
title = "安全"
description = "如何私下报告昆仑的漏洞、哪些在范围内，以及威胁模型简述。"

[extra]
translation_of = "site/content/about/security.md"
source_sha = "d2c4144624e1"
+++

本页是摘要。完整的政策见仓库中的 [`SECURITY.md`](https://github.com/fatfingererr/kunlun/blob/master/SECURITY.md)。

## 私下报告漏洞 {#reporting}

请**只通过 GitHub 的私密漏洞报告**来报告漏洞：在仓库的 **Security** 标签页中选择 **Report a vulnerability**，或打开[私密报告表单](https://github.com/fatfingererr/kunlun/security/advisories/new)。不要为此开公开的 issue、pull request 或 discussion，也不要对不是你自己运行的系统进行测试。

请提供受影响的组件与版本或提交、涉及的配置（去除其中的密钥）、复现步骤以及攻击者能获得什么，如有概念验证或修复建议也请一并提供。报告会以尽力而为的方式回复，不承诺响应时间。已确认的漏洞会先私下修复，再与修复它的发布版本一起作为 GitHub 安全公告发布，并署名报告者，除非报告者不愿具名。

## 支持的版本

安全修复在 `master` 与下一个发布版本中进行。只有最新发布版本与 `master` 受到支持。昆仑处于 0.x 版本，只有一位以尽力而为方式工作的维护者。

## 范围

在范围内：网关与客户端协议，登录（交易与经理人），dispatch 的会话处理，kunlun-system 的经理人接口，客户端与经理人 SDK，交易 App 与经理人 App，交易 App 的在线更新（其签名与安装），`kunlun-secret`，以及默认配置模板。

不在范围内：模拟成交、价格或盈亏的正确性（这些是缺陷，不是漏洞；昆仑是模拟器），需要访问威胁模型所假定可信的内部网络的攻击，使用了开发选项的部署，以及部署所配置的第三方数据来源。

## 威胁模型简述 {#threat-model}

- **只有网关面向互联网**，使用 TLS，服务器证书由客户端信任的私有 CA 颁发。它按来源地址限制连接数，并在重复失败后封锁该地址。
- **内部链路假定处于可信的私有网络中。** 每个内部监听器只接受它所配置的来源地址，主机的防火墙只放行预期的对端。
- **管理 HTTP 接口只在回环地址上提供**，没有认证；切勿把它们绑定到其他地址。
- **经理人登录**使用 argon2id 密码哈希，重复失败后只锁定“用户名加来源地址”的组合；**交易登录**只会延迟，从不锁定，所以没有人能从别的地址把账户锁在外面。
- **密钥**绝不应放进仓库：主机设置与密钥保存在由 `kunlun-secret` 创建、被 git 忽略的 `.env` 中。
- **交易 App 的更新**只有在清单带有 App 中编译进去的两个公钥之一所作的有效 minisign 签名时才会安装。

## 不得在生产环境中使用的开发选项

`dev-stub` 认证器、`kunlun-cli --insecure-dev`、没有 TLS 或使用开发证书的网关、`configs/dev/clients.toml` 中公开的示例账户，以及委托故障注入，仅用于本地开发。

## 相关页面

- {{ link(to="about/disclaimer", text="免责声明") }}
- {{ link(to="about/contributing", text="参与贡献") }}
