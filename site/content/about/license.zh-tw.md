+++
title = "授權與聲明"
description = "昆侖採用 MIT 授權；第三方資產、錄製測試資料的性質，以及它與任何交易所、資料提供者或機構均無關聯的聲明。"

[extra]
translation_of = "site/content/about/license.md"
source_sha = "6c58bd32d981"
+++

## MIT 授權條款

昆侖（Kunlun）依 [MIT 授權條款](https://github.com/fatfingererr/kunlun/blob/master/LICENSE)授權，Copyright (c) 2026 Ruei-Ci Wang (Ricky Wang) and kunlun contributors。授權條款授予它所授予的權限，不多於此；{{ link(to="about/disclaimer", text="免責聲明") }}載明關於模擬、投資建議與受監管活動的使用條款。

## 第三方資產

[`NOTICE`](https://github.com/fatfingererr/kunlun/blob/master/NOTICE) 列出儲存庫中不屬於本專案自身的內容：

- 交易 App 的**字型**：Noto Sans SC 的 GB2312 子集與 Noto Sans Mono 的 ASCII 子集，依 SIL Open Font License 1.1。
- 經理人 App 的**程式碼**：衍生自 shadcn-admin 並複製自 shadcn/ui，兩者皆為 MIT 授權。
- **相依套件：** 昆侖所依賴的 Rust crate 與 npm 套件不屬於儲存庫；各自依其授權使用，發佈套件附有完整的授權條款全文（`licenses/THIRD_PARTY_LICENSES.html`）。
- 兩個 App 的**圖示**與專案標誌，是本專案的原創作品，依 MIT 授權條款提供。

## 錄製的測試資料

儲存庫中含有少數在中國證券交易所上市的證券的錄製 5 分鐘 K 線、商品清單與交易日曆節錄。它們只用來測試解析器，以及讓系統在沒有網路連線時執行。它們不是資料產品，不會持續更新，也不得作為其他用途的依據；這些資料仍受其發佈者的權利與條款約束。

## 名稱與關聯

昆侖是獨立的開源專案。它與任何證券交易所、行情資料提供者、券商或其他金融機構，以及任何名稱相同或相近的組織（包括昆侖銀行〔Bank of Kunlun〕），均無關聯，也未獲其認可或贊助。交易所、資料提供者與商品的名稱僅用於說明相容性、資料格式或測試資料；所有商標屬於各自的擁有者。
