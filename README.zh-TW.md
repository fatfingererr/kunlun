<!-- translation-of: README.md sha256:7b634db30d53 -->
[English](README.md) | [简体中文](README.zh-CN.md) | **繁體中文**

<a name="top"></a>

<div align="center">

<h1>
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/brand/logo-mark.svg" alt="" width="120"><br>
  昆侖
</h1>

<h3>面向外匯與中國 A 股的模擬交易平台：Rust 服務、FIX 4.4 撮合模擬器，以及桌面交易端與經理人端 App。</h3>

[![CI](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/ci.yml)
[![Audit](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml/badge.svg?branch=master)](https://github.com/fatfingererr/kunlun/actions/workflows/audit.yml)
[![Release](https://img.shields.io/github/v/release/fatfingererr/kunlun?display_name=tag&sort=semver)](https://github.com/fatfingererr/kunlun/releases/latest)
[![Last commit](https://img.shields.io/github/last-commit/fatfingererr/kunlun)](https://github.com/fatfingererr/kunlun/commits/master)

[![License: MIT](https://img.shields.io/github/license/fatfingererr/kunlun)](LICENSE)
[![Rust 1.94+](https://img.shields.io/badge/rust-1.94%2B-orange?logo=rust)](Cargo.toml)
[![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-blue)](#-下載)
[![Docs: EN | 簡體 | 繁體](https://img.shields.io/badge/docs-EN%20%7C%20%E7%AE%80%E4%BD%93%20%7C%20%E7%B9%81%E9%AB%94-informational)](https://fatfingererr.github.io/kunlun/zh-tw/)

[![Documentation site](https://img.shields.io/badge/docs-website-0b7285?logo=readthedocs&logoColor=white)](https://fatfingererr.github.io/kunlun/zh-tw/)
[![Getting started](https://img.shields.io/badge/guide-getting%20started-0b7285)](https://fatfingererr.github.io/kunlun/zh-tw/getting-started/)
[![Downloads](https://img.shields.io/github/downloads/fatfingererr/kunlun/total?label=downloads)](https://github.com/fatfingererr/kunlun/releases)
[![Stars](https://img.shields.io/github/stars/fatfingererr/kunlun?style=social)](https://github.com/fatfingererr/kunlun)

<a href="#-重點功能">重點功能</a>&nbsp;&bull;&nbsp;<a href="#-實際操作">實際操作</a>&nbsp;&bull;&nbsp;<a href="#-快速開始">快速開始</a>&nbsp;&bull;&nbsp;<a href="#-下載">下載</a>&nbsp;&bull;&nbsp;<a href="#-架構">架構</a>&nbsp;&bull;&nbsp;<a href="#-文件">文件</a>&nbsp;&bull;&nbsp;<a href="#-貢獻與安全">貢獻</a>

<img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-overview-dark-en.png" alt="昆侖交易終端：委託表單、含成交與價格線的 5 分鐘 K 線，以及委託清單" width="860">

</div>

> [!IMPORTANT]
> **免責聲明。** 昆侖僅供學習、研究與模擬使用。它的撮合引擎是模擬器：不連接任何券商或交易所，也不執行任何真實交易。它顯示的任何內容都不構成投資建議，價格、K 線與損益都可能延遲、錯誤或不完整。本軟體依 MIT 授權條款「依現狀」提供，不得用於管理他人資金或經營受監管業務，與任何交易所、資料提供者或金融機構（包括昆侖銀行〔Bank of Kunlun〕）均無關聯。請閱讀 [DISCLAIMER.zh-TW.md](DISCLAIMER.zh-TW.md)。

## ✨ 重點功能

- **兩個市場，一個平台：** 外匯與中國 A 股（上交所、深交所）經由同一個 TLS 閘道；委託依序經過用戶端 → dispatch → account → order，FIX 4.4 回報原路傳回。
- **只有模擬，沒有真實交易：** 外匯與 A 股撮合引擎；A 股委託可立即成交，或依 5 分鐘 K 線成交（觸價規則，成交量不超過該 K 線的量）。不連接任何券商或交易所。
- **風控與非交易時段收單：** 每個帳戶的當日額度與庫存水位，每個市場可設為關閉、試運行或強制；交易時段外送出的 A 股當日委託先等待，於下一個交易日 09:29 送出。
- **五個層級的部位與損益：** 先進先出批次，含手續費與稅；總計、基金、帳戶、商品與委託的損益，最大回撤與恢復因子。
- **走勢圖上看自己的成交：** 交易 App 中有 5 分鐘 K 線、昨收、成交量分布、成交箭頭與委託價格線。
- **基金管理：** 經理人 App 中有基金、經理人、帳戶、銀行、調撥、帳本、含目標與期限的任務、每日損益儀表板與系統公告。
- **幾分鐘內離線執行：** `configs/dev/` 中的範本設定讀取錄製的 K 線，所有儲存都使用 SQLite；不需要網路，也不需要資料商。

<table>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-overview-en.png" alt="交易終端" width="260"></a><br><b>交易終端</b><br>委託表單、5 分鐘 K 線、委託</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#trading-terminal"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-order-entry-en.png" alt="下單" width="260"></a><br><b>下單</b><br>從 K 線取價，按 L 買進</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#chart"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-chart-fills-en.png" alt="含成交的 K 線" width="260"></a><br><b>含成交的 K 線</b><br>成交箭頭、成交量分布、價格線</td>
  </tr>
  <tr>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#positions"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-positions-en.png" alt="部位與損益" width="260"></a><br><b>部位與損益</b><br>FIFO 批次、回撤、恢復因子</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#plan"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/trading-plan-en.png" alt="計畫與風控額度" width="260"></a><br><b>計畫與風控額度</b><br>目標與當日額度</td>
    <td align="center" width="33%"><a href="https://fatfingererr.github.io/kunlun/zh-tw/gallery/#manager"><img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/thumbs/manager-overview-en.png" alt="昆侖經理人" width="260"></a><br><b>昆侖經理人</b><br>基金、銀行、風控、任務、每日損益</td>
  </tr>
</table>

<p align="right"><a href="#top">回到頂端</a></p>

## 🎬 實際操作

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/trading/trading-order-entry-en.gif" alt="從 K 線取價、用鍵盤下單並查看委託清單（模擬成交）" width="860">
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/fatfingererr/kunlun/docs/assets/manager/manager-risk-en.gif" alt="在昆侖經理人中設定帳戶的當日交易額度與庫存水位" width="860">
</p>

<sub>截圖與錄影中的委託、成交、部位、基金與帳戶都是模擬的。</sub>更多截圖請見[圖庫](https://fatfingererr.github.io/kunlun/zh-tw/gallery/)。

<p align="right"><a href="#top">回到頂端</a></p>

## ⚡ 快速開始

在一台機器上離線執行：範本設定 `configs/dev/` 讀取錄製的行情資料，由模擬引擎撮合委託，所有儲存都使用 SQLite。需要 Rust 1.94 或更新版本；Windows 上需要 MSVC 建置工具，並在 PowerShell 中執行 cargo。

```powershell
# Windows（PowerShell）
cargo build --workspace --bins
.\target\debug\kunlun-secret.exe env-example --fill --output .env    # 輸入的密碼就是管理員 admin 的密碼
.\scripts\dev\start-all.ps1
.\target\debug\kunlun-cli.exe manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
.\target\debug\kunlun-cli.exe --account A0010000002 --ca logs\gateway-dev-ca.pem
```

<details>
<summary>Linux</summary>

```bash
# Linux
cargo build --workspace --bins
target/debug/kunlun-secret env-example --fill --output .env          # 輸入的密碼就是管理員 admin 的密碼
scripts/dev/start-all.sh
target/debug/kunlun-cli manager --direct 127.0.0.1:7778 --user admin account reset-password A0010000002 --new-password 'trader-pass-1'
target/debug/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
```

</details>

用 `trader-pass-1` 登入後輸入 `buy EURUSD 100000 1.08345`：模擬外匯引擎會立即成交，任何時間都可以。A 股委託（`buy 600519 100 1688.00`）在交易日上海時間 09:29 至 14:55 之間成交，其他時間進入非交易時段收單佇列等待。這只是簡要流程；[完整指南](https://fatfingererr.github.io/kunlun/zh-tw/getting-started/)（[docs/getting-started.zh-TW.md](docs/getting-started.zh-TW.md)）逐步說明每個步驟、交易 App、經理人 App、走勢圖、測試以及三主機模擬。

<details>
<summary>行情資料來源</summary>

昆侖不附帶任何資料來源位址，預設讀取錄製檔案。昆侖與任何網站、資料商或交易所均無關聯。第三方端點並非公開 API，隨時可能變更或拒絕存取；你必須自行取得資料的使用權，並遵守各網站的條款。資料不附帶任何關於準確、及時或完整的保證。[configs/examples/quote-cn-vendors.toml](configs/examples/quote-cn-vendors.toml) 以佔位符示範 HTTP 來源的設定；資料商轉接器只在啟用 cargo 特性 `kunlun-quote/cn-vendor-sources` 時編譯。

</details>

<p align="right"><a href="#top">回到頂端</a></p>

## 📥 下載

[GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest) 上的每個版本都提供兩個 App 的可攜式套件，涵蓋 Windows（x86_64）、macOS（universal，Intel 與 Apple silicon）與 Linux（x86_64）。套件不含連線設定：你所連線的閘道的營運者會給你一個連線包和一個帳號。

| | Windows x64 | macOS（Intel 與 Apple silicon） | Linux x86_64 |
|---|---|---|---|
| 昆侖交易終端 | 支援 | 支援 | 實驗性 |
| 昆侖經理人 | 支援（含安裝程式） | 實驗性 | 實驗性 |

各服務與命令列工具（`kunlun-cli`、`kunlun-secret`）執行在 Linux 上（以 systemd 部署），Windows 用於開發。

- **執行前先驗證：** 每個版本都帶有已簽章的 `SHA256SUMS` 與建置來源證明（[如何驗證](docs/getting-started.zh-TW.md#使用發佈套件)）。
- **未做程式碼簽署：** 首次啟動時，Windows SmartScreen 與 macOS Gatekeeper 可能給出警告；上面的驗證才是確認檔案就是該版本所發佈檔案的方法。

## 🧭 架構

```mermaid
flowchart LR
  CL(["用戶端<br/>App · kunlun-cli · SDK"]) -- "TLS :8888" --> GW
  subgraph A["閘道主機"]
    GW["閘道服務<br/>kunlun-gateway"]
  end
  subgraph B["中台主機"]
    DP["分發服務<br/>kunlun-dispatch"] --> AC["帳戶服務<br/>風控 · 非交易時段收單<br/>kunlun-account"]
    AC --> SY["系統服務<br/>經理人後端<br/>kunlun-system"]
    RP["回報服務<br/>kunlun-reply"] --> DP
    PO["部位服務<br/>部位與損益<br/>kunlun-position"]
    DA[("資料服務<br/>MySQL 或 SQLite<br/>kunlun-data")]
  end
  subgraph C["交易主機"]
    OR["訂單服務<br/>外匯與 A 股撮合引擎<br/>kunlun-order"]
    QU["行情服務<br/>5 分鐘 K 線<br/>kunlun-quote"]
  end
  GW --> DP
  AC -- 委託 --> OR
  OR -- "FIX 4.4 回報" --> RP
  RP -. 副本 .-> PO
  QU -. K 線 .-> OR
  QU -. K 線 .-> PO
  QU -. K 線 .-> GW
  SY -.-> DA
  PO -.-> DA
```

*圖 1：各服務及其主要連線（已簡化；資料與行情的連結以虛線表示）。完整的連線矩陣 K1–K31 與生命週期見 [docs/architecture.md](docs/architecture.md)（英文）。*

<details>
<summary>完整拓撲（ASCII）與說明</summary>

```text
        Internet clients (TLS)
               │ K1 :8888
   ┌──── 閘道主機 ─────┐
   │  kunlun-gateway   │
   └────────┬──────────┘
            │ K2 :8080 relay
 ┌──────────▼──────────────────────── 中台主機 ─────────────────────────────────┐
 │  kunlun-dispatch ──K4 127.0.0.1:9101──► kunlun-account ──K7──► kunlun-system │
 │        ▲                                      │                    ▲         │
 │        │ K6b 127.0.0.1:9102                   │                    │ K10     │
 │  kunlun-reply :4880 ───────────────────────────┼────────────────────┘         │
 └────────▲──────────────────────────────────────┼───────────────────────────────┘
          │ K6a FIX 4.4 reports                   │ K5 :9999 orders (K8 heartbeat on the same port)
 ┌────────┴────────────────── 交易主機 ──────────▼───────────────────────────────┐
 │  kunlun-order :9999   market resolver → { FX engine, A-share engine } → FIX   │
 │        │ K19 127.0.0.1:9130 bars of the symbols with resting A-share orders   │
 │        ▼                                                                      │
 │  kunlun-quote :9130   5-minute bars → order, position (K18), gateway (K22)    │
 └────────┬──────────────────────────────────────────────────────────────────────┘
          │ K21
          ▼ recorded bar files (default), or the HTTP sources you configure
```

- 委託的路徑是用戶端 → dispatch → account → order；回報的路徑是 order → reply → dispatch，dispatch 把回報推送給該帳戶的每個工作階段，並轉發給 account。
- 服務之間的每條連結都使用 `RedundantChannel`（序號、寄件匣、ack/nack、重新連線後重送）；每一跳都在下游確認後才向上游提交，因此 account 至少收到每份回報一次，並依 FIX 標籤（49、56、34）去除重複。
- 回報一律是 FIX 4.4；帳戶由 4 個字元的基金代碼加 7 位帳號組成。
- 中台主機上的 `kunlun-data`（K11 `127.0.0.1:9110`，圖中未畫）儲存 account 與 dispatch 上報的日誌事件與稽核記錄，由 system 最先啟動。它是唯一連線資料庫的服務，業務路徑從不等待它。
- 中台主機上還有 `kunlun-position`（`127.0.0.1:9120`，圖中未畫）：從 reply 收到每份回報的副本（K14，從不延遲回報），從 reply 的 FIX 日誌補回漏收的副本，維護部位與損益並傳送給 kunlun-data（K17），回答 dispatch 轉來的用戶端部位、帳戶損益與委託損益查詢（K15）。它的標價來自 kunlun-quote 推送的 K 線（K18，中台主機 → 交易主機 `:9130`）。
- 交易主機上的 `kunlun-quote` 為三個訂閱方宣告的 A 股商品提供 5 分鐘 K 線：order（K19，有掛單的商品）、position（K18，需要標價的商品）與 gateway（K22，閘道主機 → 交易主機 `:9130`，所有已連線用戶端訂閱的聯集）。訂閱持續到訂閱方將其移除為止。
- 行情類請求由 gateway 自己回答：訂閱屬於連線；K 線分頁與每日商品檔分頁來自 kunlun-data（K23，閘道主機 → 中台主機 `:9110`），它以唯讀方式讀取 kunlun-quote 的表。

</details>

## 🧩 元件

| 元件 | 說明 | 指南 |
|---|---|---|
| 昆侖交易終端 | 桌面交易 App（egui）：委託、部位、計畫、任務、含成交的 5 分鐘走勢圖、已簽章的線上更新 | [使用說明](apps/kunlun-trading-app/package/README.md)（英文） |
| 昆侖經理人 | 桌面經理人 App（Tauri 與 React）：基金、經理人、帳戶、銀行、風控、任務、系統公告 | [使用說明](apps/kunlun-manager-app/package/README.md)（英文；[简体中文](apps/kunlun-manager-app/package/README.zh-CN.md)） |
| 昆侖醬 | AI 交易夥伴（egui）：以交易 App 的走勢圖、委託表單與表格為底，加上一位會聊天、畫圖、在圖上講解，並用你接上的模型操作同一個帳戶的角色；從原始碼執行 | [README](apps/kunlun-chan/README.md)（英文） |
| `kunlun-cli`、`kunlun-secret` | 命令列用戶端；密碼、憑證與更新簽章 | [docs/development.md](docs/development.md)（英文） |
| SDK | `kunlun-client`（交易）、`kunlun-manager-client`（經理人） | [交易](sdk/client/rust/README.md)、[經理人](sdk/manager/rust/README.md)（英文；交易 SDK 另有 [简体中文](sdk/client/rust/README.zh-CN.md)） |

以 Rust 2021（最低版本 1.94）、egui、Tauri 2、React 19，以及 MySQL 8.4 或 SQLite 建置。

<details>
<summary>服務與函式庫（九個服務）</summary>

| 服務 | 主機 | 職責 |
|---|---|---|
| `kunlun-gateway` | 閘道主機 | 網際網路用戶端入口：TLS 終結、連線防護，把用戶端連線轉發給 dispatch；行情由它自己提供：依連線訂閱 5 分鐘 K 線（來自 kunlun-quote）、K 線分頁與每日商品檔分頁（來自 kunlun-data），以及每個新商品檔版本的通知 |
| `kunlun-dispatch` | 中台主機 | 工作階段管理：網際網路用戶端（經 gateway）登入、委託上行、回報與狀態分發 |
| `kunlun-account` | 中台主機 | 帳戶服務：委託受理關卡、委託編號分配、分片風控（每個帳戶依幣別的當日交易額度與依商品的庫存水位，由經理人設定；每個市場可設為關閉、試運行或強制）、委託與回報快取（WAL）、每日發佈中的帳戶任務（查詢與變更通知）；非交易時段收單：交易時段外送出的 A 股當日限價單在 account 中等待，於下一個交易日 09:29 依到達順序送出 |
| `kunlun-reply` | 中台主機 | 回報接收：驗證 FIX 回報、分配 reply_seq、轉發給 dispatch |
| `kunlun-system` | 中台主機 | 協調：委託編號與 reply_seq 號段、依市場暫停交易、委託心跳、啟動子行程（kunlun-data 當機後重新啟動）；經理人 App 的後端：使用者、基金、帳戶、基金銀行及其帳本、帳戶的風控設定與每日風控基準、基金的任務（依截止日期為每個帳戶與商品設定目標，每天 08:00 判定）、每日發佈給 dispatch、account 與 position、基金損益、從 kunlun-data 讀取的商品檔、緊急暫停帳戶、系統公告，以及交易 App 的已簽章更新版本；其資料由 kunlun-data 儲存 |
| `kunlun-data` | 中台主機 | 資料服務，唯一能存取共用資料庫 `kunlun`（MySQL 或 SQLite）的服務：儲存業務日誌事件、稽核記錄以及部位與損益，資料庫無法使用時先寫入本機暫存；以唯讀方式從 kunlun-quote 的 K 線回答 gateway 的 K 線分頁，並從 kunlun-quote 的商品表回答商品檔查詢 |
| `kunlun-position` | 中台主機 | 部位與損益：把每筆成交依先進先出記入批次（含手續費與稅），依市場與幣別計算五個層級（總計、基金、帳戶、商品、委託）的損益、最大回撤與恢復因子，用 kunlun-quote 推送的 K 線標價，匯出到 kunlun-data，回答用戶端的部位查詢 |
| `kunlun-order` | 交易主機 | 委託外殼：依市場分派到外匯與 A 股模擬撮合引擎，產生 FIX 4.4 回報；A 股委託立即成交（`instant`），或依 kunlun-quote 的 5 分鐘 K 線成交（`quote_bar`：觸價規則，按限價或更優的 K 線開盤價成交，數量不超過該 K 線的成交量） |
| `kunlun-quote` | 交易主機 | 行情：依排程從錄製檔案（預設）或你設定的 HTTP 來源讀取訂閱方（order、position、gateway）宣告的商品的 A 股 5 分鐘 K 線，並把每根新的或有變化的 K 線推送給它們；維護 A 股交易日曆；在交易日 08:00 產生每日 A 股商品檔（名稱、狀態、昨收、漲跌停），09:20 確認；有自己的儲存（MySQL 資料庫 `kunlun_quote` 或 SQLite） |

此外還有模擬撮合引擎函式庫（`kunlun-sim-core`，市場規則在 `kunlun-sim-fx` 與 `kunlun-sim-cna`，以及 A 股委託的 K 線撮合）、kunlun-data 與 kunlun-quote 共用的資料庫函式庫 `kunlun-db`、風控引擎函式庫 `kunlun-risk`（供 kunlun-account 使用，附日誌工具 `risk-wal`）、kunlun-system 資料庫的表結構 `kunlun-system-schema`、三個桌面 App、兩個 Rust SDK 與兩個命令列工具：

- **昆侖交易終端**（`kunlun-trading-app`，egui）：委託、部位及其損益、含目標與當日風控額度的計畫、帳戶的任務、委託商品的 5 分鐘走勢圖與帳戶成交、來自商品檔的商品名稱、已簽章的線上更新。
- **昆侖經理人**（`kunlun-manager-app`，Tauri 與 React）：基金、經理人、帳戶、銀行、調撥、帳本、損益、風控、任務、商品檔、系統公告；經由 gateway 連線 kunlun-system。
- **昆侖醬**（`kunlun-chan`，egui）：以交易 App 的走勢圖、委託表單與表格組成的 AI 交易夥伴；模型可以是支援 Agent Client Protocol 的代理，或你自己的 OpenAI 相容 API。
- **SDK**：`kunlun-client`（交易用戶端協定）與 `kunlun-manager-client`（經理人協定）。
- **工具**：`kunlun-cli`（網際網路用戶端，包括 `kunlun-cli manager`）與 `kunlun-secret`（為 `.env` 產生密碼雜湊、資料庫密碼與 ClOrdID 金鑰，gateway 的私有 CA 與 TLS 憑證，更新簽章）。

</details>

<details>
<summary>目錄結構</summary>

```text
common/                 kunlun-common: wire protocol, FIX report dialect, market and account models,
                        reliable channels, stub interfaces
services/               gateway, dispatch, account, order, reply, system, data, position, quote
libs/                   simulated matching engines (kunlun-sim-core, kunlun-sim-fx, kunlun-sim-cna), database
                        library (kunlun-db), risk engine (kunlun-risk), kunlun-system's database schema
                        (kunlun-system-schema)
apps/                   kunlun-trading-app (desktop trading App), kunlun-manager-app (desktop manager App),
                        kunlun-chan (AI trading partner)
tools/                  kunlun-cli (command-line client), kunlun-secret (secrets, certificates, signing keys)
sdk/                    kunlun-client (trading SDK), kunlun-manager-client (manager SDK)
tests/e2e/              kunlun-e2e: end-to-end tests that start the real service binaries
configs/dev/            offline template configuration and shared sample data (no addresses or secrets)
configs/examples/       configuration examples (HTTP market-data sources, with placeholders)
configs/app-connection/ connection profiles of the desktop Apps (dev: local gateway; release: packaged into releases)
.env.example            template of the git-ignored .env with host addresses, secrets, and database settings
deploy/systemd/         systemd units for the nine services
deploy/compose/         configuration overrides for docker-compose.dev.yml
deploy/mysql/           MySQL 8.4 test server (Docker Compose)
deploy/README.md        three-machine installation guide
scripts/dev/            start and stop (start-all, stop-all, and the per-host prepare-host, start-gateway-host,
                        start-proxy-host), build-release, pack-client, pack-manager, run-client, run-manager,
                        new-gateway-ca, publish-update, announce, check-versions, third-party-licenses
scripts/ci/             repository checks of CI: links, translation headers, machine-specific strings
.github/                CI workflows, Dependabot, issue and pull request templates
docs/                   documentation
Dockerfile              builder and runtime image used by docker-compose.dev.yml
docker-compose.dev.yml  three-machine simulation
```

</details>

<p align="right"><a href="#top">回到頂端</a></p>

## 📚 文件

文件網站 [fatfingererr.github.io/kunlun](https://fatfingererr.github.io/kunlun/) 提供英文、简体中文與繁體中文。所有文件都以英文為原文。

| 開始閱讀 | 網站 | 儲存庫 |
|---|---|---|
| 快速入門 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/getting-started/) | [docs/getting-started.zh-TW.md](docs/getting-started.zh-TW.md) |
| 使用發佈套件 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/downloads/) | [docs/getting-started.zh-TW.md](docs/getting-started.zh-TW.md#使用發佈套件) |
| 交易終端使用說明 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/features/trading-terminal/) | [使用說明](apps/kunlun-trading-app/package/README.md)（英文） |
| 經理人使用說明 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/features/manager/) | [使用說明](apps/kunlun-manager-app/package/README.md)（英文） |
| 架構 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/architecture/) | [docs/architecture.md](docs/architecture.md)（英文） |
| 設定 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/reference/configuration/) | [docs/configuration.md](docs/configuration.md)（英文） |
| 協定 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/reference/) | [docs/protocols/](docs/protocols/client-v1.md)（英文） |
| 術語表 | [網站](https://fatfingererr.github.io/kunlun/zh-tw/glossary/) | [docs/glossary.md](docs/glossary.md) |

<details>
<summary>全部文件</summary>

所有文件都以英文為原文。標有「简体中文」或「繁體中文」的文件另有簡體中文或繁體中文譯本；深度參考文件（設定、協定、架構）只有英文。

| 文件 | 內容 |
|---|---|
| [docs/getting-started.zh-TW.md](docs/getting-started.zh-TW.md) | 從複製儲存庫到在交易 App 中下單，全程離線（[简体中文](docs/getting-started.zh-CN.md)） |
| [docs/architecture.md](docs/architecture.md) | 服務、拓撲、連線矩陣 K1–K31、委託與回報的生命週期、部位與損益、行情、經理人功能、風控、任務、每日商品檔、可靠性 |
| [docs/development.md](docs/development.md) | 建置、測試、在本機執行全部服務、命令列工具、SDK 範例 |
| [docs/configuration.md](docs/configuration.md) | 每個設定區段與鍵、`clients.toml`、`instruments.toml`、App 的 `connection.env` 與 `.env` |
| [docs/deployment.md](docs/deployment.md) | 部署模式、連接埠與防火牆、啟動順序、NTP、TLS、持久化資料、監控、各功能的上線步驟 |
| [deploy/README.md](deploy/README.md) | 在三台主機上以 systemd 逐步安裝 |
| [docs/operations/release-trading-app.md](docs/operations/release-trading-app.md) | 發佈可線上更新的交易 App 版本（[简体中文](docs/operations/release-trading-app.zh-CN.md)） |
| [docs/operations/release-github.md](docs/operations/release-github.md) | 在 GitHub Releases 發佈某個版本的套件、連線包、為使用者開通（[简体中文](docs/operations/release-github.zh-CN.md)） |
| [docs/protocols/client-v1.md](docs/protocols/client-v1.md) | 用戶端訊框 v1：登入、訊息、行情、K 線與商品檔分頁、目標、風控計畫、任務、經理人協定 |
| [docs/protocols/update-v1.md](docs/protocols/update-v1.md) | 交易 App 更新協定：版本、清單與簽章、檔案下載 |
| [docs/protocols/fix-dialect.md](docs/protocols/fix-dialect.md) | 昆侖的 FIX 4.4 執行回報方言 |
| [docs/protocols/internal.md](docs/protocols/internal.md) | 內部協定 K2、K4–K19、K22–K28、K30、K31 |
| [services/system/PROTOCOL.md](services/system/PROTOCOL.md) | kunlun-system：號段、控制、每日發佈、啟動器、緊急通道、管理介面 |
| [docs/error-codes.md](docs/error-codes.md) | 拒絕碼與錯誤目錄 |
| [docs/glossary.md](docs/glossary.md) | 術語表，含各 App 的中文用語 |
| [configs/README.md](configs/README.md) | 設定檔案與查找規則 |
| [apps/kunlun-trading-app/package/README.md](apps/kunlun-trading-app/package/README.md) | 昆侖交易終端使用說明（簡體中文版籌備中） |
| [apps/kunlun-manager-app/package/README.md](apps/kunlun-manager-app/package/README.md) | 昆侖經理人使用說明（[简体中文](apps/kunlun-manager-app/package/README.zh-CN.md)） |
| [apps/kunlun-chan/README.md](apps/kunlun-chan/README.md) | 昆侖醬：執行方式、接上模型、檔案與原始碼結構 |
| [sdk/client/rust/README.md](sdk/client/rust/README.md) | 交易用戶端 SDK `kunlun-client`（[简体中文](sdk/client/rust/README.zh-CN.md)，部分翻譯） |
| [sdk/manager/rust/README.md](sdk/manager/rust/README.md) | 經理人 SDK `kunlun-manager-client` |
| [CONTRIBUTING.md](CONTRIBUTING.md) | 建置、測試、提交與簽署規則、翻譯（[简体中文](CONTRIBUTING.zh-CN.md)） |
| [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md) | 貢獻者公約 2.1（[简体中文](CODE_OF_CONDUCT.zh-CN.md)） |
| [SECURITY.md](SECURITY.md) | 漏洞回報、威脅模型、更新簽章公鑰（[简体中文](SECURITY.zh-CN.md)） |
| [DISCLAIMER.zh-TW.md](DISCLAIMER.zh-TW.md) | 關於模擬、投資建議、受監管用途與行情資料的條款（[简体中文](DISCLAIMER.zh-CN.md)） |
| [NOTICE](NOTICE) | 第三方資源、錄製的測試資料、名稱與關聯關係 |
| [CHANGELOG.md](CHANGELOG.md) | 各版本的變更 |

</details>

## 🚧 專案狀態

昆侖目前是 0.x 版本，由一位維護者以盡力而為的方式維護：不承諾 issue、Pull Request（PR）或提問的回應時間。在 1.0 之前，協定、設定鍵、儲存格式與 API 可能在次版本之間發生不相容的變更；變更記錄見 [CHANGELOG.md](CHANGELOG.md)。

## 🤝 貢獻與安全

歡迎回報問題、提問與提交 Pull Request；請先閱讀 [CONTRIBUTING.md](CONTRIBUTING.md)（英文；[简体中文](CONTRIBUTING.zh-CN.md)），較大的變更請先開 issue 討論。Pull Request 中的每個 commit 都要帶 DCO 的 `Signed-off-by` 行。安全漏洞請透過 GitHub 的[私密漏洞回報](https://github.com/fatfingererr/kunlun/security/advisories/new)提交，切勿開公開 issue（[SECURITY.md](SECURITY.md)）。昆侖的開發借助 AI 程式設計助理，主要是 Claude Code；每項變更在合併前都由維護者審閱，借助助理完成的 commit 會在 `Co-Authored-By` 尾註中註明（[AI 輔助貢獻的規則](CONTRIBUTING.md#ai-assisted-contributions)）。所有參與者都須遵守[行為準則](CODE_OF_CONDUCT.md)。

## 📃 授權條款

MIT；見 [LICENSE](LICENSE)。第三方資源及其授權條款列在 [NOTICE](NOTICE) 中。昆侖是模擬器：使用之前請閱讀[免責聲明](DISCLAIMER.zh-TW.md)。

<p align="right"><a href="#top">回到頂端</a></p>
