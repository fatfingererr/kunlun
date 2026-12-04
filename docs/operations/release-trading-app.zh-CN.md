<!-- translation-of: docs/operations/release-trading-app.md sha256:3f3603024ad0 -->
[English](release-trading-app.md) | **简体中文**

# 交易 App 发版手册（在线更新）

本手册说明如何通过在线更新把新版交易 App（`kunlun-trading-app`）发给用户：一次性准备、每次发版、撤回版本、停止更新、排错，以及手动分发安装包所带的 CA 证书。实际工作由 `scripts/dev/publish-update.ps1`（Windows PowerShell 5.1+）完成；`Get-Help .\scripts\dev\publish-update.ps1 -Detailed` 列出全部参数。

相关文档：更新协议 [protocols/update-v1.md](../protocols/update-v1.md)；服务器端设置 [deployment.md §2.9](../deployment.md#29-trading-app-updates-kunlun-system)，签名密钥 [deployment.md §7.10](../deployment.md#710-trading-app-update-signing-key)；打包 [development.md §2.1](../development.md#21-app-package)；三台主机的安装 [deploy/README.md](../../deploy/README.md)。App 自身的使用说明是 `apps/kunlun-trading-app/package/README.md`。
GitHub Release 的安装包不含连接设置，见 [release-github.md](release-github.md)。

## 1. 概览

| 占位符 | 含义 |
|---|---|
| `<gateway-host>` | gateway 主机（即网关主机，双主机布局下兼作交易主机）：运行 kunlun-gateway，双主机布局下也运行 kunlun-quote 与 kunlun-order；启动脚本 `scripts/dev/start-gateway-host.sh` |
| `<system-host>` | proxy 主机（即中台主机）：运行 kunlun-system 及其启动的服务；由它的 kunlun-system 提供发版；启动脚本 `scripts/dev/start-proxy-host.sh` |
| `<build-host>` | 一台 macOS 机器，`~/kunlun` 是只用于构建的仓库克隆，通过 ssh 连接 |
| `<signing-dir>` | Windows 签名机上的离线文件夹，存放 `update.key`（以密码加密）与 `update.pub` |
| `<backup-signing-dir>` | 另一个离线位置（例如移动硬盘），存放 `update-backup.key` |
| `<ca-dir>` | gateway CA 的文件夹：`ca.pem`（公开）与 `ca.key`（离线） |

发版的构建、签名与上传都在一台 Windows 机器（下称发版机）上进行，这台机器有仓库以及连接 `<system-host>`、`<build-host>` 的 ssh 密钥。下面的命令把上传目标称为 `prod`，它是发版设置中的一项（§2.2）。一次发版分两次运行：

| 运行 | 命令 | 结果 |
|---|---|---|
| 构建 | `.\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build` | 已签名、已验证的 `dist\updates\windows\X.Y.Z\` 与 `dist\updates\macos\X.Y.Z\`；此时还没有人看得到 |
| 上传 | `.\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod` | 版本目录放进目标环境 kunlun-system 的更新根目录并重新扫描；该环境的每个 App 在启动检查（`KUNLUN_GUI_UPDATE_CHECK`，默认开启）或点击「检查更新」时就会看到新版本 |

- 何时发布 App 由你决定，并非每个 `vX.Y.Z` 都要发 App。服务器版本可以比 App 新：更新只比较 App 自己的版本号。
- 同一份已签名的目录可以先上本机集群（`-Target local`），再上正式目标，不必重新构建或重新签名。
- 版本号一律是严格的 `X.Y.Z`（不补零、不加 `v`、没有后缀）；git tag 是 `vX.Y.Z`。已经放上目标的版本号不能重复使用，修正一律发更高的版本。App 只会向上更新；版本目录中的每个文件与签名都检查通过，kunlun-system 才会提供该版本。
- 每个版本目录都带 `connection.env`（App 连接到哪里、在哪里找 CA），更新时整份替换。**CA 证书永远不随更新下发**：只有手动分发的安装包带有 CA，即 `certs\ca.pem`（§8）。
- 连接路径：App → `<gateway-host>`:8888（或备用端口 8889、8890）→ `<system-host>`:7780，即 kunlun-system 的更新监听端口。更新连接不需要登录，也不影响交易。kunlun-system 的管理接口 `127.0.0.1:7779` 只监听回环地址，所以脚本经 ssh 在主机上用 `curl` 调用 `GET /admin/client-update` 与 `POST /admin/client-update/rescan`。

| 项目 | 位置 |
|---|---|
| 编译进 App 的公钥 | `apps/kunlun-trading-app/update-keys/update.pub`、`update-backup.pub`（已提交） |
| 更新说明 | `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json`（随 tag 提交） |
| 发版连接配置 | 发版机上的 `configs\app-connection\release.env`（git 忽略，从 `release.env.example` 复制）；mac 步骤会把它复制到构建主机，两个平台的 `connection.env` 因此相同 |
| 构建产物 | `dist\updates\{windows,macos}\X.Y.Z\`（已签名，不含 CA）；手动分发用的 zip 与 tar.gz（版本目录加上 `certs/ca.pem`）；`dist\SHA256SUMS` |
| 更新根目录 | kunlun-system 的 `[client_update] root`：`<system-host>` 上的 `~/kunlun/updates/trading-app/<windows\|macos>/<X.Y.Z>/`；本机集群是仓库下的 `updates\trading-app\` |
| `<system-host>` 的日志 | `~/kunlun/logs/proxy.log` |

## 2. 一次性准备

### 2.1 签名密钥

App 会把 `update-keys/` 中的公钥编译进可执行文件，之后只接受这些密钥签名的更新。**必须在构建第一个可自我更新的版本之前生成并提交公钥。** 两把私钥（或其密码）都遗失时，已安装的 App 再也无法接受在线更新，所以两把密钥要分开存放。

```powershell
cargo build --release --locked -p kunlun-secret
$secret = '.\target\release\kunlun-secret.exe'     # 设置了 $env:CARGO_TARGET_DIR 时在该目录下
& $secret update-key generate --out-dir <signing-dir> --name update                  # 会两次询问密码
& $secret update-key generate --out-dir <backup-signing-dir> --name update-backup
Copy-Item <signing-dir>\update.pub, <backup-signing-dir>\update-backup.pub apps\kunlun-trading-app\update-keys\
git add apps/kunlun-trading-app/update-keys/update.pub apps/kunlun-trading-app/update-keys/update-backup.pub
git commit -m "trading-app: add the update public keys"
```

- 两组密码都存进密码管理器；`update-key generate` 拒绝空密码，也不会覆盖已有文件。私钥永远不放到 `<build-host>` 或任何服务器上；`.gitignore` 忽略 `*.key`。
- 没有内置更新密钥的 App 无法获取发版：第一个可自我更新的版本要以安装包的形式手动发给用户（§8），之后的版本都走在线更新。

### 2.2 发版设置

把 `scripts\dev\release.local.ps1.example` 复制为 `scripts\dev\release.local.ps1`（git 忽略）并填写（各键的说明见 `scripts\lib\release-local.ps1`；`$env:KUNLUN_RELEASE_LOCAL` 可指定其他文件）：

```powershell
$KunlunRelease = @{
    Targets   = [ordered]@{
        'prod' = @{ SshHost = 'user@<system-host>'; Root = '~/kunlun/updates/trading-app'; Admin = 'http://127.0.0.1:7779'; Repo = 'kunlun' }
    }
    MacHost   = 'user@<build-host>'
    ReleaseCa = '<ca-dir>\ca.pem'
    KeyFile   = '<signing-dir>\update.key'
}
```

- `Targets` 是 `publish-update.ps1 -Upload -Target <name>` 与 `announce.ps1 -Target <name>` 经 ssh 连接的环境；`local`（本机）是内置的。主机名与路径只能使用字母、数字与 `. _ / ~ - @`；主机上要有 `curl`，ssh 账号要能在更新根目录中创建与重命名目录。以 systemd 安装的主机（[deploy/README.md](../../deploy/README.md)）的更新根目录是 `/opt/kunlun/updates/trading-app`，`kunlun` 账号可读（`ProtectHome=yes` 会对服务隐藏 `/home`）。
- `MacHost`、`ReleaseCa`、`KeyFile` 分别是 `-MacHost`、`-Ca`、`-KeyFile` 的默认值；命令行参数永远优先。

### 2.3 构建主机与 ssh

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin    # 在 <build-host> 上；工具链不低于 workspace 的 rust-version
arch -x86_64 /usr/bin/uname -m                                 # 输出 x86_64：Rosetta 2 可用
cd ~/kunlun && git status --short                              # 必须为空：只用于构建的克隆，不手动修改
```

脚本以 `ssh -o BatchMode=yes` 连接，不会询问密码或主机密钥：先手动连接一次接受各主机密钥，再检查 `ssh -o BatchMode=yes user@<build-host> true`，`<system-host>` 同理。

### 2.4 服务器设置与防火墙

| 文件 | `[client_update]` |
|---|---|
| `<system-host>` 上的 `system/system.toml` | `enabled = true`、`bind = "0.0.0.0:7780"`、`allowed_peers` 含 gateway 主机（`${KUNLUN_GATEWAY_HOST:-127.0.0.1}`）、`root = "./updates/trading-app"`、`require_signature = true` |
| `<gateway-host>` 上的 `gateway/gateway.toml` | `enabled = true`、`system_addr = "${KUNLUN_PROXY_HOST:-127.0.0.1}:7780"` |

`configs/dev` 中两者都已开启；各主机的 `.env` 写明另一台主机的地址。`<system-host>` 要允许 `<gateway-host>` 连接 7780 端口，例如：

```bash
sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="<gateway-host-ip>" port port="7780" protocol="tcp" accept' && sudo firewall-cmd --reload
```

`<gateway-host>` 对 App 开放 8888、8889、8890，更新不需要再开其他端口（[deploy/README.md §9](../../deploy/README.md#9-minimum-firewall-rules)）。

### 2.5 检查

```bash
ssh user@<system-host> "curl -s http://127.0.0.1:7779/admin/client-update"     # "enabled":true，root_state 为 "missing" 或 "ok"
ssh user@<system-host> "grep 'system.update' ~/kunlun/logs/proxy.log | tail -5"
```

在 App 中点击「设置 ▸ 关于… ▸ 检查更新」，应显示「已是最新版本」，日志中出现一行 `system.update: hello …`。

### 2.6 部署顺序

先推送 commit 与 tag。各主机的启动脚本会在服务照常运行时更新代码（`git fetch` 后变基到上游）并构建，构建成功后才停止并启动服务，因此停机时间只有重启那一段（`msg="services started" down.s=…`）。重启会中断交易：请在非交易时段部署，先 `<system-host>`，再 `<gateway-host>`。

- **构建失败**时脚本输出 `*.build` 的 ERROR 后结束，不发公告也不停机。此时 `target/release` 可能新旧文件混杂：**构建失败后绝不要用 `--no-build` 重启**；修好后照原命令重新执行。
- **变基冲突**时 `prepare-host.sh` 会中止变基并结束，服务照常运行。

在 `<system-host>` 上：

```bash
screen -S proxy -X quit
screen -dmS proxy bash -c "cd ~/kunlun && source ~/.cargo/env && scripts/dev/start-proxy-host.sh --announce; exec bash"
screen -r proxy                                                   # 查看构建、公告与启动过程；Ctrl+A D 离开
```

`--announce [分钟]` 在构建成功后向所有交易端与经理人端发布维护公告（`maintenance_upgrade`，默认 5 分钟后恢复），等待 kunlun-dispatch 确认与提前量（`KUNLUN_ANNOUNCE_LEAD_S`，5 秒）后才停机；kunlun-system 重新启动时这则公告随之结束。端口全部就绪后，脚本结束仍在生效的维护公告，并发布 10 分钟的 `maintenance_done`（`--no-done` 则不发）。公告失败只输出 WARN。想先构建、稍后再停机：先 `scripts/dev/prepare-host.sh proxy`，再 `scripts/dev/start-proxy-host.sh --no-update --no-build --announce`。

`<gateway-host>` 没有 kunlun-system，所以由发版机在 `<system-host>` 上发布它的重启公告：

```powershell
# 1) gateway 主机：服务照常运行时更新并构建（失败就停在这里）
#      cd ~/kunlun && source ~/.cargo/env && scripts/dev/prepare-host.sh gateway
# 2) 发版机：发布 5 分钟的维护公告，然后等待提前量
.\scripts\dev\announce.ps1 -Target prod -Minutes 5
# 3) gateway 主机（在 screen gateway 中）：停机并启动，再检查 8888-8890 端口与 7780 的连通
#      scripts/dev/start-gateway-host.sh --no-update --no-build
# 4) 发版机：结束公告并发布 maintenance_done
.\scripts\dev\announce.ps1 -Target prod -Done
```

- 漏了第 4 步时，公告会在指定的分钟数后自然过期。`announce.ps1` 必须给 `-Target`；`-DryRun` 只输出命令，`-List`（加 `-All` 含已结束的）列出公告，`-End <id>` 结束一则；退出码 0 成功、1 有命令失败、2 参数错误。
- 公告只送达当时在线的 App，而提前量不足以让客户撤单。客户需要时间时请提前预告，例如 `.\scripts\dev\announce.ps1 -Target prod -Code maintenance_scheduled -Param start=16:00,end=16:30 -Minutes 60`；`--announce` 与 `-Done` 收尾时也会结束它。

**为什么先部署 `<system-host>`**：不认识更新协议的 gateway 会把更新连接（第一个帧为 `0x03`）当成坏连接，并给来源 IP 记一次失败；一分钟内 5 次就会封锁该 IP 5 分钟，**交易登录也会被挡**。此外 gateway 转发更新之前，kunlun-system 必须已在 7780 监听（否则 App 收到 6003）。

## 3. 每次发版

1. **版本号。** 整个仓库只有一个版本号：根目录 `Cargo.toml` 的 `[workspace.package] version`，以及经理人 App 的 `src-tauri/Cargo.toml`、`src-tauri/tauri.conf.json`、`package.json`。然后在根目录与 `apps\kunlun-manager-app\src-tauri` 各执行 `cargo update --workspace`（构建都用 `--locked`），`.\scripts\dev\check-versions.ps1` 必须通过。
2. **更新说明（可省略）。** `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json`，UTF-8，记录在版本清单中：`{ "en": "…", "zh-CN": "…" }`，至少一个非空键，不能有其他键；`zh-CN` 是简体中文，直接写汉字，每个字都要在 GB2312 字符集内（App 的中文字体只含这些字）。pack-client 会检查。
3. **提交、打 tag、推送。** `git commit -m "release: vX.Y.Z"`、`git tag -a vX.Y.Z -m "vX.Y.Z"`、`git push origin master`、`git push origin vX.Y.Z`。tag 指向这个 commit，工作区必须干净；两个平台都从这个 tag 构建。已推送的 tag 绝不移动，要重做就发下一个版本。
4. **服务器。** 本次发版也改了服务器时，先部署服务器（§2.6）：新版 App 用到的功能必须先上线。启动脚本部署的是上游最新的 commit，要让服务器正好是这个版本，部署时 master 就要停在这个 tag 上。
5. **构建、签名、验证**（§7.1）：

   ```powershell
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Ca <ca-dir>\ca.pem -DryRun   # 预演：只输出命令，执行只读检查
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Ca <ca-dir>\ca.pem
   ```

   `-Ca` 是签发 gateway 当前服务器证书的那张 CA，只放进手动分发的安装包。开始前先关闭从 `target\release` 运行的 `kunlun-trading-app`（它会锁住构建要替换的文件），或设置 `$env:CARGO_TARGET_DIR`。`sign` 步骤会询问一次密钥密码。成功时最后输出 `msg="ready to upload"` 与 `handout="…\dist\kunlun-trading-app-X.Y.Z-x86_64-pc-windows-msvc.zip" ca.sha256=…`；失败时输出 `publish.failed: step=… rerun="…"`，照它给出的命令即可从失败的步骤继续。
6. **先在本机集群试一次。** `.\scripts\dev\start-all.ps1 -Build`，把上一版的 zip 解压到测试文件夹，并让那个 App 连接本机 gateway（进程环境变量优先于 `connection.env`，更新后的 App 也会沿用）：

   ```powershell
   $env:KUNLUN_GATEWAY_ADDR = '127.0.0.1:8888'
   $env:KUNLUN_TLS_CA = (Resolve-Path logs\gateway-dev-ca.pem).Path
   & <test-dir>\kunlun-trading-app.exe
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target local     # 在另一个窗口执行
   ```

   在旧版 App 中：「关于… ▸ 检查更新」→「下载」→「立即重启并安装」，并确认列出未结委托的对话框。App 会以 X.Y.Z 重新启动（「已从 … 更新到 X.Y.Z」）；`connection.env` 换成新版，`.env` 的每一行都保留（新增的键以空值附加在末尾的标记区块），`certs\ca.pem` 与 `logs\` 没有被改动，`.update\backup-<上一版>\` 保留旧文件。也试一次「下次启动时安装」。macOS 版无法在 Windows 上试，上传后请一位 Mac 用户先更新。
7. **上传。**

   ```powershell
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod -DryRun
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod
   ```

   脚本会再次验证两个目录，拒绝试验版（`-dirty`）以及不比现有版本新或已存在的版本，要求你**输入版本号确认**，经 `.incoming-X.Y.Z` 上传、不覆盖地重命名、重新扫描，并确认 `latest` 变成 X.Y.Z（`publish.done: msg="offered…"`）。`-Platform windows|macos` 只上传一个平台；`-Announce` 向当时在线的交易端发送即时公告 `app_release_available`。
8. **确认并通知用户。** `<system-host>` 上的 `GET /admin/client-update` 显示各平台 `"latest":"X.Y.Z"`，该版本 `"signed":true`；用户检查时日志出现 `system.update: hello …`，下载完成时出现 `system.update: file.done …`。公告只送达当时在线的 App，所以仍要另行通知用户，例如：

   > 交易终端新版本 X.Y.Z 已发布。程序启动时会自动检查，「设置」按钮出现提示后，打开「设置 ▸ 关于…」下载（也可以在那里按「检查更新」）。下载后选择「立即重启并安装」或「下次启动时安装」。委托保留在服务器上，不会因重启而撤销；重启后需要重新登录。

## 4. 撤回版本

```bash
ssh user@<system-host> "touch ~/kunlun/updates/trading-app/windows/X.Y.Z/YANKED && curl -s -X POST http://127.0.0.1:7779/admin/client-update/rescan"
```

`latest` 退回上一个版本，`skipped` 列出 `{"dir":"X.Y.Z","reason":"yanked"}`（`macos/` 下同理）。之后检查更新的 App 不会再看到它，但**已经更新到 X.Y.Z 的 App 不会被降级**，已下载完成的也可能照样安装：修正一律发更高的版本。保留版本目录（留作证据、方便恢复、正在下载的用户不会遇到文件消失）；删掉 `YANKED` 并重新扫描即可恢复提供。

## 5. 停止更新

不重启（推荐）：在 `<system-host>` 上撤回所有版本；交易不受影响，正在进行的下载会出错中止：

```bash
for d in ~/kunlun/updates/trading-app/*/*/; do touch "$d/YANKED"; done
curl -s -X POST http://127.0.0.1:7779/admin/client-update/rescan
```

也可以把 kunlun-system（App 收到 6003）或 gateway（4004）的 `[client_update] enabled` 设为 `false` 并重启该主机，但会中断交易。直接修改已跟踪的配置文件时，启动脚本更新代码会自动暂存再套回（`git rebase --autostash`）；`git checkout -- <file>` 后重启即可还原。

## 6. 排错

### 6.1 `publish-update.ps1`

| 消息 | 原因与处理 |
|---|---|
| `the working tree is not clean` / `tag vX.Y.Z does not exist` / `does not point to HEAD` / `origin has no tag` | 提交、创建并推送 tag（§3）；HEAD 必须在 tag 上 |
| `tag vX.Y.Z on origin is commit …` | tag 推送后被移动过：改发下一个版本 |
| `update.pub is missing` | 还没完成 §2.1 |
| `-Target is required` / `the mac step needs the macOS build host` / `the sign step needs the update signing key` | 在发版设置（§2.2）中填写目标、`MacHost` 或 `KeyFile`，或传入 `-Target`、`-MacHost`、`-KeyFile`；`-SkipMac` 可跳过 mac 步骤 |
| `CA certificate … not found` / `expired` / `under the 30 days` / `not a CA certificate` | 用 `-Ca` 指定 gateway 当前使用的公开 `ca.pem`（不是 `ca.key` 或 `server.pem`）；及时更换 CA（§8） |
| `the release connection profile …` | `release.env` 的地址无效，或 git 跟踪的文件中有公网地址（`configs/README.md`） |
| `… holds … .pem` / `has no connection.env` / `connection.env … differ` / `is not the CA certificate sent` | 不要手动修改版本目录；确认 `-Ca`，重新执行 `-Step windows` 或 `-Step mac,sign,verify` |
| `kunlun-trading-app runs from …\target\release\…` / cargo `Access is denied (os error 5)` | 关闭那个 App，或设置 `$env:CARGO_TARGET_DIR` |
| `pack-client.ps1 failed` | 看它的日志：版本号不一致、更新说明不合格、测试失败、没有更新密钥 |
| `git status in ~/kunlun on … failed` / `is not clean` / `tag … on the Mac is commit …` | 构建主机连不上，或其克隆被改动：清理干净；tag 过时就在该主机上 `git tag -d vX.Y.Z && git fetch --tags` |
| `Rust target … is not installed` / `pack-client.sh --universal failed on the Mac` / `lipo -info …` | 添加 target（§2.3）、更新工具链、释放磁盘空间（`cargo clean`）、确认 Rosetta 2；同一 tag 在 Windows 测试都通过、只有 Mac 特有的测试时序问题时，可加 `-MacSkipTests` |
| `sign-update failed` / `verify-update failed` / `built from different commits` | 密码或密钥不对、签名后文件被改动，或目录来自不同的 tag：从 `windows` 或 `sign` 步骤重新执行 |
| `is a trial build (commit …-dirty)` | 试验版只能上 `-Target local` |
| `is not newer than …` / `already exists on …` | 发更高的版本；上传中断且从未被提供的目录，可以先在目标上删除再上传 |
| `has client updates off` / `does not answer` / `does not serve the platform` | `[client_update]` 未开启、kunlun-system 未运行或仍在启动（`screen -r proxy`），或 `platforms` 不含该平台 |
| `Permission denied (publickey)` / `Host key verification failed` | ssh 密钥或主机密钥未设置好（§2.3） |

### 6.2 `GET /admin/client-update` 的 `skipped` 原因

| `reason` | 处理 |
|---|---|
| `yanked` | 有 `YANKED` 文件（§4） |
| `update-manifest.json is missing`、文件缺失、大小或 SHA-256 不符 | 复制不完整或被改动：删除目录后用脚本重新上传 |
| `update-manifest.json.minisig is missing` / `the signature is for …` | 没有签名，或签名属于别的版本或平台：`-Build -Step sign,verify` 后重新上传 |
| `the directory is …, the manifest is for …` | 目录名与清单的平台、版本不一致 |
| `the directory changed while it was being checked` | 重新扫描 |
| `is a symbolic link …` / `is not a directory` | 版本目录必须是真正的目录 |

`root_state` 为 `error: …` 表示 kunlun-system 读不到更新根目录，App 会收到 6000。

### 6.3 App 显示的消息

| App 显示 | 原因与处理 |
|---|---|
| 「服务器未提供更新」（4004） | gateway 的 `[client_update]` 未开启，或 gateway 尚未以新设置重启 |
| 「更新服务暂时不可用，请稍后再试」（6003、6000） | gateway 连不上 `<system-host>`:7780（防火墙、kunlun-system 未运行、监听未开启），或更新根目录读不到 |
| 「下载人数过多，请稍后再试」（6001） | 已达 `max_downloads`，稍后再试 |
| 「服务器未响应就关闭了连接，可能尚未提供更新」 | gateway 不认识更新协议。**同一 IP 一分钟内 5 次会被封锁 5 分钟，交易登录也会被挡**：部署新的 gateway（§2.6）；封锁会自动解除 |
| 「安全检查未通过：更新未经可信密钥签名，已删除下载内容」 | 用 App 没有内置的密钥签名：用 `update.key` 重新签名，并用 `verify-update` 确认 |
| 「此版本未内置更新密钥，请手动下载新版本」／「请将程序目录移到可写入的位置后手动更新」／「另一个程序实例正在运行」 | 构建时没有密钥（手动安装）；安装在不可写入的位置，例如 `C:\Program Files`（整个文件夹搬走）；同一文件夹开了两个 App |
| 「连接设置或 CA 证书无法使用时不下载更新」 | `connection.env` 损坏或找不到可用的 CA（先 `certs\ca.pem`，再根目录的 `ca.pem`）：查看 App 日志，放入正确的 `certs\ca.pem` 或重发安装包 |
| 「更新到 X.Y.Z 失败，已恢复 <旧版>：…」 | 新版没能启动，已自动还原：收集用户的 `logs\` 与 `.update\state.json` |

部署公告失败（`dev.announce`、`publish.announce`）只是警告：`exit=1` 被拒（404 表示该 kunlun-system 没有公告功能或 `[announcements]` 未开启），`exit=3` 已创建但没有 kunlun-dispatch 确认，`exit=2` 参数或连接错误，`exit=90`/`91`/`92`/`255` 分别是 kunlun-system 未响应、找不到可执行文件、找不到仓库、ssh 连接失败。

## 7. `publish-update.ps1` 参考

### 7.1 步骤与阶段

- `-Build` 依次执行 `checks`（版本号、干净的工作区、tag 在 HEAD 与 origin 上、`update.pub`、`release.env`、CA）、`windows`（`pack-client.ps1 -Profile release -UpdateLayout dist\updates`）、`mac`（经 ssh 在 `<build-host>` 上：在干净的克隆中切到该 tag、`pack-client.sh --universal`、两种架构的冒烟测试，取回结果并与 Windows 的 `connection.env` 及送去的 CA 比对）、`sign`（`kunlun-secret sign-update`，只询问一次密码）与 `verify`（`kunlun-secret verify-update`，用 `update-keys\` 中的每把公钥做与 App 相同的检查），顺序固定。`-Step` 可挑选步骤（`-Step mac,sign,verify`），每个步骤都可以重新执行。
- `-Upload` 检查本机目录，读取目标的 `GET /admin/client-update`，拒绝不够新的版本，要求输入版本号，复制到 `.incoming-X.Y.Z`，以 `mv -n -T` 重命名，重新扫描，并要求 `latest` 为 X.Y.Z。`publish.failed: placed=… rerun="…"` 会列出已放好的平台与补传其余平台的命令。
- 发版构建会在调用者原有的 `RUSTFLAGS` 之后附加 `--remap-path-prefix`（`scripts/lib/remap-paths.ps1`），可执行文件中不含构建机的路径。`-DryRun` 会输出所有构建、复制、签名或连接其他主机的命令，脚本无法使用时也可照着手动执行。

### 7.2 参数

| 参数 | 说明 |
|---|---|
| `-Version X.Y.Z` | 必填 |
| `-Build` / `-Upload` | 二选一 |
| `-Step <步骤>` | `-Build`：`checks`、`windows`、`mac`、`sign`、`verify` 或 `all`（默认） |
| `-SkipMac` | `-Build`：只发 Windows；macOS 稍后以 `-Step mac,sign,verify` 与 `-Upload -Platform macos` 补上 |
| `-MacHost user@host` | `-Build`：构建主机（默认为发版设置的 `MacHost`） |
| `-MacSkipTests` | `-Build`：不在构建主机上执行 `cargo test`；冒烟测试照常执行 |
| `-Ca <文件>` | `-Build`：手动分发安装包的 CA（默认 `$env:KUNLUN_RELEASE_CA`，其次 `ReleaseCa`，再其次用户主目录下的 `kunlun-ca\ca.pem`） |
| `-AllowExpiringCa` | `-Build`：接受剩余不到 30 天的 CA |
| `-KeyFile <文件>` | `-Build`：签名私钥（默认为发版设置的 `KeyFile`） |
| `-PasswordStdin` | `-Build`：从重定向的标准输入读取密钥密码 |
| `-Target <name>` | `-Upload`，必填：`local` 或发版设置中的目标 |
| `-Platform windows,macos` | `-Upload`：要上传的平台（默认两个都上） |
| `-Yes` | `-Upload`：不询问版本号确认 |
| `-Announce` | `-Upload`：提供新版本后，向在线的交易端发布 `app_release_available` |
| `-LayoutDir`、`-PubFile`、`-LocalRoot`、`-AdminJson` | 版本目录的根（默认 `dist\updates`）；`verify-update` 用的公钥；`-Target local` 的更新根目录；`-DryRun` 时代替询问目标的已保存 `/admin/client-update` 响应 |
| `-DryRun` | 只输出将执行的命令，仍执行本机的只读检查；发现问题时退出码为 1 |

退出码：0 成功，1 某一步失败（或预演发现问题），2 参数错误。

## 8. CA 证书与手动分发的安装包

- 更新会替换 `connection.env`，但从不改动 `certs\ca.pem` 或根目录的 `ca.pem`，所以**新的 CA 必须另外送到每一份安装**。手动分发的安装包是版本目录加上 `certs\ca.pem`（用 `-Account` 时再加 `.env`）；`windows` 与 `mac` 步骤会用 `-Ca` 的 CA 生成 Windows zip 与 macOS tar.gz。经理人 App 没有在线更新：新的地址或 CA 要靠重新安装或新的免安装包（`.\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\ca.pem`）。
- CA 剩余不到 30 天时打包会被拒绝（除非 `-AllowExpiringCa`），请及时更换 CA：

1. 确认 gateway 当前的服务器证书就是你手上的那一份（`kunlun-secret tls-cert show <ca-dir>\gateway\server.pem`，以及在 `<gateway-host>` 上执行 `openssl x509 -noout -fingerprint -sha256 -enddate`）。
2. 在 CA 机器上生成新的 CA 与 gateway 的服务器证书；SAN 要包含客户端使用的每个主机名与地址，公网地址只写在命令行中。把加密后的 `ca.key` 离线备份（[deployment.md §7.4](../deployment.md#74-issue-the-gateway-server-certificate)）。

   ```powershell
   .\scripts\dev\new-gateway-ca.ps1 -NotAfter <yyyy-mm-dd> -Name 'kunlun gateway CA <yyyy-mm-dd>' `
       -OutDir <ca-dir>\<new-ca> -ServerDir <ca-dir>\<new-ca>\gateway `
       -San gateway-host,<gateway-private-ip>,localhost,127.0.0.1,<public IP>
   ```

3. 用当前版本已签名的版本目录重新打包，不重新编译（仓库停在 X.Y.Z；pack-client 会比对版本号以及可执行文件的大小与 SHA-256）：

   ```powershell
   .\scripts\dev\pack-client.ps1 -Profile release -BinDir dist\updates\windows\X.Y.Z -Ca <ca-dir>\<new-ca>\ca.pem
   scp <ca-dir>\<new-ca>\ca.pem user@<build-host>:kunlun-ca/ca.pem
   ssh user@<build-host> "cd kunlun && git checkout -q --detach vX.Y.Z && bash scripts/dev/pack-client.sh --bin-dir ~/dist/updates/macos/X.Y.Z --ca ~/kunlun-ca/ca.pem; git checkout -q -"
   scp user@<build-host>:kunlun/dist/kunlun-trading-app-X.Y.Z-universal-apple-darwin.tar.gz dist\
   .\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\<new-ca>\ca.pem
   ```

   `dist\SHA256SUMS` 中 tar.gz 那一行是在构建主机上算的；要更新就用 `Get-FileHash` 重新计算。
4. 在非交易时段把 `server.pem` 与 `server.key` 放到 `<gateway-host>`（保留旧文件），重启 gateway，并在 `logs/gateway.log` 中确认 `gateway.tls: loaded … not_after=…`。
5. 把新的 `certs\ca.pem` 交给每一份安装（它优先于根目录的 `ca.pem`）；App 下次登录即使用新 CA。开发机的 `ReleaseCa`、`KUNLUN_TLS_CA` 与 `kunlun-cli --ca` 也要更新。
6. 验证：`kunlun-cli --addr <gateway-host>:8888 --backup-ports none --ca <ca-dir>\<new-ca>\ca.pem --account <账号>`（8889 端口同样）可以连接；用旧 CA 应当 TLS 失败。

希望切换当下不断线的用户，请事先给他们一份新旧两张合并的 `certs\ca.pem`（[deployment.md §7.8](../deployment.md#78-replacing-the-ca)）；没拿到新 CA 的用户切换后就无法连接，连检查更新也做不了。
