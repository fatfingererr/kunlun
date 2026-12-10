<!-- translation-of: CONTRIBUTING.md sha256:6725f3f67442 -->
[English](CONTRIBUTING.md) | **简体中文**

# 参与贡献

感谢你对昆仑的关注。欢迎报告问题、提问、修正文档与贡献代码。昆仑由一位维护者以尽力而为的方式维护，不承诺响应时间（[README 的“项目状态”](README.zh-CN.md#-项目状态)）；清晰、小而有测试的贡献最容易被接受。

所有参与者都须遵守[行为准则](CODE_OF_CONDUCT.zh-CN.md)。安全问题请按 [SECURITY.zh-CN.md](SECURITY.zh-CN.md) 的说明私下报告，切勿开公开 issue。

## 开始之前

- **小的修正**（错别字、失效的链接、带测试的明显缺陷）：直接提交拉取请求（PR）。
- **较大的变更**（新功能、协议或配置的变更、新依赖、跨 crate 的重构）：请先开 issue，说明你想改什么以及原因。先就做法达成一致，可以节省双方的时间。
- 昆仑目前是 0.x 版本：协议、配置键与存储格式仍可能变化，但每一项这类变化都需要理由、在 [CHANGELOG.md](CHANGELOG.md) 中记一笔，并同步更新文档。

## 构建与测试

[docs/getting-started.zh-CN.md](docs/getting-started.zh-CN.md) 列出前置条件，并在本机运行整个系统；[docs/development.md](docs/development.md)（英文）详细说明构建与测试。

```bash
cargo build --workspace                                  # 构建 workspace 中的每个 crate
cargo test --workspace                                   # 单元、集成、端到端与文档测试
cargo clippy --workspace --all-targets -- -D warnings    # 不允许警告
cargo deny check licenses bans sources                   # deny.toml 规定的依赖策略
```

- **在 Windows 上，请在 PowerShell 或 cmd 中运行 cargo，不要在 Git Bash 中运行。** Git Bash 的 `/usr/bin/link` 会遮蔽 MSVC 链接器，导致链接失败。内存较小的机器请加上 `-j 4`。
- 所有测试都不访问互联网：行情来源用录制的响应与本机回环桩测试。请保持这一点；需要网络的新测试不会被接受。
- CI 还会运行 `scripts/ci/` 中的仓库检查（Python 3，只用标准库）；推送之前请在仓库根目录运行：`check_links.py`（Markdown 文件的相对链接与锚点）、`check_translations.py`（译本的文件头与繁体中文的用词，见下文）与 `check_forbidden.py`（用户路径、私有网络地址、VPN 主机名等与本机环境相关的字符串）。这些检查有单元测试：`python3 -m unittest discover -s scripts/ci/tests`。
- 端到端测试（`cargo test -p kunlun-e2e`）会构建并启动真实的服务程序，第一次运行需要一些时间。
- 经理人 App 有自己的 workspace：

  ```bash
  cd apps/kunlun-manager-app
  pnpm install
  pnpm lint && pnpm format:check && pnpm test && pnpm build
  cd src-tauri && cargo test
  ```

### MySQL 测试

需要 MySQL 8.4 服务器的测试默认标记为 `#[ignore]`。用 Docker 启动一台一次性的服务器；官方镜像会生成自签名证书，因此 TLS（`ssl-mode=required`）可以使用：

```bash
docker run -d --name kunlun-mysql-test -p 127.0.0.1:3306:3306 \
  -e MYSQL_ROOT_PASSWORD=test-root-pass -e MYSQL_DATABASE=kunlun_test mysql:8.4
```

容器就绪后（`docker logs kunlun-mysql-test`），只在当前 shell 中设置连接地址（切勿写进文件），然后运行测试：

```bash
export KUNLUN_TEST_MYSQL_URL='mysql://root:test-root-pass@127.0.0.1:3306/kunlun_test?ssl-mode=required'
export KUNLUN_QUOTE_TEST_MYSQL_URL="$KUNLUN_TEST_MYSQL_URL"
cargo test -p kunlun-data --test mysql -- --include-ignored
cargo test -p kunlun-data --test bars_query -- --include-ignored mysql
cargo test -p kunlun-data --test instruments_query -- --include-ignored mysql
cargo test -p kunlun-quote --test mysql -- --include-ignored mysql
```

```powershell
$env:KUNLUN_TEST_MYSQL_URL = 'mysql://root:test-root-pass@127.0.0.1:3306/kunlun_test?ssl-mode=required'
$env:KUNLUN_QUOTE_TEST_MYSQL_URL = $env:KUNLUN_TEST_MYSQL_URL
cargo test -p kunlun-data --test mysql -- --include-ignored
```

这些测试会清空并重建它们的表；切勿让它们连接你想保留的数据库。用 `docker rm -f kunlun-mysql-test` 删除容器。[deploy/mysql/](deploy/mysql/README.md) 可以搭建一台长期使用、各自分账户的测试服务器。修改存储相关代码（kunlun-data、kunlun-quote、`libs/kunlun-db`）时必须通过这些测试：MySQL 的某些行为（例如经 sqlx 的 `Any` 驱动读取的列类型）只有在这里才会出现。

## 代码风格

- **Rust** 用 rustfmt 与仓库中的 `rustfmt.toml`（`max_width = 120`）格式化：提交前运行 `cargo fmt --all`，在 `apps/kunlun-manager-app/src-tauri` 中也一样。经理人 App 的 TypeScript 用 prettier 格式化（`pnpm format`），并用 eslint 检查（`pnpm lint`）。
- 与周围的代码保持一致：错误处理、命名、函数的大小，以及测试放在被测代码旁边。
- **代码注释、rustdoc 与文档使用英文**，描述代码做什么以及为什么这样设计，不叙述变更的历史（以前是什么、何时改的、哪个 issue 要求的）；这些写在提交说明与拉取请求中。
- `scripts/` 下的**脚本**有 bash（`.sh`）与 PowerShell（`.ps1`）两个版本，行为相同：修改其中一个时，要在同一个拉取请求中同步修改另一个。PowerShell 脚本以带字节顺序标记（BOM）的 UTF-8 与 CRLF 换行保存（`.gitattributes`）；其他所有文本文件都是 UTF-8 与 LF 换行。
- 新增依赖需要说明理由，且其许可证须为 `deny.toml` 所允许。

## 提交说明

提交遵循 [Conventional Commits](https://www.conventionalcommits.org/)：`type(scope): subject`。

- **类型**：`feat`、`fix`、`docs`、`test`、`refactor`、`perf`、`build`、`ci`、`chore`、`style`，以及用于版本提交的 `release`。不兼容的变更在 scope 后加 `!`，并加上 `BREAKING CHANGE:` 脚注。
- **范围**（scope）指仓库的某个部分：服务（`gateway`、`dispatch`、`account`、`order`、`reply`、`system`、`data`、`position`、`quote`）、库（`common`、`risk`、`sim-core`、`db`）、工具或 App（`cli`、`secret`、`trading-app`、`manager-app`、`chan`）、`sdk`、`e2e`、`configs`、`scripts`、`docs`、`deps`。
- **主题**：英文祈使句、小写开头、结尾不加句号，长度约 72 个字符以内，例如 `fix(quote): keep the breaker open after a 429 answer`。正文说明为什么需要这项变更。

## 开发者原创证明（DCO）

拉取请求中的每个提交都必须签署：带一行 `Signed-off-by:`，写明你的名字与该提交作者的电子邮件地址。签署即表示你认可 [Developer Certificate of Origin 1.1](https://developercertificate.org/)：变更是你写的，或者你有权以本项目的 MIT 许可证提交它。

```bash
git commit -s -m "fix(cli): print the reject code of a refused query"
git commit --amend -s --no-edit          # 为最后一个提交补上签署
git rebase --signoff master              # 为分支上的每个提交补上签署
```

每个拉取请求都会检查每个提交是否带有与作者一致的签署。贡献与仓库的其他部分一样以 MIT 许可证授权，没有另外的贡献者协议。

## AI 辅助的贡献

你可以使用 AI 工具编写代码、测试或文档。规则与其他任何贡献相同：

- 你要对提交的内容负责：你读过、理解它，并能解释与维护它。
- 你要确保它可以以 MIT 许可证提交：切勿贴入许可证不兼容的代码，或无法确定来源的代码。
- 它要附带测试并通过上面的检查；生成的测试必须真正测试到东西。
- DCO 签署照常适用。欢迎在 `Co-Authored-By:` 尾注中注明所用的工具。

## 拉取请求

- 一个拉取请求只做一件事；不相关的修改、重新排版与改名请不要放进来。
- 每项行为变更都要新增或更新测试，并更新描述它的文档（`docs/`、各 README、配置模板中的注释）。
- 说明改了什么、为什么，以及你如何测试；涉及协议、配置键、存储或界面文字的变更请明确指出。
- 以变基（rebase）保持分支与 `master` 同步；维护者以 squash 或 rebase 方式合并。

## 文档与翻译

- **每份文档都以英文为原文。** 部分文档在旁边有译本，文件名用后缀 `.zh-CN.md`（简体中文）或 `.zh-TW.md`（繁體中文），例如 `README.zh-CN.md` 与 `README.zh-TW.md`；译本与英文不一致时，以英文为准。`README`、`DISCLAIMER` 与 `docs/getting-started` 两种译本都有；其他文档大多只有简体中文译本，深度参考文档（配置、协议、架构）只有英文。文档网站的源码在 `site/` 中，以英文、简体中文与繁體中文发布。
- 每个版本的文档都以一行**语言栏**开头，列出所有存在的版本，顺序为 English、简体中文、繁體中文。文档自己的那一项是粗体且不带链接，其余各项链接到旁边的文件。英文文档以语言栏开头，例如

  ```markdown
  **English** | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)
  ```

  只有简体中文译本的文档，语言栏只有两项：`**English** | [简体中文](release-github.zh-CN.md)`。译本以两行开头，先是文件头，再是语言栏（下面是 `README.zh-TW.md` 的例子）：

  ```markdown
  <!-- translation-of: <英文文件相对于仓库根目录的路径> sha256:<前 12 位十六进制数字> -->
  [English](README.md) | [简体中文](README.zh-CN.md) | **繁體中文**
  ```

  哈希值是英文文件把 CRLF 换行替换为 LF 之后的 SHA-256，取前 12 位十六进制数字，用来记录译本对应的是哪一版英文；它始终是英文原文的哈希，繁体中文译本也一样：

  ```bash
  sed 's/\r$//' README.md | sha256sum | cut -c1-12
  ```

  ```powershell
  $text = [IO.File]::ReadAllText((Resolve-Path README.md)).Replace("`r`n", "`n")
  $sha = [Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($text))
  (-join ($sha | ForEach-Object { $_.ToString('x2') })).Substring(0, 12)
  ```

- `python scripts/ci/check_translations.py` 会检查文件头与语言栏，并列出英文文件已改动的译本；加上 `--fix` 时把当前的哈希写入它们的文件头。请在译本已跟上英文内容之后再运行 `--fix`。
- **修改有译本的英文文档时**，二选一：在同一个拉取请求中更新译本，并把它们的哈希改为新英文文件的哈希；或者保留译本与哈希不变，并在拉取请求中说明译本有待跟进。
- **简体中文使用中国大陆通用词**，以及[术语表](docs/glossary.md#chinese-terms)中的产品用语（社群、基金、银行、委托、持仓、商品档……）。界面文字在 `apps/kunlun-trading-app/src/i18n.rs`、`sdk/client/rust/src/i18n.rs` 与 `apps/kunlun-manager-app/src/i18n/` 中；它们的测试会拒绝繁体字以及一份共用的避免用词列表。交易 App 的中文文字必须在 GB2312 字符集之内，这是它内置字体的字符集。
- **繁体中文**由英文原文翻译，而不是由简体文本转换而来，并使用术语表中“繁體中文”一列的繁体用语（项目名称是“昆侖”，两个 App 是“昆侖交易終端”与“昆侖經理人”，持仓写作“部位”）。`check_translations.py` 还会检查每个 `.zh-TW.md` 文件的用词，检查时跳过围栏代码块、行内代码与文件头注释：只存在于简体字形中的字符以及写成“崑崙”的名称是错误；“配置”“地址”这类只属于简体中文的词是警告。繁体文本引用的简体界面标签要放在反引号中。
- **App 与 SDK 的界面文字只有英文与简体中文。** 交易 App 只内置了中文字体的 GB2312 子集，无法显示繁体中文或其他中日韩语言。文档则不同：`README`、`DISCLAIMER` 与 `docs/getting-started` 另有繁体中文版本，文档网站也有。所有译本都由维护者维护。不接受其他语言的翻译，也不接受新增或修改译本的拉取请求。

## 报告问题

开 issue 时请写明版本（`kunlun-cli --version`、App 的 **关于**）、平台、涉及的服务、你做了什么、预期结果与实际结果，并附上相关的日志行与配置片段。发布前请删除密码、密码哈希、密钥以及你不想公开的地址。

## 维护者备忘

`docs` 分支存放生成的文档网站，以及 README 与网站所用的媒体文件（在 `assets/` 下）。这个分支永远不删除、不改名。只有 `assets/` 手工编辑；分支上的其他内容都由网站工作流从 `site/` 生成。README 会立即显示新的媒体文件；网站在构建时才放入媒体，所以加入媒体后要在 master 上手动运行网站工作流（Actions、Site、Run workflow）。网站的架构图由 `python scripts/site/make_architecture.py <docs 检出>/assets` 生成各语言版本。其他分支不能以 `docs/...` 命名：Git 不能同时存在 `docs` 分支和 `docs/<名称>` 分支。
