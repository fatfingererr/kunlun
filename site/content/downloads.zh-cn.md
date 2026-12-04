+++
title = "下载与校验"
description = "交易终端与经理人 App 在 Windows、macOS 与 Linux 上的便携发布包，以及如何校验它们。"

[extra]
translation_of = "site/content/downloads.md"
source_sha = "878b6a540407"
+++

昆仑的每个版本都发布在 [GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest) 上，附有两个 App 的便携发布包，支持 Windows（x86_64）、macOS（通用版，Intel 与 Apple 芯片）和 Linux（x86_64，glibc 2.35 或更新）。每个发布包都是一个压缩包：把它解压到一个你有写入权限的文件夹，再从那里启动程序。本站不写明任何版本号；下面的链接始终指向最新发布。

<p class="actions"><a class="button primary" href="https://github.com/fatfingererr/kunlun/releases/latest" rel="noopener noreferrer">GitHub 上的最新发布</a></p>

## 该选哪个文件

把 `<version>` 替换为发布的版本号。

| | Windows x64 | macOS（Intel 与 Apple 芯片） | Linux x86_64 |
|---|---|---|---|
| 交易 App | `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz`（实验性） |
| 经理人 App | `kunlun-manager-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-manager-app-<version>-universal-apple-darwin.tar.gz`（实验性） | `kunlun-manager-app-<version>-x86_64-unknown-linux-gnu.tar.gz`（实验性） |
| 经理人 App 安装程序 | `kunlun-manager-app_<version>_x64-setup.exe` | | |

交易 App 的压缩包中还包含命令行工具 `kunlun-cli`。`SHA256SUMS` 列出上面的每个文件，`SHA256SUMS.minisig` 是它的签名。

## 校验下载的文件

1. 对照 `SHA256SUMS` 检查文件的 SHA-256（把两者下载到同一个文件夹）。
   - Windows（PowerShell）：`(Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()`，然后与 `SHA256SUMS` 中 `<file>` 那一行比对。
   - macOS：`grep " <file>$" SHA256SUMS | shasum -a 256 --check`
   - Linux：`grep " <file>$" SHA256SUMS | sha256sum --check`
2. 用 [minisign](https://jedisct1.github.io/minisign/) 检查维护者对 `SHA256SUMS` 的签名。公钥是仓库中的 [`update.pub`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-trading-app/update-keys/update.pub)；请从仓库获取，不要从下载页面获取。

   ```
   minisign -Vm SHA256SUMS -p update.pub
   ```

3. 检查文件是在哪里构建的（这需要 [GitHub CLI](https://cli.github.com/)）：

   ```
   gh attestation verify <file> -R fatfingererr/kunlun
   ```

{{ figure(id="R01", alt="下载发布包与 SHA256SUMS 并比对校验和", caption="下载并校验发布包。") }}

## 发布包没有代码签名

这些程序没有 Authenticode 签名，也没有 Apple Developer ID。上面的检查是确认文件就是发布版本所发布的那个文件的方法。

- **Windows：** SmartScreen 可能提示“Windows 已保护你的电脑”。选择“更多信息”，再选择“仍要运行”。
- **macOS：** Gatekeeper 可能拒绝第一次启动。请移除已解压文件夹的隔离标记，然后再次启动程序：`xattr -dr com.apple.quarantine <folder>`

## 连接设置

发布包中不含任何连接设置。请向你要使用的网关的运营者索取连接包（`connection.env` 与 `certs/ca.pem`），并按{{ link(to="getting-started", text="快速入门", anchor="使用发布安装包") }}的说明把两者放在程序旁边。运营者还会给你账户与第一个密码。请计算 `certs/ca.pem` 的 SHA-256，并通过与传送连接包不同的渠道向运营者确认。

## 支持程度

| | Windows | macOS | Linux 桌面 |
|---|---|---|---|
| 交易 App | 支持 | 支持 | 实验性 |
| 经理人 App | 支持 | 实验性 | 实验性 |

Linux 发布包在 Ubuntu 22.04（glibc 2.35、WebKitGTK 4.1）上构建，要求发行版不低于此版本。服务器与 `kunlun-cli` 在 Linux 上运行（用 systemd 部署），开发时也可在 Windows 上运行。

## 免责声明

昆仑是一个模拟系统。使用前请阅读{{ link(to="about/disclaimer", text="免责声明") }}。
