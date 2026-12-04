+++
title = "安全性"
description = "如何私下回報昆侖的漏洞、哪些在範圍內，以及威脅模型的簡述。"

[extra]
translation_of = "site/content/about/security.md"
source_sha = "d2c4144624e1"
+++

本頁是摘要。完整的政策是儲存庫中的 [`SECURITY.md`](https://github.com/fatfingererr/kunlun/blob/master/SECURITY.md)。

## 私下回報漏洞 {#reporting}

回報漏洞**只能透過 GitHub 的私密漏洞回報**：在儲存庫的 **Security** 頁籤選擇 **Report a vulnerability**，或開啟[私密回報表單](https://github.com/fatfingererr/kunlun/security/advisories/new)。請勿為此開啟公開的 issue、Pull Request 或討論，也不要對不是你自己執行的系統進行測試。

請附上受影響的元件與版本或 commit、涉及的設定（已移除密碼）、重現步驟與攻擊者可獲得的好處，若有概念驗證或修正建議也請一併附上。回報以盡力而為的方式回覆，不承諾回應時間。經確認的漏洞會先私下修復，再與修復它的發佈版本一起公開為 GitHub 安全公告，並註明回報者，除非回報者不願具名。

## 受支援的版本

安全修復會做在 `master` 與下一個發佈版本中。只支援最新的發佈版本與 `master`。昆侖目前是 0.x 版，只有一位維護者，以盡力而為的方式投入。

## 範圍

在範圍內：閘道與用戶端協定、登入（交易與經理人）、dispatch 的工作階段處理、kunlun-system 的經理人介面、用戶端與經理人 SDK、交易 App 與經理人 App、交易 App 的線上更新（其簽章與安裝）、`kunlun-secret`，以及預設的設定範本。

不在範圍內：模擬成交、價格或損益的正確性（這些是錯誤，不是漏洞；昆侖是模擬器）、需要存取威脅模型所假設為可信的內部網路才能進行的攻擊、使用開發選項的部署，以及部署所設定的第三方資料來源。

## 威脅模型簡述 {#threat-model}

- **只有閘道面向網際網路**，使用 TLS，伺服器憑證由用戶端所信任的私有 CA 簽發。它限制每個來源位址的連線數，並在重複失敗後封鎖該位址。
- **內部連結假設處於可信的私有網路。** 每個內部監聽器只接受它所設定的來源位址，而各主機的防火牆只允許預期的對端。
- **管理用 HTTP 介面只開在本機回送位址**，不含驗證；切勿把它們綁定到其他位址。
- **經理人登入**使用 argon2id 密碼雜湊，並在重複失敗後只鎖定使用者名稱與來源位址的組合；**交易登入**只會延遲，絕不鎖定，所以沒有人能從其他位址把帳戶鎖住。
- **密碼與金鑰**絕不屬於儲存庫：主機設定與密碼放在以 `kunlun-secret` 建立、被 git 忽略的 `.env` 中。
- **交易 App 的更新**只有在資訊清單帶有 App 內建兩把公開金鑰之一的有效 minisign 簽章時才會安裝。

## 不得用於正式環境的開發選項

`dev-stub` 驗證器、`kunlun-cli --insecure-dev`、沒有 TLS 或使用開發憑證的閘道、`configs/dev/clients.toml` 中公開的範例帳戶，以及委託故障注入，都只供本機開發使用。

## 相關

- {{ link(to="about/disclaimer", text="免責聲明") }}
- {{ link(to="about/contributing", text="貢獻") }}
