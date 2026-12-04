+++
title = "架構"
description = "三台主機、從用戶端到撮合引擎再回來的委託路徑、FIX 4.4 回報，以及服務之間的可靠通道。"

[extra]
translation_of = "site/content/architecture.md"
source_sha = "b9615ae600c6"
+++

昆侖（Kunlun）以九個服務執行在三台主機上。只有閘道主機上的閘道面向網際網路；其餘服務透過私有網路彼此通訊。用戶端（兩個 App 與 `kunlun-cli`）經由 TLS 連線到閘道。

{{ figure(id="D01", alt="三台主機與其服務的示意圖：閘道主機為閘道，中台主機為 dispatch、account、reply、system、data 與 position，交易主機為 order 與 quote；實線表示委託與回報，虛線表示行情與資料", caption="三台主機上的服務。實線傳送委託與回報，虛線傳送行情與資料。") }}

## 三台主機

| 主機 | 服務 | 角色 |
|---|---|---|
| 閘道主機 | `kunlun-gateway` | 網際網路入口：TLS 終結、連線防禦、每條連線的行情訂閱、K 線分頁與商品檔分頁 |
| 中台主機 | `kunlun-dispatch`、`kunlun-account`、`kunlun-reply`、`kunlun-system`、`kunlun-data`、`kunlun-position` | 工作階段、含風控的帳務、回報收單、協調與經理人後端、資料庫、部位與損益 |
| 交易主機 | `kunlun-order`、`kunlun-quote` | 模擬撮合與行情 |

開發時，所有服務都依 `configs/dev/` 執行在同一台機器上；用 Docker Compose 的三容器模擬可重現三台主機的架構。

## 委託的路徑

1. 用戶端把委託送到閘道（TLS，連接埠 8888，備援連接埠 8889 與 8890）。
2. 閘道把它轉送給 **dispatch**，由 dispatch 管理工作階段與登入。
3. Dispatch 把它交給 **account**，由 account 指派委託編號並套用風控：帳戶每個幣別的當日交易額度與每個商品的庫存水位，每個市場可設為關閉、試運行或強制。在交易時間外送出的 A 股當日限價委託，會在這裡的非交易時段收單佇列中等待。
4. Account 把它送到 **order**，由 order 依市場分派到模擬的外匯或 A 股撮合引擎。
5. 引擎的結果以 **FIX 4.4 成交回報**傳回 **reply**，reply 驗證、編號後轉送給 dispatch。
6. Dispatch 把回報推送給該帳戶的每個工作階段，並把一份副本轉送給 account；**position** 從 reply 收到每份回報的副本，並記入先進先出批次。

{{ figure(id="D02", alt="一筆委託的旅程示意圖：從用戶端經過 gateway、dispatch、account 與 order，再以 FIX 回報經過 reply 與 dispatch 傳回", caption="一筆委託及其回報的旅程。") }}

## 可靠性

任兩個服務之間的每條連結都是可靠通道：訊息帶有序號，在確認之前留在發送匣中，並在重新連線後再次傳送。每一跳都要等到下游確認後才向上游提交，所以 account 每份回報至少會收到一次，並依 FIX 標籤 49、56 與 34 去除重複。`kunlun-data` 是唯一連線到資料庫的服務，而業務路徑從不等它：資料庫停擺時，它會先暫存。

## 行情

`kunlun-quote` 提供它的三個訂閱者所宣告的 A 股商品的 5 分鐘 K 線：order（有掛單的商品）、position（它要標記價格的商品），以及閘道（已連線用戶端所訂閱商品的聯集）。預設讀取錄製的檔案；HTTP 來源是需要你自行設定的選項。閘道自己回應用戶端的行情請求，從資料服務讀取 K 線分頁與每日商品檔。

## 部位、損益與經理人

`kunlun-position` 把每筆成交記入含手續費與稅的先進先出批次，並依市場與幣別維持五個層級（總計、基金、帳戶、商品、委託）的損益，含最大回撤與恢復因子。`kunlun-system` 是經理人 App 的後端：基金、經理人、帳戶、銀行與其帳本、風控設定、任務、對其他服務的每日目錄發佈、公告，以及交易 App 的已簽章更新發佈。

## 延伸閱讀

- 完整的連線矩陣、生命週期與可靠性設計，請見{{ link(to="reference/architecture", text="架構參考文件", en=true) }}（英文）。
- {{ link(to="features/services", text="服務與工具") }}列出每個服務的功能。
- {{ link(to="reference", text="參考文件") }}索引了設定、部署與協定文件。
