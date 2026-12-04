+++
title = "常見問題"
description = "關於昆侖是什麼與不是什麼、資料從哪裡來、連線包、安裝 App、平台、語言與隱私的解答。"

[extra]
translation_of = "site/content/faq.md"
source_sha = "3cb0854cf416"
+++

## 這是真實交易嗎？ {#real-trading}

不是。昆侖（Kunlun）是供學習、研究與模擬使用的模擬器。它的撮合引擎是依簡單規則成交委託的函式庫；它不連接任何券商或交易所，也不執行任何真實交易。委託、成交、部位、餘額、銀行與調撥都只存在於模擬之中。它顯示的任何內容都不構成投資建議。請閱讀{{ link(to="about/disclaimer", text="免責聲明") }}。

## 價格從哪裡來？ {#data}

昆侖不附帶任何行情資料來源。它的預設設定從檔案讀取少數證券的錄製 5 分鐘 K 線，這些檔案只用來測試解析器與讓系統離線執行；它們不是資料產品，也不會持續更新。本網站的截圖使用合成的 K 線，並標示為模擬資料。你可以自行設定 HTTP 來源，但這時你必須擁有該資料的權利，並遵守其提供者的條款。昆侖與任何網站、資料商或交易所均無關聯。

## 什麼是連線包？ {#connection-pack}

你下載的套件中不含任何連線設定。你所連線的閘道的營運者會給你一個連線包：`connection.env`（位址與備援連接埠）與 `certs/ca.pem`（閘道私有憑證授權單位的憑證），以及一個帳戶與第一組密碼。把這兩個檔案放在程式旁邊，並透過另一個管道向營運者確認 `ca.pem` 的 SHA-256。如果你自己執行全部，{{ link(to="getting-started", text="快速入門") }}說明如何製作它們。

## Windows 顯示「Windows 已保護您的電腦」，macOS 拒絕開啟 App，為什麼？ {#smartscreen}

套件沒有以 Authenticode 憑證或 Apple Developer ID 做程式碼簽署。在 Windows 上選擇「其他資訊」，再選「仍要執行」；在 macOS 上，以 `xattr -dr com.apple.quarantine <folder>` 一次性移除解壓縮後資料夾的隔離標記。請先驗證下載的檔案，做法見{{ link(to="downloads", text="下載") }}。

## 支援哪些平台？ {#platforms}

| 元件 | 支援 | 實驗性 |
|---|---|---|
| 各服務、`kunlun-cli`、`kunlun-secret` | Linux（以 systemd 部署）；開發時可用 Windows | |
| 交易終端 | Windows、macOS | Linux 桌面 |
| 經理人 App | Windows | macOS、Linux 桌面 |

## App 提供哪些語言？ {#languages}

英文與簡體中文；交易 App 預設為英文，由 **Settings** 切換。App 內嵌的是其中文字型的 GB2312 子集，所以無法顯示繁體中文。本網站、README、免責聲明與快速入門指南也有繁體中文版。

## App 會把我的資料傳到別處嗎？ {#privacy}

App 只連線到 `connection.env` 中指定的閘道；交易 App 也向同一個閘道檢查更新。設定、日誌與快取都保存在可執行檔旁邊。如果你勾選 **Remember account and password**，密碼會以純文字儲存在可執行檔旁邊的 `.env` 中。本網站不載入任何第三方指令碼、字型或分析工具，也不設定 cookie；GitHub Pages 本身會保留存取記錄。

## 我可以用它交易別人的資金嗎？ {#other-peoples-money}

不可以。昆侖不得用於管理屬於他人的資金，或經營受監管的業務，例如經紀、資產管理、交易場所，或行情資料的轉發。任何人若把它改造為實盤交易，須自行負責法律與資料提供者所要求的執照與許可。

## 這個專案要花多少錢，授權條款是什麼？ {#license}

昆侖免費且開源，依{{ link(to="about/license", text="MIT 授權條款") }}提供。它只有一位維護者，以盡力而為的方式投入，不承諾回應時間。

## 我該如何回報錯誤或安全問題？ {#reporting}

錯誤與問題請在 GitHub 上開 issue。漏洞請透過 GitHub 的私密漏洞回報管道私下回報，切勿放在公開 issue 中；請見{{ link(to="about/security", text="安全性") }}與{{ link(to="about/contributing", text="貢獻") }}。
