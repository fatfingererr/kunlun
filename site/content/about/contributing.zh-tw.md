+++
title = "貢獻"
description = "如何為昆侖貢獻：建置與測試、commit 與簽署規則、AI 輔助的貢獻，以及翻譯如何維護。"

[extra]
translation_of = "site/content/about/contributing.md"
source_sha = "326604d83907"
+++

歡迎提交錯誤回報、問題、文件修正與程式碼。昆侖（Kunlun）只有一位維護者，以盡力而為的方式投入，不承諾回應時間；清楚、細小且經過測試的貢獻最容易被接受。本頁是摘要；完整的規則在 [`CONTRIBUTING.md`](https://github.com/fatfingererr/kunlun/blob/master/CONTRIBUTING.md)。

## 開始之前

- **小修正**（錯字、失效連結、附有測試的明顯錯誤）：直接開 Pull Request。
- **較大的變更**（功能、協定或設定的變更、新增相依套件、跨 crate 的重構）：請先開 issue，說明做什麼與為什麼。
- 所有參與者都遵守[行為準則](https://github.com/fatfingererr/kunlun/blob/master/CODE_OF_CONDUCT.md)。安全問題請走{{ link(to="about/security", text="私密回報") }}，切勿放在公開 issue 中。

## 建置與測試

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

在 Windows 上，請在 PowerShell 或 cmd 中執行 cargo，不要用 Git Bash。沒有任何測試會連到網際網路。`scripts/ci/` 的儲存庫檢查（連結、翻譯檔頭、機器專屬字串）會在 CI 中、並從儲存庫根目錄執行。{{ link(to="getting-started", text="快速入門") }}會在本機執行整個系統；{{ link(to="reference/development", text="開發指南", en=true) }}（英文）深入說明建置與測試。

## Commit 與簽署

Commit 遵循 Conventional Commits（`type(scope): subject`）。Pull Request 的每個 commit 都帶有一行 `Signed-off-by:`（`git commit -s`），表示你保證符合 Developer Certificate of Origin 1.1。貢獻依 MIT 授權條款授權；沒有另外的貢獻者協議。

## AI 輔助的貢獻

你可以使用 AI 工具。你要為所提交的內容負責：你已讀過它、理解它並且能維護它；它可以依 MIT 授權條款提交；它附有測試並通過各項檢查。歡迎在 `Co-Authored-By:` trailer 中註明所用的工具。

## 文件與翻譯

英文是每一份文件的原文。部分文件旁邊有簡體中文（`.zh-CN.md`）與繁體中文（`.zh-TW.md`）譯本；兩者有出入時，以英文為準。譯本在檔頭記錄它依據的是哪一版英文，並有一項檢查列出落後的譯本。兩個 App 與各 SDK 的介面文字維持英文與簡體中文；README、免責聲明、快速入門指南與本網站另有繁體中文版。所有譯本都由維護者維護；不接受其他語言的翻譯，也不接受新增或修改翻譯的 Pull Request。

## 回報錯誤

請開 issue，並附上版本（`kunlun-cli --version`，或 App 的 **About**）、平台、涉及的服務、你做了什麼、你預期什麼與實際發生什麼，以及相關的日誌行與設定節錄。貼出前，請移除密碼、密碼雜湊、金鑰與你不想公開的位址。
