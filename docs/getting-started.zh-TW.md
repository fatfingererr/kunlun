<!-- translation-of: docs/getting-started.md sha256:3da7e4e53b6f -->
[English](getting-started.md) | [简体中文](getting-started.zh-CN.md) | **繁體中文**

# 快速入門

本指南帶你從剛複製的儲存庫開始，在一台機器上、無需任何網路連線，一直走到在桌面交易 App 中成交一筆委託：`configs/dev/` 中的範本設定讀取錄製的行情資料，由模擬撮合引擎成交委託，所有儲存都使用本機 SQLite 檔案。每一步都給出 Windows（PowerShell）與 Linux（bash）兩套指令。

昆侖（Kunlun）是供學習、研究與模擬使用的模擬交易系統，請先閱讀 [DISCLAIMER.zh-TW.md](../DISCLAIMER.zh-TW.md)。更深入的參考文件（英文）是 [development.md](development.md)（建置、測試、命令列工具）、[configuration.md](configuration.md)（每個設定鍵）與 [architecture.md](architecture.md)。

如果你只想用現成的交易 App 或經理人 App 連到別人正在執行的閘道，而不想自己建置，請看 [使用發佈套件](#使用發佈套件)。

## 1. 前置條件

| 項目 | Windows | Linux |
|---|---|---|
| Rust | 1.94 或更新的 stable 版本（[rustup](https://rustup.rs/)） | 同左 |
| C 工具鏈 | Visual Studio Build Tools，勾選「使用 C++ 的桌面開發」（提供 MSVC `link.exe`） | gcc（`build-essential` 或發行版的同類套件） |
| Shell | PowerShell 5.1 或更新版本 | bash，以及 `ss` 或 `lsof`（啟動指令碼用它們等待連接埠） |
| Git | Git for Windows | git |

後續步驟可選：

- **經理人 App**（第 10 步）：Node.js 22.12 或更新版本、pnpm 9、`tauri-cli` 2（`cargo install tauri-cli --version "^2" --locked`）以及 Microsoft Edge WebView2（Windows 11 已內建）。
- **三主機模擬**（第 12 步）：Docker，Compose 2.24 或更新版本。

在 Windows 上，**請在 PowerShell（或 cmd）中執行 cargo，不要在 Git Bash 中執行**：Git Bash 的 `/usr/bin/link` 會遮蔽 MSVC 連結器。各服務第一次監聽連接埠時，Windows Defender 防火牆可能彈出詢問；選擇拒絕不影響本指南使用的本機連線。

支援的平台：伺服器端執行在 Linux（以 systemd 部署）上，Windows 用於開發；交易 App 執行在 Windows 與 macOS 上；經理人 App 執行在 Windows 上。Linux 桌面上的交易 App，以及 macOS 與 Linux 上的經理人 App 是實驗性的：GitHub Releases 提供它們的套件，但測試較少。

## 2. 複製儲存庫

```bash
git clone https://github.com/fatfingererr/kunlun.git
cd kunlun
```

## 3. 建置

```powershell
# Windows（PowerShell）
cargo build --workspace --bins
```

```bash
# Linux
cargo build --workspace --bins
```

這會把九個服務、`kunlun-cli`、`kunlun-secret` 與交易 App 建置到 `target/debug/`（設定了 `CARGO_TARGET_DIR` 時為 `$CARGO_TARGET_DIR/debug/`，下面的指令請改用該目錄）。第一次建置要下載相依套件，需要一些時間。

## 4. 建立 `.env`

金鑰與主機位址放在儲存庫根目錄中被 git 忽略的 `.env` 裡，從不放在 `configs/` 中。讓 `kunlun-secret` 產生它：

```powershell
.\target\debug\kunlun-secret.exe env-example --fill --output .env
```

```bash
target/debug/kunlun-secret env-example --fill --output .env
```

它會詢問一個密碼，輸入兩次，不回顯。**這個密碼就是第一位經理人管理員 `admin` 的密碼**，第 6 步會用到。該工具還會產生資料庫密碼與 ClOrdID 金鑰。範本選用 SQLite（`KUNLUN_DB_BACKEND=sqlite`），所有主機位址預設都是 `127.0.0.1`，因此單機執行不需要其他設定。

## 5. 啟動服務

```powershell
.\scripts\dev\start-all.ps1
```

```bash
scripts/dev/start-all.sh
```

指令碼依序啟動各服務並等待其連接埠就緒；閘道在 8888、8889、8890 上監聽後指令碼結束。日誌在 `logs/`（`logs/system.log` 包含由 kunlun-system 啟動的 data、position、account、dispatch 與 reply 的輸出），持久化狀態在 `data/`。閘道每次啟動都會把開發用 CA 憑證寫到 `logs/gateway-dev-ca.pem`，下面的用戶端都信任它。

用 `.\scripts\dev\stop-all.ps1` 或 `scripts/dev/stop-all.sh` 停止所有服務。要從頭開始，請先停止服務，再刪除整個 `data/` 目錄（切勿只刪除其中一部分）。

## 6. 為範例帳戶設定密碼

`configs/dev/clients.toml` 中有五個範例帳戶（`A0010000001` … `A0010000005`），**它們沒有密碼**。請以管理員身分，直接透過 kunlun-system 的經理人監聽連接埠設定一個；命令列會詢問第 4 步的管理員密碼：

```powershell
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

```bash
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
```

密碼至少 10 個字元。`A0010000002` 可以交易外匯與中國 A 股；`A0010000005` 刻意設為暫停狀態（登入會被以 `2201` 拒絕）。範例帳戶只能用於本機開發。

## 7. 用命令列下第一筆委託

```powershell
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

```bash
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

輸入第 6 步的密碼（也可以預先放在 `KUNLUN_PASSWORD` 中）。然後送出一筆**外匯**限價單，模擬外匯引擎會立即成交，一天中任何時間、一週中任何一天都可以：

```text
buy EURUSD 100000 1.08345
```

```text
<< STATUS account=A0010000002 ref=1 order_id=1 clordid=N... 39=0 code=0 ...
<< EXEC reply_seq=1 fund=A001 account=0000002 34=1 150=F 39=2 order_id=1 ... EURUSD 1 qty=100000 ...
```

`39=0` 表示受理，`150=F 39=2` 表示成交。`positions` 與 `pnl` 顯示部位及其損益，`query orders` 顯示當天的委託，`help` 列出所有指令，`quit` 離開。

**中國 A 股**遵循上海的交易時間。像這樣的當日限價單

```text
buy 600519 100 1688.00
```

在交易日上海時間 09:29 至 14:55 之間送出時，會立即按限價成交。其他時間（包括晚上、週末與假日），account 的非交易時段收單佇列會保留它並回應

```text
<< STATUS [QUEUED until 2026-12-02 09:29:00 +08:00 (day 20261202)] ... 39=A
```

然後在下一個交易日 09:29 把它送出（前提是服務仍在執行），屆時成交。排隊中的委託可以用 `cancel <order_id>` 撤銷。只有當日限價單會排隊；在上述時間之外，市價單、IOC 與 FOK 委託會被拒絕。本範本中的市價單需要參考價，沒有參考價時會被拒絕，所以請使用限價單。假日來自 `configs/dev/quote/cna_holidays.txt`。

## 8. 交易 App

啟動指令碼會把連線設定（`connection.env`）與閘道的 CA（`certs/ca.pem`）放到可執行檔旁，再用 cargo 啟動 App。先從範本建立一次本機連線設定：

```powershell
Copy-Item configs\app-connection\dev.env.example configs\app-connection\dev.env
.\scripts\dev\run-client.ps1 -Profile dev
```

```bash
cp configs/app-connection/dev.env.example configs/app-connection/dev.env
scripts/dev/run-client.sh --profile dev
```

用 `A0010000002` 與第 6 步的密碼登入。介面預設是英文，在 **Settings**（簡體介面為 `设置`）中可以切換為簡體中文。在下單區輸入代碼（`EURUSD`、`600519`），送出委託，然後在 **Orders** 與 **Positions** 頁籤（簡體介面為 `委托`、`持仓`）查看。本機閘道每次啟動都會換一張 CA：重新啟動服務後，請再執行一次指令碼。

## 9. 走勢圖與商品

範本的行情資料是錄製檔案：`configs/dev/quote/bars_fixture/` 中是 `000001` 在 2026-10-29 與 2026-10-30 的 5 分鐘 K 線，`configs/dev/quote/instruments_fixture/` 中是幾檔 A 股（包括 `600519` 與 `000001`）的每日商品檔。在命令列中：

```text
md sub 000001
bars 000001 from="2026-10-29 09:30" to="2026-10-30 15:00"
instruments 600
```

交易 App 中 `000001` 的走勢圖讀取同樣的 K 線；其他商品沒有 K 線。在交易日，kunlun-quote 於 08:00 發佈商品檔（晚於 08:00 啟動時會立即發佈），之後 App 會顯示 `贵州茅台 (600519)` 這樣的名稱（名稱照資料來源提供的簡體原樣顯示）。週末或假日，可以在服務執行時手動發佈一次：

```powershell
.\target\debug\kunlun-quote.exe instruments fetch --force
```

```bash
target/debug/kunlun-quote instruments fetch --force
```

## 10. 經理人 App（可選，Windows）

經理人 App 用來管理基金、經理人、帳戶、基金銀行、調撥、風控與任務，並顯示損益。具備第 1 步的前置條件後：

```powershell
cd apps\kunlun-manager-app
pnpm install
cd ..\..
.\scripts\dev\run-manager.ps1 -Profile dev
```

以 `admin` 與第 4 步的密碼登入。它的所有功能也可以透過 `kunlun-cli manager` 完成（[development.md §4.6](development.md#46-manager-functions-locally)）。新建的帳戶在下一次每日發佈後（上海時間 08:00，或按一下 **Publish now**（簡體介面為 `立即下发`）後立即）即可交易。

## 11. 測試

```bash
cargo test --workspace
```

所有測試都不會存取網際網路。記憶體較小的機器請加上 `-j 4`。MySQL 測試預設被忽略；[CONTRIBUTING.md](../CONTRIBUTING.md)（英文）說明了如何用一次性的 MySQL 容器執行它們。

## 12. 用 Docker Compose 模擬三台主機

```bash
docker compose -f docker-compose.dev.yml up --build -d
```

該 compose 檔案以三個容器執行閘道主機（gateway）、中台主機（dispatch、account、reply、system、data、position）與交易主機（order、quote），使用 `deploy/compose/` 中的覆寫設定，並讀取同一個 `.env`。見 [deploy/compose/README.md](../deploy/compose/README.md)（英文）。

## 使用發佈套件

GitHub 的 Releases 頁面為每個 App 提供 Windows（x86_64）、macOS（Intel 與 Apple silicon）與 Linux（x86_64；Ubuntu 22.04 或同樣新的發行版）的套件。套件不含連線設定：營運者（執行閘道的人）會給你一個連線包和一個帳號。Linux 上的交易 App，以及 macOS 與 Linux 上的經理人 App 都是實驗性的。

1. **下載**：從 Releases 頁面把你系統對應的套件與 `SHA256SUMS` 下載到同一個資料夾。交易 App 的套件是 `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip`、`kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` 與 `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz`；經理人 App 的命名類似，為 `kunlun-manager-app-…`，Windows 還有安裝程式 `kunlun-manager-app_<version>_x64-setup.exe`。
2. **驗證**：檔案的 SHA-256 必須與 `SHA256SUMS` 中它那一行相同：

   ```powershell
   (Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()
   ```

   ```bash
   grep " <file>$" SHA256SUMS | shasum -a 256 --check      # macOS
   grep " <file>$" SHA256SUMS | sha256sum --check          # Linux
   ```

   還可以用 [minisign](https://jedisct1.github.io/minisign/) 和本儲存庫的 `apps/kunlun-trading-app/update-keys/update.pub` 檢查維護者對 `SHA256SUMS` 的簽章（`minisign -Vm SHA256SUMS -p update.pub`），並用 [GitHub CLI](https://cli.github.com/) 檢查檔案的建置來源（`gh attestation verify <file> -R fatfingererr/kunlun`）。
3. **解壓縮**到你可以寫入的資料夾，例如 `Documents\kunlun` 或 `~/kunlun`，不要放進 `C:\Program Files` 或 `/Applications`：App 把設定、日誌與快取放在可執行檔旁邊，交易 App 也在那裡更新自己。
4. **加入連線設定**：把營運者連線包裡的 `connection.env` 複製到可執行檔旁邊，把 `certs/ca.pem` 複製到解壓縮資料夾的 `certs/ca.pem`（`certs` 資料夾已經在那裡）。計算 `certs/ca.pem` 的 SHA-256，用電話或當面向營運者確認，不要用傳送連線包的那個管道；雜湊不同的 CA 檔案不要使用。
5. **啟動**：Windows 上按兩下 `kunlun-trading-app.exe`（`kunlun-manager-app.exe`）；SmartScreen 提示「Windows 已保護您的電腦」時，選「其他資訊」，再選「仍要執行」。macOS 上先對解壓縮後的資料夾執行一次 `xattr -dr com.apple.quarantine <folder>` 去掉隔離標記，再啟動程式。Linux 上 `./kunlun-trading-app` 需要帶 OpenGL 的 X11 或 Wayland 桌面；經理人 App 需要 WebKitGTK 4.1 與 GTK 3。
6. **登入**：用營運者給你的帳號和密碼。登入視窗不能修改伺服器與 CA：它們來自 `connection.env` 與 `certs/ca.pem`，**About**（簡體介面為 `关于`）會顯示正在使用的那一份。

**更新。** Windows 與 macOS 上的交易 App 在啟動時向它所設定的閘道檢查新版本（**Settings**、**About…**、**Check for updates**）；更新會把 `connection.env` 換成該閘道的那一份，並且從不動 `certs/ca.pem`。Linux 上的交易 App，以及所有系統上的經理人 App，請下載新的套件，解壓縮到新資料夾，再從舊資料夾複製 `connection.env` 與 `certs/`（交易 App 還要複製 `.env` 與 `cache/`）。營運者發來新的連線包（新位址或新 CA）時，重做第 4 步，包括雜湊核對。

## 常見問題

| 現象 | 處理方法 |
|---|---|
| 啟動指令碼回報連接埠被佔用 | 執行 `stop-all`；如果連接埠仍被佔用，找出佔用它的行程（Windows：`Get-NetTCPConnection -LocalPort <port>`，Linux：`ss -ltnp`） |
| account 或 data 啟動時因 `missing environment variables` 結束 | `.env` 不存在或不完整：按第 4 步建立 |
| 登入被以 `2200` 拒絕 | 帳戶或密碼錯誤，或者還沒有設定密碼（第 6 步） |
| 命令列或 App 的 TLS 驗證失敗 | 本機閘道上次啟動時產生了新的 CA：使用目前的 `logs/gateway-dev-ca.pem`，或再執行一次 `run-client` |
| A 股委託顯示 `39=A` | 它在非交易時段收單佇列中等待下一個交易日 09:29（第 7 步） |
| A 股委託被以 `6000` `risk engine not ready` 拒絕 | 第一次啟動後，kunlun-system 還沒有發佈當天的風控基準；請稍後再試 |

更多內容見 [development.md §8](development.md#8-troubleshooting)。

## 進階：MySQL 與即時行情

範本刻意保持離線。下面兩項都是在你自己的設定目錄中進行的修改：

1. 把 `configs/dev` 複製到你自己的目錄，並在 `.env` 中把 `KUNLUN_CONFIG_DIR` 設為該目錄；啟動指令碼隨後會把 `<dir>/<service>/<service>.toml` 傳給每個服務。
2. **MySQL。** 在 `.env` 中為 kunlun-data 設定 `KUNLUN_DB_BACKEND=mysql` 與 `KUNLUN_DB_*` 連線，為 kunlun-quote 設定 `KUNLUN_QUOTE_DB_BACKEND=mysql` 與 `KUNLUN_QUOTE_DB_*`。[deploy/mysql/](../deploy/mysql/README.md) 用 Docker Compose 執行一台 MySQL 8.4 測試伺服器。兩個儲存位於同一台 MySQL 伺服器時，在你的 `data/data.toml` 中把 `[bars]` 與 `[instruments]` 的 `source` 設為 `"mysql_cross_db"`（[configuration.md §12](configuration.md#12-data-datatoml)）。
3. **即時行情。** [configs/examples/quote-cn-vendors.toml](../configs/examples/quote-cn-vendors.toml) 示範了 HTTP 行情來源的設定區段。其中的每個端點位址都是佔位符：昆侖不附帶任何資料來源位址，端點位址須由你自行取得。使用之前，請確認提供該端點的網站的使用條款，並確保你擁有這些資料的使用權。資料商轉接器只在啟用 cargo 特性 `cn-vendor-sources` 時編譯：在 `.env` 中設定 `KUNLUN_CARGO_FEATURES=kunlun-quote/cn-vendor-sources`，再用 `start-all.ps1 -Build`（或 `start-all.sh --build`）啟動，或用 `cargo build -p kunlun-quote --features cn-vendor-sources` 建置。使用即時 K 線時，請在你的 `order/order.toml` 中設定 `[engine.cna] fill_mode = "quote_bar"`，讓 A 股委託在 K 線觸及其價格時成交。

在三台主機上的正式部署見 [deploy/README.md](../deploy/README.md) 與 [deployment.md](deployment.md)（英文）。
