<!--
English and Simplified Chinese side by side; answer in either language.
中英并列，可用任一语言填写。
-->

## Summary / 摘要

<!--
What changes and why; link the issue (Fixes #123). Mention changes to protocols, configuration keys, storage or
interface texts explicitly.
改了什么、为什么；关联 issue（Fixes #123）。协议、配置键、存储或界面文字的改动请明确写出。
-->

## Testing / 测试

<!--
The commands you ran and their results; manual checks of the Apps.
运行过的命令及结果；App 的手动检查。
-->

## Checklist / 检查清单

- [ ] Every commit is signed off (`git commit -s`) under the Developer Certificate of Origin 1.1, with the author's name and email. / 每个提交都依开发者原创证明（DCO）1.1 签署（`git commit -s`），署名与作者的姓名和邮箱一致。
- [ ] Commit messages follow Conventional Commits (`type(scope): subject`). / 提交说明遵循 Conventional Commits（`type(scope): subject`）。
- [ ] `cargo fmt --all --check` and `cargo clippy --workspace --all-targets -- -D warnings` pass. / `cargo fmt --all --check` 与 `cargo clippy --workspace --all-targets -- -D warnings` 通过。
- [ ] The tests of the changed crates pass (`cargo test -p <crate>`); for the manager App's web interface also `pnpm lint` and `pnpm test`. / 改动涉及的 crate 测试通过（`cargo test -p <crate>`）；经理人 App 的网页界面另需 `pnpm lint` 与 `pnpm test`。
- [ ] Changed behaviour has tests. / 改动的行为有对应的测试。
- [ ] The documentation is updated; the `*.zh-CN.md` translation of a changed English document is updated too, or the pull request says it is behind. / 文档已更新；改动的英文文档对应的 `*.zh-CN.md` 译本也已更新，或已在拉取请求中说明译本落后。
- [ ] If the README highlights, the quick start or the downloads change, the matching pages of the documentation site (`site/`) and the `zh-CN` and `zh-TW` translations are updated too. / 若 README 的重点功能、快速开始或下载内容有变，文档网站（`site/`）的对应页面与 `zh-CN`、`zh-TW` 译本也已同步更新。
- [ ] No passwords, keys, host addresses or personal paths are included. / 不包含密码、密钥、主机地址或个人路径。
- [ ] If AI tools helped, I have reviewed and tested the result and take responsibility for it. / 若使用了 AI 工具，我已审阅并测试其结果，并为其负责。
