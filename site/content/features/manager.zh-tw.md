+++
title = "昆侖經理人"
description = "營運社群的桌面 App：基金、經理人、帳戶、銀行、調撥、風控、任務、損益與公告。"

[extra]
translation_of = "site/content/features/manager.md"
source_sha = "35914800b10e"
+++

昆侖經理人（`kunlun-manager-app`）是營運基金社群的人所使用的桌面 App。它以 Tauri 與 React 建置，可在 Windows 上執行（macOS 與 Linux 桌面為實驗性支援），並經由閘道連到 kunlun-system。經理人只看得到指派給自己的基金。

{{ figure(id="M02", alt="昆侖經理人的 Funds 頁面：兩個虛構的基金、它們的銀行餘額與帳戶", caption="Funds 頁面，內容為虛構的基金。") }}

## 你可以做什麼

| 範圍 | 頁面 |
|---|---|
| 一般 | **Dashboard**（各基金的每日損益趨勢，以初始資金的百分比表示）、**Funds**、**Managers**、**Accounts**、**Tasks** |
| 資金 | **Bank**、**Transfers**、**Risk control**、**Ledger**、**P&L** |
| 系統 | **Publication**、**Trading calendar**、**Instrument master**、**Quote subscriptions**、**Audit**、**System announcements** |

- **基金、經理人與帳戶。** 建立基金（四個字元的代碼）、它的經理人與它的交易帳戶（基金代碼之下的七位數字）；重設密碼；停用帳戶。管理員可在 **Accounts** 以緊急停用立即停用帳戶，即使資料服務正在重新啟動也可以。
- **銀行與調撥。** 每個基金的每個幣別各有一個銀行。入金與出金在外部與銀行之間移動資金；調撥與回收則在銀行與帳戶之間移動資金。每一筆異動都會寫入 **Ledger**。
- **風控。** 每個帳戶、每個幣別各有一張卡片，顯示當日基準的現金、當日交易額度與其預估使用量；百分比與金額欄位互相連動。每個市場各有一個頁籤，放置每個商品的庫存水位。變更立即生效，並記錄在調整記錄中。
- **任務。** 要求某基金的帳戶在期限前，於某一檔 A 股達成某個數量、市值或平均成本。系統每天早上 08:00 依帳戶前一日收盤時的部位評判每個帳戶；詳細頁面顯示每個帳戶的即時值與差距、最近一次判定與每日進度。交易終端會向每個帳戶顯示它自己的任務。
- **損益。** 每個基金與每個帳戶的損益，滑鼠停留時顯示每個標記價的價格時間，以及儀表板的每日趨勢。
- **商品檔與行情訂閱。** 每日的 A 股商品檔，以及行情服務所提供的商品。
- **系統公告。** 維護與其他通知會在右下角彈出；警告會以橫幅形式停留在每個頁面頂端，直到結束。
- **Pending。** 當系統暫時無法接受某項變更時，App 會自動重送，最長十分鐘，並把它列在 **Pending** 面板中。

金額以其幣別的單位顯示並靠右對齊，不同幣別的資料列絕不會相加或換算。介面提供英文與簡體中文。

## 延伸閱讀

- 使用手冊是儲存庫中的 [`apps/kunlun-manager-app/package/README.md`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-manager-app/package/README.md)，每個套件中也附有。
- App 的所有功能也都可以用 `kunlun-cli manager` 完成。
- {{ link(to="downloads", text="下載") }}列出各個套件；你需要向閘道營運者索取連線包。
