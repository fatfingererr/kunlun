+++
title = "服務與工具"
description = "昆侖背後的九個 Rust 服務、命令列用戶端、兩套 SDK 與密碼工具。"

[extra]
translation_of = "site/content/features/services.md"
source_sha = "785e0b2a93d7"
+++

昆侖（Kunlun）由九個 Rust 服務、一個命令列用戶端、兩套 Rust SDK 與一個處理密碼的工具組成。服務執行在三台機器（A、B 與 C）上；開發時，全部服務都依範本設定執行在同一台機器上。

## 九個服務

| 服務 | 機器 | 功能 |
|---|---|---|
| `kunlun-gateway` | A | 來自網際網路的唯一入口：TLS、連線防禦，並把用戶端連線轉送到 dispatch；它也提供行情（5 分鐘 K 線的訂閱、K 線分頁與每日商品檔） |
| `kunlun-dispatch` | B | 工作階段：用戶端登入、委託上行，以及回報與狀態的扇出 |
| `kunlun-account` | B | 帳務：委託收單閘門、委託編號、分片的風控（每個幣別的當日交易額度與每個商品的庫存水位，每個市場可設為關閉、試運行或強制）、委託與回報快取、帳戶的任務，以及 A 股當日限價委託的非交易時段收單佇列（off-hours queue） |
| `kunlun-reply` | B | 回報收單：驗證 FIX 回報、編號並轉送給 dispatch |
| `kunlun-system` | B | 協調與經理人 App 的後端：號段、交易暫停、子行程啟動、使用者、基金、銀行、帳本、風控設定、任務、每日發佈資料、公告，以及交易 App 的已簽章更新發佈 |
| `kunlun-data` | B | 資料服務，也是唯一能存取共用資料庫（MySQL 或 SQLite）的服務：日誌事件、稽核記錄、部位與損益 |
| `kunlun-position` | B | 依先進先出批次計算部位與損益，依市場與幣別，含最大回撤與恢復因子，並以 5 分鐘 K 線標記價格 |
| `kunlun-order` | C | 委託外殼：依市場分派到模擬的外匯與 A 股撮合引擎，並產生 FIX 4.4 回報 |
| `kunlun-quote` | C | 行情：A 股 5 分鐘 K 線，來自錄製檔案（預設）或你設定的 HTTP 來源，並提供交易日曆與每日商品檔 |

委託依序經過 client、dispatch、account、order；它的回報依序經過 order、reply、dispatch。任兩個服務之間的每條連結都是可靠通道，具備序號、發送匣與確認。請見{{ link(to="architecture", text="架構") }}。

## 模擬撮合

撮合引擎是函式庫（`kunlun-sim-core`、`kunlun-sim-fx`、`kunlun-sim-cna`）。外匯委託隨時立即成交。A 股委託立即成交，或依 5 分鐘 K 線成交（觸價規則，成交價為限價或較優時的 K 線開盤價，數量以該 K 線的成交量為上限），而在交易時間外送出的當日限價委託，會在非交易時段收單佇列中等待下一個交易日。昆侖不連接任何券商或交易所。

## 工具與 SDK

- **`kunlun-cli`** 是網際網路協定的命令列用戶端：登入、送出與取消委託、查詢部位與損益、訂閱 K 線。`kunlun-cli manager` 能完成經理人 App 的所有功能。
- **`kunlun-secret`** 產生部署所需的密碼：密碼雜湊、資料庫密碼與 `.env` 用的委託編號金鑰、閘道的私有 CA 與 TLS 憑證，以及更新簽章金鑰。
- **SDK**：`kunlun-client`（交易用戶端協定）與 `kunlun-manager-client`（經理人協定），皆為附有範例的 Rust 函式庫。

## 行情

昆侖不附帶任何資料來源位址；它的預設設定讀取錄製的檔案。它與任何網站、資料商或交易所均無關聯。若你設定 HTTP 來源，你必須擁有該資料的權利，並遵守其提供者的條款。

## 延伸閱讀

- {{ link(to="reference", text="參考文件") }}含有設定、部署與開發指南以及各協定，皆為英文。
- {{ link(to="getting-started", text="快速入門") }}會在一台機器上執行這些服務。
