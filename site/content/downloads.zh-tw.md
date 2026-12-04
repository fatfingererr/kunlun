+++
title = "下載與驗證"
description = "交易終端與經理人 App 在 Windows、macOS 與 Linux 上的可攜式套件，以及驗證方法。"

[extra]
translation_of = "site/content/downloads.md"
source_sha = "878b6a540407"
+++

昆侖（Kunlun）的每個版本都發佈在 [GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest)，附有兩個 App 在 Windows（x86_64）、macOS（通用版，支援 Intel 與 Apple 晶片）與 Linux（x86_64，glibc 2.35 或更新）上的可攜式套件。每個套件都是一個壓縮檔：解壓縮到你可以寫入的資料夾，再從該處啟動程式。本網站不寫明任何版本；下方的連結永遠指向最新的發佈版本。

<p class="actions"><a class="button primary" href="https://github.com/fatfingererr/kunlun/releases/latest" rel="noopener noreferrer">GitHub 上的最新發佈版本</a></p>

## 該選哪個檔案

請把 `<version>` 換成發佈版本的版本號。

| | Windows x64 | macOS（Intel 與 Apple 晶片） | Linux x86_64 |
|---|---|---|---|
| 交易 App | `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz`（實驗性） |
| 經理人 App | `kunlun-manager-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-manager-app-<version>-universal-apple-darwin.tar.gz`（實驗性） | `kunlun-manager-app-<version>-x86_64-unknown-linux-gnu.tar.gz`（實驗性） |
| 經理人 App 安裝程式 | `kunlun-manager-app_<version>_x64-setup.exe` | | |

交易 App 的壓縮檔中也包含 `kunlun-cli` 命令列工具。`SHA256SUMS` 列出上面的每個檔案，`SHA256SUMS.minisig` 是它的簽章。

## 驗證下載的檔案

1. 以 `SHA256SUMS` 核對檔案的 SHA-256（把兩者下載到同一個資料夾）。
   - Windows（PowerShell）：`(Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()`，然後與 `SHA256SUMS` 中 `<file>` 那一行比對。
   - macOS：`grep " <file>$" SHA256SUMS | shasum -a 256 --check`
   - Linux：`grep " <file>$" SHA256SUMS | sha256sum --check`
2. 以 [minisign](https://jedisct1.github.io/minisign/) 檢查維護者對 `SHA256SUMS` 的簽章。公開金鑰是儲存庫中的 [`update.pub`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-trading-app/update-keys/update.pub)；請從儲存庫取得，不要從下載頁面取得。

   ```
   minisign -Vm SHA256SUMS -p update.pub
   ```

3. 檢查檔案是在哪裡建置的（這需要 [GitHub CLI](https://cli.github.com/)）：

   ```
   gh attestation verify <file> -R fatfingererr/kunlun
   ```

{{ figure(id="R01", alt="下載套件與 SHA256SUMS 並比對檢查碼", caption="下載並驗證套件。") }}

## 套件未經程式碼簽署

程式沒有 Authenticode 簽章，也沒有 Apple Developer ID。要確認某個檔案就是發佈版本所發佈的那一個，靠的是上面的檢查。

- **Windows：** SmartScreen 可能顯示「Windows 已保護您的電腦」。選擇「其他資訊」，再選「仍要執行」。
- **macOS：** Gatekeeper 可能拒絕第一次啟動。請移除解壓縮後資料夾的隔離標記，再重新啟動程式：`xattr -dr com.apple.quarantine <folder>`

## 連線設定

套件中不含任何連線設定。請向你要使用的閘道的營運者索取連線包（`connection.env` 與 `certs/ca.pem`），並把兩者放在程式旁邊，做法見{{ link(to="getting-started", text="快速入門", anchor="使用發佈套件") }}。營運者也會給你帳戶與第一組密碼。請計算 `certs/ca.pem` 的 SHA-256，並透過與傳送連線包不同的管道，向營運者確認。

## 支援程度

| | Windows | macOS | Linux 桌面 |
|---|---|---|---|
| 交易 App | 支援 | 支援 | 實驗性 |
| 經理人 App | 支援 | 實驗性 | 實驗性 |

Linux 套件建置於 Ubuntu 22.04（glibc 2.35、WebKitGTK 4.1），需要至少同樣新的發行版。各個伺服器與 `kunlun-cli` 可在 Linux 上執行（以 systemd 部署），開發時也可在 Windows 上執行。

## 免責聲明

昆侖是模擬系統。使用前請先閱讀{{ link(to="about/disclaimer", text="免責聲明") }}。
