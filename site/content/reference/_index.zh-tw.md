+++
title = "參考文件"
description = "深入的參考文件：設定、部署、開發、錯誤碼、協定、各 SDK 與安裝指南，皆為英文。"
template = "docs_index.html"

[extra]
kind = "reference"
translation_of = "site/content/reference/_index.md"
source_sha = "bea225c50745"

[[extra.docs]]
name = "architecture"
title = "Architecture reference"
summary = "服務與職責、部署拓撲、K1 至 K31 的連線矩陣、委託與其回報的生命週期、部位與損益、行情、經理人功能、風控、任務、每日商品檔，以及可靠性設計。"

[[extra.docs]]
name = "configuration"
title = "Configuration"
summary = "各服務、clients.toml 與 instruments.toml 的每個設定區段與設定鍵，以及兩個 App 的 connection.env 與 .env。"

[[extra.docs]]
name = "deployment"
title = "Deployment"
summary = "部署模型、連接埠與防火牆規則、啟動順序、時間同步、TLS、持久化資料、監控，以及各項功能的上線。"

[[extra.docs]]
name = "development"
title = "Development"
summary = "建置與測試、在本機執行全部、命令列工具與 SDK 範例。"

[[extra.docs]]
name = "error-codes"
title = "Error codes"
summary = "用戶端協定的拒絕碼與錯誤目錄。"

[[extra.docs]]
name = "glossary-raw"
title = "Glossary (source)"
summary = "儲存庫中的原始詞彙表，含中文介面所使用的詞彙。"

[[extra.docs]]
name = "protocols/client-v1"
title = "Client protocol v1"
summary = "用戶端訊框 v1：登入、訊息、行情、K 線與商品檔分頁、目標、風控計畫、任務與經理人協定。"

[[extra.docs]]
name = "protocols/update-v1"
title = "Update protocol v1"
summary = "交易 App 的更新協定：發佈版本、資訊清單與其簽章，以及檔案下載。"

[[extra.docs]]
name = "protocols/fix-dialect"
title = "FIX dialect"
summary = "昆侖的 FIX 4.4 成交回報方言。"

[[extra.docs]]
name = "protocols/internal"
title = "Internal protocols"
summary = "服務之間的協定：K2、K4 至 K19、K22 至 K28、K30 與 K31。"

[[extra.docs]]
name = "protocols/system"
title = "kunlun-system protocol"
summary = "kunlun-system 的號段、控制、每日目錄、啟動器、緊急通道與管理介面。"

[[extra.docs]]
name = "sdk-client"
title = "Client SDK"
summary = "交易用戶端協定的 Rust SDK kunlun-client。"

[[extra.docs]]
name = "sdk-manager"
title = "Manager SDK"
summary = "經理人協定的 Rust SDK kunlun-manager-client。"

[[extra.docs]]
name = "deploy"
title = "Installing on three machines"
summary = "以 systemd 在三台機器上逐步安裝各服務，以及 MySQL 測試伺服器。"

[[extra.docs]]
name = "configs"
title = "Configuration files"
summary = "儲存庫的設定檔及其查找規則。"
+++

這些文件是深入的參考文件。它們只有英文版，與儲存庫中保存的是同一批；每個標題下的摘要說明其涵蓋的內容。請開啟英文頁面閱讀全文。
