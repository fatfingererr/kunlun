+++
title = "功能"
description = "昆侖（Kunlun）包含什麼：交易終端、經理人 App，以及它們背後的服務與工具。"
template = "section.html"

[extra]
translation_of = "site/content/features/_index.md"
source_sha = "81964e40fa01"
+++

昆侖（Kunlun）由三個彼此配合的部分組成。每個部分都只做模擬：不連接任何券商或交易所，也不會執行任何真實交易。

## 交易終端

{{ link(to="features/trading-terminal", text="昆侖交易終端") }}是帳戶持有人用來交易的桌面 App。它可對外匯貨幣對與中國 A 股送出限價委託並追蹤委託，顯示部位與其損益、帶有目標與風控額度的計畫、帳戶的任務，以及該商品的 5 分鐘 K 線圖，圖上標示帳戶自己的成交。

## 經理人端

{{ link(to="features/manager", text="昆侖經理人") }}是營運社群的人所使用的 App：建立基金、經理人與帳戶，為銀行入金，向帳戶調撥資金，設定風控額度，定義任務，追蹤各基金的每日損益，並發佈維護公告。

## 服務與工具

{{ link(to="features/services", text="服務與工具") }}是兩個 App 所連線的對象：TLS 閘道、工作階段與委託路由、含風控的帳務、模擬撮合引擎、部位與損益、行情，以及唯一會存取資料庫的資料服務。命令列用戶端與兩套 Rust SDK 使用與 App 相同的協定。

## 接下來看哪裡

- 在{{ link(to="gallery", text="圖庫") }}中看兩個 App 的實際操作。
- 依照{{ link(to="getting-started", text="快速入門") }}在一台機器上離線執行整個系統。
- 從{{ link(to="downloads", text="下載") }}取得 App（你需要向閘道營運者索取連線包）。
- 在{{ link(to="architecture", text="架構") }}中了解各部分如何組合在一起。
