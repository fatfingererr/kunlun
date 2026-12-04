+++
title = "参与贡献"
description = "如何为昆仑做贡献：构建与测试、提交与签署规则、AI 辅助的贡献，以及译文如何维护。"

[extra]
translation_of = "site/content/about/contributing.md"
source_sha = "326604d83907"
+++

欢迎提交缺陷报告、问题、文档修正与代码。昆仑只有一位维护者，以尽力而为的方式工作，不承诺响应时间；清晰、小而经过测试的贡献最容易被接受。本页是摘要；完整规则见 [`CONTRIBUTING.md`](https://github.com/fatfingererr/kunlun/blob/master/CONTRIBUTING.md)。

## 开始之前

- **小修正**（一个错别字、一个失效链接、一个带测试的明显缺陷）：直接开 pull request。
- **较大的改动**（新功能、协议或配置变更、新依赖、跨 crate 的重构）：先开一个 issue，说明做什么以及为什么。
- 所有参与者都遵守[行为准则](https://github.com/fatfingererr/kunlun/blob/master/CODE_OF_CONDUCT.md)。安全问题请走{{ link(to="about/security", text="私密报告") }}，切勿开公开 issue。

## 构建与测试

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

在 Windows 上，请在 PowerShell 或 cmd 中运行 cargo，不要在 Git Bash 中运行。没有任何测试会访问互联网。`scripts/ci/` 中的仓库检查（链接、译文标头、与机器相关的字符串）在 CI 中运行，也可在仓库根目录运行。{{ link(to="getting-started", text="快速入门") }}会在本地运行整个系统；{{ link(to="reference/development", text="开发指南", en=true) }}（英文）深入介绍构建与测试。

## 提交与签署

提交遵循 Conventional Commits（`type(scope): subject`）。Pull request 的每个提交都带有一行 `Signed-off-by:`（`git commit -s`），以此你认可 [Developer Certificate of Origin 1.1](https://developercertificate.org/)。贡献依 MIT 许可证授权；没有单独的贡献者协议。

## AI 辅助的贡献

你可以使用 AI 工具。你要对所提交的内容负责：你已阅读它、理解它并能维护它；它可以依 MIT 许可证提交；它附有测试并通过检查。欢迎在 `Co-Authored-By:` 尾注中写明所用的工具。

## 文档与译文

英文是每份文档的原文。部分文档在旁边附有简体中文（`.zh-CN.md`）与繁体中文（`.zh-TW.md`）译文；两者不一致时，以英文为准。译文会在标头中记录它所对应的英文文本，并有一项检查列出已落后的译文。App 与 SDK 的界面文字只有英文与简体中文；README、免责声明、快速入门指南与本站也有繁体中文版。所有译文都由维护者维护；不接受其他语言的译文，也不接受新增或修改译文的 pull request。

## 报告缺陷

开一个 issue，写明版本（`kunlun-cli --version`，或 App 的**关于**）、平台、涉及的服务、你做了什么、你期望什么以及实际发生了什么，并附上相关的日志行与配置片段。发布之前，请删除密码、密码哈希、密钥以及你不想公开的地址。
