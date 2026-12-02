<!-- translation-of: docs/getting-started.md sha256:e16a4cad6f1e -->
[English](getting-started.md) | **简体中文**

# 快速入门

本指南带你从刚克隆的仓库开始，在一台机器上、无需任何网络连接，一直走到在桌面交易 App 中成交一笔委托：`configs/dev/` 中的模板配置读取录制的行情数据，由模拟撮合引擎成交委托，所有存储都使用本地 SQLite 文件。每一步都给出 Windows（PowerShell）与 Linux（bash）两套命令。

昆仑是供学习、研究与模拟使用的模拟交易系统，请先阅读 [DISCLAIMER.zh-CN.md](../DISCLAIMER.zh-CN.md)。更深入的参考文档（英文）是 [development.md](development.md)（构建、测试、命令行工具）、[configuration.md](configuration.md)（每个配置键）与 [architecture.md](architecture.md)。

## 1. 前置条件

| 项目 | Windows | Linux |
|---|---|---|
| Rust | 1.94 或更新的 stable 版本（[rustup](https://rustup.rs/)） | 同左 |
| C 工具链 | Visual Studio Build Tools，勾选“使用 C++ 的桌面开发”（提供 MSVC `link.exe`） | gcc（`build-essential` 或发行版的同类软件包） |
| Shell | PowerShell 5.1 或更新版本 | bash，以及 `ss` 或 `lsof`（启动脚本用它们等待端口） |
| Git | Git for Windows | git |

后续步骤可选：

- **经理人 App**（第 10 步）：Node.js 22.12 或更新版本、pnpm 9、`tauri-cli` 2（`cargo install tauri-cli --version "^2" --locked`）以及 Microsoft Edge WebView2（Windows 11 已内置）。
- **三主机模拟**（第 12 步）：Docker，Compose 2.24 或更新版本。

在 Windows 上，**请在 PowerShell（或 cmd）中运行 cargo，不要在 Git Bash 中运行**：Git Bash 的 `/usr/bin/link` 会遮蔽 MSVC 链接器。各服务第一次监听端口时，Windows Defender 防火墙可能弹出询问；选择拒绝不影响本指南使用的本机连接。

支持的平台：服务端运行在 Linux（以 systemd 部署）上，Windows 用于开发；交易 App 运行在 Windows 与 macOS 上；经理人 App 运行在 Windows 上。Linux 桌面上的交易 App，以及 macOS 与 Linux 上的经理人 App 可以构建，但未经测试。

## 2. 克隆仓库

```bash
git clone https://github.com/fatfingererr/kunlun.git
cd kunlun
```

## 3. 构建

```powershell
# Windows（PowerShell）
cargo build --workspace --bins
```

```bash
# Linux
cargo build --workspace --bins
```

这会把九个服务、`kunlun-cli`、`kunlun-secret` 与交易 App 构建到 `target/debug/`（设置了 `CARGO_TARGET_DIR` 时为 `$CARGO_TARGET_DIR/debug/`，下面的命令请改用该目录）。第一次构建要下载依赖，需要一些时间。

## 4. 创建 `.env`

密钥与主机地址放在仓库根目录中被 git 忽略的 `.env` 里，从不放在 `configs/` 中。让 `kunlun-secret` 生成它：

```powershell
.\target\debug\kunlun-secret.exe env-example --fill --output .env
```

```bash
target/debug/kunlun-secret env-example --fill --output .env
```

它会询问一个密码，输入两次，不回显。**这个密码就是第一位经理人管理员 `admin` 的密码**，第 6 步会用到。该工具还会生成数据库密码与 ClOrdID 密钥。模板选用 SQLite（`KUNLUN_DB_BACKEND=sqlite`），所有主机地址默认都是 `127.0.0.1`，因此单机运行不需要其他设置。

## 5. 启动服务

```powershell
.\scripts\dev\start-all.ps1
```

```bash
scripts/dev/start-all.sh
```

脚本按顺序启动各服务并等待其端口就绪；gateway 在 8888、8889、8890 上监听后脚本结束。日志在 `logs/`（`logs/system.log` 包含由 kunlun-system 启动的 data、position、account、dispatch 与 reply 的输出），持久化状态在 `data/`。gateway 每次启动都会把开发用 CA 证书写到 `logs/gateway-dev-ca.pem`，下面的客户端都信任它。

用 `.\scripts\dev\stop-all.ps1` 或 `scripts/dev/stop-all.sh` 停止所有服务。要从头开始，请先停止服务，再删除整个 `data/` 目录（切勿只删除其中一部分）。

## 6. 为样本账户设置密码

`configs/dev/clients.toml` 中有五个样本账户（`A0010000001` … `A0010000005`），**它们没有密码**。请以管理员身份，直接通过 kunlun-system 的经理人监听端口设置一个；命令行会询问第 4 步的管理员密码：

```powershell
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

```bash
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

密码至少 10 个字符。`A0010000002` 可以交易外汇与中国 A 股；`A0010000005` 故意设为暂停状态（登录会被以 `2201` 拒绝）。样本账户只能用于本机开发。

## 7. 用命令行下第一笔委托

```powershell
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

```bash
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

输入第 6 步的密码（也可以预先放在 `KUNLUN_PASSWORD` 中）。然后发送一笔**外汇**限价单，模拟外汇引擎会立即成交，一天中任何时间、一周中任何一天都可以：

```text
buy EURUSD 100000 1.08345
```

```text
<< STATUS account=A0010000002 ref=1 order_id=1 clordid=N... 39=0 code=0 ...
<< EXEC reply_seq=1 fund=A001 account=0000002 34=1 150=F 39=2 order_id=1 ... EURUSD 1 qty=100000 ...
```

`39=0` 表示受理，`150=F 39=2` 表示成交。`positions` 与 `pnl` 显示持仓及其盈亏，`query orders` 显示当天的委托，`help` 列出所有命令，`quit` 退出。

**中国 A 股**遵循上海的交易时间。像这样的当日限价单

```text
buy 600519 100 1688.00
```

在交易日上海时间 09:29 至 14:55 之间送出时，会立即按限价成交。其他时间（包括晚上、周末与节假日），account 的中台收单队列会保留它并回答

```text
<< STATUS [QUEUED until 2026-12-02 09:29:00 +08:00 (day 20261202)] ... 39=A
```

然后在下一个交易日 09:29 把它送出（前提是服务仍在运行），届时成交。排队中的委托可以用 `cancel <order_id>` 撤销。只有当日限价单会排队；在上述时间之外，市价单、IOC 与 FOK 委托会被拒绝。本模板中的市价单需要参考价，没有参考价时会被拒绝，所以请使用限价单。节假日来自 `configs/dev/quote/cna_holidays.txt`。

## 8. 交易 App

启动脚本会把连接配置（`connection.env`）与 gateway 的 CA（`certs/ca.pem`）放到可执行文件旁，再用 cargo 启动 App。先从模板创建一次本机连接配置：

```powershell
Copy-Item configs\app-connection\dev.env.example configs\app-connection\dev.env
.\scripts\dev\run-client.ps1 -Profile dev
```

```bash
cp configs/app-connection/dev.env.example configs/app-connection/dev.env
scripts/dev/run-client.sh --profile dev
```

用 `A0010000002` 与第 6 步的密码登录。界面默认是英文，在 **Settings**（设置）中可以切换为简体中文。在下单区输入代码（`EURUSD`、`600519`），送出委托，然后在“委托”与“持仓”页查看。本机 gateway 每次启动都会换一张 CA：重启服务后，请再运行一次脚本。

## 9. 走势图与商品

模板的行情数据是录制文件：`configs/dev/quote/bars_fixture/` 中是 `000001` 在 2026-10-29 与 2026-10-30 的 5 分钟 K 线，`configs/dev/quote/instruments_fixture/` 中是几只 A 股（包括 `600519` 与 `000001`）的每日商品档。在命令行中：

```text
md sub 000001
bars 000001 from="2026-10-29 09:30" to="2026-10-30 15:00"
instruments 600
```

交易 App 中 `000001` 的走势图读取同样的 K 线；其他商品没有 K 线。在交易日，kunlun-quote 于 08:00 发布商品档（晚于 08:00 启动时会立即发布），之后 App 会显示 `贵州茅台 (600519)` 这样的名称。周末或节假日，可以在服务运行时手动发布一次：

```powershell
.\target\debug\kunlun-quote.exe instruments fetch --force
```

```bash
target/debug/kunlun-quote instruments fetch --force
```

## 10. 经理人 App（可选，Windows）

经理人 App 用来管理基金、经理人、账户、基金银行、转账、风控与任务，并显示盈亏。具备第 1 步的前置条件后：

```powershell
cd apps\kunlun-manager-app
pnpm install
cd ..\..
.\scripts\dev\run-manager.ps1 -Profile dev
```

以 `admin` 与第 4 步的密码登录。它的所有功能也可以通过 `kunlun-cli manager` 完成（[development.md §4.6](development.md#46-manager-functions-locally)）。新建的账户在下一次每日下发后（上海时间 08:00，或点击 **Publish now**（立即下发）后立即）即可交易。

## 11. 测试

```bash
cargo test --workspace
```

所有测试都不会访问互联网。内存较小的机器请加上 `-j 4`。MySQL 测试默认被忽略；[CONTRIBUTING.zh-CN.md](../CONTRIBUTING.zh-CN.md) 说明了如何用一次性的 MySQL 容器运行它们。

## 12. 用 Docker Compose 模拟三台主机

```bash
docker compose -f docker-compose.dev.yml up --build -d
```

该 compose 文件以三个容器运行主机 A（gateway）、B（dispatch、account、reply、system、data、position）与 C（order、quote），使用 `deploy/compose/` 中的覆盖配置，并读取同一个 `.env`。见 [deploy/compose/README.md](../deploy/compose/README.md)（英文）。

## 常见问题

| 现象 | 处理方法 |
|---|---|
| 启动脚本报告端口被占用 | 运行 `stop-all`；如果端口仍被占用，找出占用它的进程（Windows：`Get-NetTCPConnection -LocalPort <port>`，Linux：`ss -ltnp`） |
| account 或 data 启动时因 `missing environment variables` 退出 | `.env` 不存在或不完整：按第 4 步创建 |
| 登录被以 `2200` 拒绝 | 账户或密码错误，或者还没有设置密码（第 6 步） |
| 命令行或 App 的 TLS 校验失败 | 本机 gateway 上次启动时生成了新的 CA：使用当前的 `logs/gateway-dev-ca.pem`，或再运行一次 `run-client` |
| A 股委托显示 `39=A` | 它在中台收单队列中等待下一个交易日 09:29（第 7 步） |
| A 股委托被以 `6000` `risk engine not ready` 拒绝 | 第一次启动后，kunlun-system 还没有发布当天的风控基准；请稍后再试 |

更多内容见 [development.md §8](development.md#8-troubleshooting)。

## 进阶：MySQL 与实时行情

模板刻意保持离线。下面两项都是在你自己的配置目录中进行的修改：

1. 把 `configs/dev` 复制到你自己的目录，并在 `.env` 中把 `KUNLUN_CONFIG_DIR` 设为该目录；启动脚本随后会把 `<dir>/<service>/<service>.toml` 传给每个服务。
2. **MySQL。** 在 `.env` 中为 kunlun-data 设置 `KUNLUN_DB_BACKEND=mysql` 与 `KUNLUN_DB_*` 连接，为 kunlun-quote 设置 `KUNLUN_QUOTE_DB_BACKEND=mysql` 与 `KUNLUN_QUOTE_DB_*`。[deploy/mysql/](../deploy/mysql/README.md) 用 Docker Compose 运行一台 MySQL 8.4 测试服务器。两个存储位于同一台 MySQL 服务器时，在你的 `data/data.toml` 中把 `[bars]` 与 `[instruments]` 的 `source` 设为 `"mysql_cross_db"`（[configuration.md §12](configuration.md#12-data-datatoml)）。
3. **实时行情。** [configs/examples/quote-cn-vendors.toml](../configs/examples/quote-cn-vendors.toml) 示范了 HTTP 行情来源的配置段。其中的每个接口地址都是占位符：昆仑不附带任何数据来源地址，接口地址须由你自行取得。使用之前，请确认提供该接口的网站的使用条款，并确保你拥有这些数据的使用权。数据商适配器只在启用 cargo 特性 `cn-vendor-sources` 时编译：在 `.env` 中设置 `KUNLUN_CARGO_FEATURES=kunlun-quote/cn-vendor-sources`，再用 `start-all.ps1 -Build`（或 `start-all.sh --build`）启动，或用 `cargo build -p kunlun-quote --features cn-vendor-sources` 构建。使用实时 K 线时，请在你的 `order/order.toml` 中设置 `[engine.cna] fill_mode = "quote_bar"`，让 A 股委托在 K 线触及其价格时成交。

在三台主机上的正式部署见 [deploy/README.md](../deploy/README.md) 与 [deployment.md](deployment.md)（英文）。
