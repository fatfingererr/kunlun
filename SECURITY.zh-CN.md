<!-- translation-of: SECURITY.md sha256:011d31313f51 -->
[English](SECURITY.md) | **简体中文**

# 安全策略

## 支持的版本

安全修复在 `master` 上进行，并随下一个版本发布。只支持最新发布的版本与 `master`；更早的版本不再修复。昆仑目前是 0.x 版本，由一位维护者以尽力而为的方式维护。

## 报告漏洞

**只通过 GitHub 的私密漏洞报告**提交漏洞：在仓库的 **Security** 页面选择 **Report a vulnerability**（<https://github.com/fatfingererr/kunlun/security/advisories/new>）。请勿为此开公开的 issue、拉取请求或讨论，也不要对不属于你自己运行的系统进行测试。

请提供：

- 受影响的组件（服务、App、SDK、脚本）及其版本或提交；
- 涉及的配置（去掉密钥等机密）；
- 重现步骤，以及攻击者能得到什么；
- 如果有，提供概念验证或修复建议。

报告会以尽力而为的方式回复，不承诺响应时间。确认的漏洞会先私下修复，再随修复它的版本以 GitHub 安全公告发布，并致谢报告者（除非报告者不希望署名）。

## 范围

在范围内：gateway 与客户端协议、登录（交易与经理人）、dispatch 的会话处理、kunlun-system 的经理人接口、客户端与经理人 SDK、交易 App 与经理人 App、交易 App 的在线更新（签名与安装）、`kunlun-secret`，以及默认的配置模板。

不在范围内：模拟成交、价格或盈亏是否正确（这些是缺陷而不是漏洞；昆仑是模拟器，见 [DISCLAIMER.zh-CN.md](DISCLAIMER.zh-CN.md)）；需要进入下述威胁模型假设为可信的内部网络才能实施的攻击；使用下列开发选项的部署；部署方自行配置的第三方数据来源。

## 威胁模型

- **只有 gateway 面向互联网。** 客户端通过 TLS 连接 `kunlun-gateway` 的 8888 端口（以及备用端口 8889 与 8890），gateway 的服务器证书由客户端信任的私有 CA 签发。gateway 按来源地址限制连接数，并在多次失败后封禁该地址（`[guard]`）。
- **内部链路假设处于可信的私有网络。** 服务之间的链路（K2–K31）在主机的私有网络上以明文 TCP 传输。每个监听端口只接受其 `allowed_peers` 中的来源地址（order：account 与 kunlun-system 所在的主机），主机的防火墙也只放行预期的对端（[deployment.md §3](docs/deployment.md#3-ports-and-firewall)，英文）。
- **DMA 默认关闭。** 除非 `enabled = true`，dispatch 的 DMA 监听端口（`[dma]`，端口 8081）不会运行；除非启用 `[dma.tls]`，它是明文 TCP。只应为可信网络中的 DMA 客户端启用它。
- **管理用 HTTP 接口只监听回环地址。** 各服务的 `/health`、`/ready`、`/metrics` 与 `/admin/*` 端点没有身份验证，绑定在 `127.0.0.1` 上；切勿绑定到其他地址。
- **经理人登录**（经理人 App、`kunlun-cli manager`）：密码以 argon2id 哈希保存；不存在的用户名也会对一个假哈希进行校验。失败次数按“用户名＋来源地址”计数：`[manager] max_failed_logins` 次失败只锁定这一组合，因此没有人能从别的地址把用户锁在外面。同一来源地址反复失败时（不论用户名），每次尝试之间都必须等待（`source_backoff_after`、`source_backoff_ms`），gateway 也会把每次因凭据被拒的经理人登录计入该地址的封禁判断。
- **交易登录**只延迟、从不锁定：密码以 argon2id 哈希保存；不存在或没有哈希的账户也会对一个假哈希进行校验，因此响应时间无法透露账户是否存在；无论账户是正常还是已停用，错误的密码都得到同样的回答，只有正确的密码才会得知账户已停用。同一账户多次登录失败后，它之后的登录会被延迟（dispatch `[login_backoff]`），dispatch 也会封禁登录反复失败的来源地址。
- **机密**（密码哈希、ClOrdID 密钥、数据库密码、CA 私钥、更新签名私钥）绝不放进仓库：主机设置与机密放在被 git 忽略的 `.env` 中，由 `kunlun-secret` 生成。

### 不可用于正式环境的开发选项

| 选项 | 作用 |
|---|---|
| `kunlun-common` 的 cargo 特性 `dev-stub` | 接受任何登录的验证器；没有任何服务启用它 |
| `kunlun-cli --insecure-dev` | 跳过对 gateway 证书的校验 |
| gateway `[tls] enabled = false` | 客户端连接使用明文 |
| gateway `[tls] dev_self_signed = true` | 没有配置固定证书时，每次启动生成开发用证书（`logs/gateway-dev-ca.pem`） |
| `configs/dev/clients.toml` 中的样本账户 | 公开的开发账户；正式环境只使用经理人 App 创建的账户 |
| order 的 `fault_reject_every_n` 大于 0 | 故障注入：每 n 个委托数据包拒绝一个 |

## 更新签名公钥

只有当 `update-manifest.json` 带有有效签名，且签名来自编译进 App 的两把 minisign（Ed25519）公钥之一时，交易 App 才会安装在线更新。这两把公钥来自 `apps/kunlun-trading-app/update-keys/`：

| 文件 | 密钥 ID | 公钥 |
|---|---|---|
| `update.pub`（主密钥，签署每个版本） | `E67FF22971F8FE80` | `RWSA/vhxKfJ/5v6UY+W5S1NstWlHic8ZlbXK5BHugaQsoTP+aamnJXLD` |
| `update-backup.pub`（备用密钥，离线保存） | `9DC49016D357D0E6` | `RWTm0FfTFpDEnaUb8eKSv+Qs1ReUo2Pyx0DAwdtEtponLvVJTnnIyVc+` |

`kunlun-trading-app --update-keys` 会打印某个可执行文件携带的公钥。要用 [minisign](https://jedisct1.github.io/minisign/) 自行检查某个版本，先用签名文件 `update-manifest.json.minisig` 验证清单，再把每个文件的大小与 SHA-256 和清单中列出的值逐一比对：

```bash
minisign -Vm update-manifest.json -p apps/kunlun-trading-app/update-keys/update.pub
minisign -Vm update-manifest.json -P RWSA/vhxKfJ/5v6UY+W5S1NstWlHic8ZlbXK5BHugaQsoTP+aamnJXLD
```

`kunlun-secret verify-update --pub <update.pub> <dir>` 会对整个版本目录执行与 App 相同的检查。自行发布版本的分叉项目，应以 `kunlun-secret update-key generate` 生成自己的密钥并替换这两个文件（[docs/operations/release-trading-app.zh-CN.md](docs/operations/release-trading-app.zh-CN.md)）。
