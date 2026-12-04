<!-- translation-of: docs/operations/release-github.md sha256:72f03935db90 -->
[English](release-github.md) | **简体中文**

# 在 GitHub 发布（各平台安装包）

本手册把交易 App 与经理人 App 的一个版本，以 GitHub Release 安装包的形式发布给 Windows、macOS 与 Linux，并让下载的人连上你的网关：一次性准备、每次发版、连接包，以及为用户开通。交易 App 的在线更新是另一条渠道，有自己的手册 [release-trading-app.md](release-trading-app.zh-CN.md)；两者的交汇处见 §3 第 8 步。

相关文档：更新协议 [protocols/update-v1.md](../protocols/update-v1.md)；签名密钥 [deployment.md §7.10](../deployment.md#710-trading-app-update-signing-key)；用户拿到安装包之后怎么做 [getting-started.md](../getting-started.zh-CN.md#使用发布安装包)。

## 1. 概览

**中性安装包。** GitHub 上的安装包不含连接设置，也不含 CA：没有 `connection.env`、`certs/ca.pem`、`.env`。包里只有 `connection.env.example`（键名加一个占位地址）与 `certs/README.md`，所以你的网关地址不会出现在公开页面上。运营者给每位用户一个**连接包**（§4），里面是缺少的两个文件。自己使用的包（`--profile release`）仍然带着真实连接，绝不上传到 GitHub。

**谁做什么。**

| 步骤 | 在哪里 | 做什么 |
|---|---|---|
| 演练与构建 | GitHub Actions，`.github/workflows/release.yml` | 为 Windows（x86_64）、macOS（universal）与 Linux（x86_64，glibc 2.35 或更新）构建两个 App 的中性安装包，检查包里没有连接文件、CA 或密钥，生成一份 `SHA256SUMS`，为每个文件证明构建来源，并建立**草稿** release |
| 签名 | 发版机，`scripts/dev/release-sign.ps1` | 下载草稿，验证来源证明与校验值，用离线的更新密钥签署 `SHA256SUMS` |
| 更新渠道（可选） | 发版机 | 用同一批可执行文件生成已签名的更新目录，再用 `publish-update.ps1` 上架 |
| 发布 | 发版机 | `gh release edit --draft=false` |

更新签名密钥从不离开发版机，CI 没有任何 secret。GitHub 与在线更新的可执行文件是同样的字节：`release-sign.ps1 -UpdateLayout` 用 release 里的 Windows zip 与 macOS tar.gz 生成更新目录，不再重新编译。

**一个 release 的文件**（`<version>` 即 `X.Y.Z`）：

| 文件 | Windows x86_64 | macOS universal | Linux x86_64 |
|---|---|---|---|
| 交易 App | `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| 经理人 App | `kunlun-manager-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-manager-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-manager-app-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| 经理人 App 安装程序 | `kunlun-manager-app_<version>_x64-setup.exe` | | |
| 校验值 | `SHA256SUMS`（每个文件一行 `<sha256>  <name>`），签名之后另有 `SHA256SUMS.minisig` | | |

支持程度：Windows 上两个 App 都支持；macOS 支持交易 App（经理人 App 为实验性）；Linux 桌面上两个 App 都是实验性。安装包没有代码签名（没有 Authenticode 签名，也没有 Apple Developer ID）；release 说明会告诉用户如何应对 SmartScreen 与 Gatekeeper。

**App 从哪里更新。** 交易 App 从不连接 GitHub。它的更新检查只连它所设置的网关（`connection.env`，登录期间则是该会话的网关），并且只信任编进可执行文件的更新公钥（`apps/kunlun-trading-app/update-keys/`）。因此，更新之后用户的 `connection.env` 是什么，由**你的**网关的更新目录决定（更新会整份替换这个文件，但从不动 `certs/ca.pem`）；把 App 指向别人网关的用户，会从那个网关更新，或者根本不更新。所以你的更新目录里的 `connection.env` 必须对所有连到你这里的人都可用；连接包带的是同样的字节（§4）。

## 2. 一次性准备

1. **不可变 Release。** 在仓库设置中启用不可变 release（Settings，General，Releases），已发布 release 的文件之后就不能再修改或删除。
2. **标签。** 已推送的 `v*` 标签不得移动；用标签 ruleset 保护（禁止删除与更新）。出了问题的 release 由下一个版本来修正。
3. **网关可达。** 对你网络之外的用户，只在路由器上把网关端口（TCP 8888、8889、8890）转发到网关主机；不要用 DMZ，也不要全部转发，因为该主机还运行其他服务（ssh、远程桌面）。给网关主机在你的网络内一个固定地址，并确认路由器的 WAN 地址是公网地址，而不是运营商级 NAT 的地址。从你网络之外测试这三个 TCP 端口（`nc -vz <home-public-address> 8888`，或 `Test-NetConnection <home-public-address> -Port 8888`）。测试时不要反复登录：握手失败会计入网关对来源地址的封锁（[deployment.md](../deployment.md)）。
4. **有固定到期日的 CA。** 服务器证书的主体备用名称必须包含用户写在 `connection.env` 里的地址（`<home-public-address>`），客户端用连接包里的 CA 验证网关。建立 CA 与服务器证书时给定固定的到期日（完整的更换流程见 [release-trading-app.md](release-trading-app.zh-CN.md#8-ca-证书与手动分发的安装包) §8）：

   ```powershell
   .\scripts\dev\new-gateway-ca.ps1 -NotAfter <yyyy-mm-dd> -Name 'kunlun gateway CA <yyyy-mm-dd>' `
       -OutDir <ca-dir>\<new-ca> -ServerDir <ca-dir>\<new-ca>\gateway `
       -San <home-public-address>,127.0.0.1,localhost
   ```

   地址只写在命令行上，绝不写进受版本控制的文件。`ca.key` 离线保管。打包会拒绝剩余有效期不足 30 天的 CA，所以这张 CA 能制作连接包的最后一天是它到期前 30 天；在此之前做好下一张 CA，交给留下来的用户。
5. **发版设置。** `configs/app-connection/release.env`（被 git 忽略，由 `release.env.example` 复制而来）写你的网关地址（`<home-public-address>:8888`）；`scripts/dev/release.local.ps1` 指明签名密钥与 CA（`KeyFile`、`ReleaseCa`）。它们只留在发版机上。
6. **签名密钥。** 更新密钥与它的备份只生成一次（[release-trading-app.md §2.1](release-trading-app.zh-CN.md#21-签名密钥)）。`kunlun-secret` 用 release 构建运行（`cargo build --release --locked -p kunlun-secret`）；`release-sign.ps1` 会在 `target\` 或 `$env:CARGO_TARGET_DIR` 中找到它，也可以用 `-SecretExe` 指定。
7. **GitHub CLI。** 在发版机上执行 `gh auth login`；`release-sign.ps1` 用它下载草稿、验证来源证明、上传签名。

## 3. 每次发版

1. **版本与说明。** 把版本号升到所有出现的地方（`scripts\dev\check-versions.ps1` 必须通过），把 `CHANGELOG.md` 的 `[Unreleased]` 条目移到 `## [X.Y.Z] - YYYY-MM-DD` 之下，并新开一个空的 `[Unreleased]`。该段落的文字会成为 release 说明的开头。可选：撰写 App 内的更新说明 `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json`。
2. **检查。** 运行 `python scripts/ci/check_translations.py`、`check_links.py` 与 `check_forbidden.py`；推送到 master，等 CI 全绿。
3. **演练。** 在当前 master 上构建全部内容，但不建立 release：

   ```bash
   gh workflow run release.yml -f ref=master
   ```

   这次运行会构建三个平台，检查文件名以及包里没有 `connection.env`、`ca.pem`、`.env` 或密钥，并把安装包留作 workflow 产物。在标签出现之前，靠它发现 macOS 或 Linux 的构建问题。
4. **打标签。** `git commit -m "release: vX.Y.Z"`、`git tag -a vX.Y.Z -m "vX.Y.Z"`、`git push origin master vX.Y.Z`。标签、工作区版本与 changelog 段落不一致时，workflow 会立即失败。已推送的标签不会移动。
5. **草稿。** 标签触发的运行会建立草稿 release `vX.Y.Z`，带全部文件、`SHA256SUMS`、来源证明，以及来自 `.github/release-template.md` 的 release 说明。在 Releases 页面检查（此时公众还看不到）。
6. **服务器。** 版本改动了服务器时，先部署服务器（[release-trading-app.md §2.6](release-trading-app.zh-CN.md#26-部署顺序)）：新版 App 用到的功能必须在发布 App 之前已上线。
7. **签名。** 在发版机上：

   ```powershell
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z             # 下载、验证、签名；不上传任何东西
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -Upload     # 同上，并把 SHA256SUMS.minisig 附到草稿上
   ```

   脚本会拒绝不是草稿的 release，检查下载的文件恰好是所列的文件，对每个文件运行 `gh attestation verify`，核对 `SHA256SUMS` 的每一行，用 `kunlun-secret sign-file` 签署（密钥密码只问一次），并用 `apps/kunlun-trading-app/update-keys/update.pub` 验证签名。用户之后可以用标准工具检查：`minisign -Vm SHA256SUMS -p update.pub`。

   脚本在下载或签名之前先检查所有能检查的条件（`gh` 已登录、草稿、密钥文件、`kunlun-secret`），重跑时会接续上次的进度：先取 `SHA256SUMS`，本地文件的 SHA-256 一致就保留，只下载其余的；已记录在 `<OutDir>\attested.txt` 的来源证明不再验证；`SHA256SUMS.minisig` 已通过验证时不再签名（也不再询问密码）；草稿里已有同样的签名时不再上传。`-Fresh` 会忽略以上全部。
8. **更新渠道（可选）。** 加上 `-UpdateLayout`，用 release 里的可执行文件生成更新目录 `dist\updates\windows\X.Y.Z` 与 `dist\updates\macos\X.Y.Z`（不编译；需要本检出里有该标签、Git Bash、发版连接文件与发版 CA），然后照常签名、验证、上架。更新目录由该标签处的临时 worktree 里的脚本生成，脚本事后会删除它，所以检出里尚未提交的改动不会阻碍发版。目录里已有 `update-manifest.json` 的平台会跳过（要重建就删除该目录），已签名的目录从不改动。`-LayoutOnly` 只用 `<OutDir>` 里已有的文件生成这些目录，完全不调用 GitHub，因此已发布的 release 也能用；它需要 `SHA256SUMS` 与两个交易 App 压缩包，且这两个压缩包要已由之前的运行记录在 `attested.txt` 中：

   ```powershell
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -UpdateLayout
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -LayoutOnly              # 只生成更新目录，不碰 GitHub
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Step sign,verify
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target local     # 先上本地集群
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod
   ```

   从本地集群试用到通知用户的步骤，见 [release-trading-app.md §3](release-trading-app.zh-CN.md#3-每次发版)（其中第 6 至 8 步）。不是每个版本都要更新；每个标签都有 GitHub release。
9. **发布。** 检查文件清单、release 说明与签名，然后：

   ```bash
   gh release edit vX.Y.Z --draft=false
   ```

   启用不可变 release 后，文件之后不能再改。之后才发现的问题，在 release 说明里公告（标为预发布），由下一个版本修正；更新渠道撤回版本的做法见 [release-trading-app.md §4](release-trading-app.zh-CN.md#4-撤回版本)。
10. **事后。** 从已发布的 release 下载一个文件，把它的哈希与 `SHA256SUMS` 对照；在一台干净的机器上走一遍下载、验证、连接包、登录（§5 与 [getting-started.md](../getting-started.zh-CN.md#使用发布安装包)）。告诉用户是否需要更新、是否需要新的连接包。
11. **文档网站。** 确认文档网站显示的是最新的 `CHANGELOG.md`。

标签已存在而 CI 运行失败时，什么都不会发布；修正就是下一个版本，所以先演练。

## 4. 连接包

连接包是给所有用户的一个小压缩包；它与 App 版本无关，只有网关地址或 CA 变化时才重做。

```powershell
.\scripts\dev\make-connection-pack.ps1 -Ca <ca-dir>\ca.pem
```

```bash
scripts/dev/make-connection-pack.sh --ca <ca-dir>/ca.pem
```

它把 `kunlun-connection-pack-<yyyymmdd>.zip`（没有 `zip` 时为 `.tar.gz`）写到 `dist/connection-pack/`，该目录被 git 忽略：

| 文件 | 内容 |
|---|---|
| `connection.env` | release 配置（`release.env`）的连接文件，与每个更新目录里的字节完全相同 |
| `certs/ca.pem` | CA 证书；加上 `-AdditionalCa <file>`（`--additional-ca`）时，新旧两张 CA 放在同一个文件里，用于更换 CA 的过渡期 |
| `README-first-steps.txt` | 各 App 与各系统上文件的放置位置、如何核对 CA 文件，中英文对照 |
| `CONNECTION-SHA256.txt` | 两个文件的 SHA-256 |

写入任何内容之前，脚本会像打包那样检查连接文件与 CA（地址有效、无私钥、只含 CA 证书、至少剩 30 天；`-AllowExpiringCa` 接受更少），并拒绝被受版本控制的文件带有的公网地址。它最后一行日志是连接包所含 CA 文件的 SHA-256：用电话把前 8 位和后 8 位念给用户。

连接包含有你真实的网关地址。请通过私密渠道交付（加密消息、有时效的私有链接），绝不通过 GitHub，连接包与 `release.env` 也不要放进仓库。

## 5. 为用户开通

1. 在经理人 App 中建立交易账号（市场、风控、初始资金）；密码可以自己设定，也可以生成一次性密码（只显示一次）。交易用户不能自己修改密码，忘记密码就在经理人 App 中重设。
2. 通过私密渠道发送连接包（§4）；账号与密码用另一条消息或另一个渠道发送。
3. 用电话念出 `certs/ca.pem` 的 SHA-256 的前 8 位和后 8 位；用户自己计算（`Get-FileHash`、`shasum -a 256`、`sha256sum`）并对照。
4. 用户按 [使用发布安装包](../getting-started.zh-CN.md#使用发布安装包) 操作并登录一次；在经理人 App 中确认看得到这次登录。
5. 要停用某位用户，在经理人 App 中停用该账号（停用的账号只有在密码正确时才会被告知已停用）。要让所有持有该 CA 的人都连不上，就更换 CA（[release-trading-app.md §8](release-trading-app.zh-CN.md#8-ca-证书与手动分发的安装包)），并把新连接包发给留下来的用户。

地址或 CA 变化时，制作并发送新的连接包；Windows 与 macOS 上的交易 App 会在下次更新时拿到新的 `connection.env`，Linux 上的 App 与经理人 App 只能从新的连接包获得。
