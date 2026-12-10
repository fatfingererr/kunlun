**English** | [简体中文](CONTRIBUTING.zh-CN.md)

# Contributing to Kunlun

Thank you for your interest in Kunlun. Bug reports, questions, documentation fixes and code are all welcome. Kunlun
has a single maintainer who works on it on a best-effort basis, with no commitment to response times
([README, Project status](README.md#-project-status)); clear, small and tested contributions are the easiest to accept.

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md). Security problems are reported privately, as
[SECURITY.md](SECURITY.md) describes, never in a public issue.

## Before you start

- **Small fixes** (a typo, a broken link, an obvious bug with its test): open a pull request directly.
- **Larger changes** (a new feature, a protocol or configuration change, a new dependency, a refactoring across
  crates): open an issue first and describe what you want to change and why. Agreeing on the approach before the work
  saves both sides time.
- Kunlun is at 0.x: protocols, configuration keys and storage formats may still change, but every such change needs a
  reason, an entry in [CHANGELOG.md](CHANGELOG.md) and updated documentation.

## Building and testing

[docs/getting-started.md](docs/getting-started.md) lists the prerequisites and runs the whole system locally;
[docs/development.md](docs/development.md) covers building and testing in depth.

```bash
cargo build --workspace                                  # every crate of the workspace
cargo test --workspace                                   # unit, integration, end-to-end and documentation tests
cargo clippy --workspace --all-targets -- -D warnings    # no warnings
cargo deny check licenses bans sources                   # the dependency policy of deny.toml
```

- **On Windows, run cargo in PowerShell or cmd, not in Git Bash.** Git Bash's `/usr/bin/link` shadows the MSVC linker
  and breaks linking. On machines with little memory, pass `-j 4`.
- No test reaches the Internet: market-data sources are tested with recorded answers and loopback stubs. Keep it that
  way; a new test that needs the network will not be accepted.
- CI also runs the repository checks of `scripts/ci/` (Python 3, standard library only); run them from the repository
  root before you push: `check_links.py` (relative links and anchors of the Markdown files), `check_translations.py`
  (the translation headers and the Traditional Chinese wording, see below) and `check_forbidden.py` (user paths,
  private network addresses, VPN host names and similar machine-specific strings). The checks have unit tests:
  `python3 -m unittest discover -s scripts/ci/tests`.
- The end-to-end tests (`cargo test -p kunlun-e2e`) build and start the real service binaries; the first run takes a
  while.
- The manager App has a workspace of its own:

  ```bash
  cd apps/kunlun-manager-app
  pnpm install
  pnpm lint && pnpm format:check && pnpm test && pnpm build
  cd src-tauri && cargo test
  ```

### MySQL tests

The tests that need a MySQL 8.4 server are `#[ignore]` by default. Start a disposable server with Docker; the
official image creates a self-signed certificate, so TLS (`ssl-mode=required`) works:

```bash
docker run -d --name kunlun-mysql-test -p 127.0.0.1:3306:3306 \
  -e MYSQL_ROOT_PASSWORD=test-root-pass -e MYSQL_DATABASE=kunlun_test mysql:8.4
```

When the container reports itself ready (`docker logs kunlun-mysql-test`), set the URLs in the shell only, never in a
file, and run the tests:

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

The tests empty and recreate their tables; never point them at a database you want to keep. Remove the container
with `docker rm -f kunlun-mysql-test`. [deploy/mysql/](deploy/mysql/README.md) sets up a longer-lived test server with
separate accounts. Changes to the storage code (kunlun-data, kunlun-quote, `libs/kunlun-db`) must pass these tests:
some MySQL behaviour, such as column types read through sqlx's `Any` driver, shows only there.

## Code style

- **Rust** is formatted with rustfmt and the repository's `rustfmt.toml` (`max_width = 120`): run `cargo fmt --all`
  before you commit, also in `apps/kunlun-manager-app/src-tauri`. The manager App's TypeScript is formatted with
  prettier (`pnpm format`) and checked with eslint (`pnpm lint`).
- Follow the code around you: error handling, naming, the size of functions, tests next to the code they test.
- **Comments, rustdoc and documentation are in English** and describe what the code does and why it is built that
  way. They do not narrate the history of a change (what it was before, when it changed, which issue asked for it);
  that belongs in the commit message and the pull request.
- **Scripts** under `scripts/` exist in two versions, bash (`.sh`) and PowerShell (`.ps1`), that behave the same: a
  change to one is made to the other in the same pull request. PowerShell scripts are saved as UTF-8 with a byte order
  mark and CRLF line endings (`.gitattributes`); every other text file is UTF-8 with LF line endings.
- A new dependency needs a reason and a license that `deny.toml` allows.

## Commit messages

Commits follow [Conventional Commits](https://www.conventionalcommits.org/): `type(scope): subject`.

- **Types**: `feat`, `fix`, `docs`, `test`, `refactor`, `perf`, `build`, `ci`, `chore`, `style`, and `release` for
  version commits. A breaking change adds `!` after the scope and a `BREAKING CHANGE:` footer.
- **Scopes** name the part of the repository: a service (`gateway`, `dispatch`, `account`, `order`, `reply`, `system`,
  `data`, `position`, `quote`), a library (`common`, `risk`, `sim-core`, `db`), a tool or App (`cli`, `secret`,
  `trading-app`, `manager-app`, `chan`), `sdk`, `e2e`, `configs`, `scripts`, `docs`, `deps`.
- **Subject**: imperative, lower case, no final period, at most about 72 characters; for example
  `fix(quote): keep the breaker open after a 429 answer`. The body explains why the change is needed.

## Developer Certificate of Origin

Every commit of a pull request must be signed off: it carries a `Signed-off-by:` line with your name and the email
address of the commit's author. With it you certify the [Developer Certificate of Origin 1.1](https://developercertificate.org/):
you wrote the change, or otherwise have the right to submit it under the project's MIT license.

```bash
git commit -s -m "fix(cli): print the reject code of a refused query"
git commit --amend -s --no-edit          # add a missing sign-off to the last commit
git rebase --signoff master              # add it to every commit of the branch
```

A check on every pull request verifies that each commit has a sign-off matching its author. Contributions are
licensed under the MIT License, like the rest of the repository; there is no separate contributor agreement.

## AI-assisted contributions

You may use AI tools to write code, tests or documentation. The rules are the same as for any contribution:

- You are responsible for what you submit: you have read it, understand it, and can explain and maintain it.
- You make sure it may be submitted under the MIT License: never paste code under an incompatible license, or code
  whose origin you cannot tell.
- It comes with tests and passes the checks above; generated tests must test something real.
- The DCO sign-off applies as usual. Naming the tool in a `Co-Authored-By:` trailer is welcome.

## Pull requests

- One topic per pull request; keep unrelated changes, reformatting and renames out of it.
- Add or update tests for every behaviour you change, and update the documentation that describes it (`docs/`, the
  READMEs, the configuration templates' comments).
- Describe what changed, why, and how you tested it; mention changes to protocols, configuration keys, storage or
  interface texts explicitly.
- Keep the branch up to date with `master` by rebasing; the maintainer merges with squash or rebase.

## Documentation and translations

- **English is the original of every document.** Some documents have translations next to them, named with the
  suffix `.zh-CN.md` for Simplified Chinese (简体中文) or `.zh-TW.md` for Traditional Chinese (繁體中文), for example
  `README.zh-CN.md` and `README.zh-TW.md`; where a translation and the English text differ, the English text applies.
  `README`, `DISCLAIMER` and `docs/getting-started` have both translations; most other documents have a Simplified
  Chinese one only, and the deep references (configuration, protocols, architecture) are in English only. The
  documentation site, whose source is in `site/`, is published in English, Simplified Chinese and Traditional Chinese.
- Every version of a document starts with a **language bar** that lists all the versions that exist, in the order
  English, 简体中文, 繁體中文. The entry of the document itself is bold and not a link; the others link to the files
  next to it. The English document starts with the bar, for example

  ```markdown
  **English** | [简体中文](README.zh-CN.md) | [繁體中文](README.zh-TW.md)
  ```

  A document with a Simplified Chinese translation only has a bar with two entries, for example
  `**English** | [简体中文](release-github.zh-CN.md)`. A translation starts with two lines, a header and the bar (here
  of `README.zh-TW.md`):

  ```markdown
  <!-- translation-of: <path of the English file from the repository root> sha256:<first 12 hex digits> -->
  [English](README.md) | [简体中文](README.zh-CN.md) | **繁體中文**
  ```

  The hash is the SHA-256 of the English file with its CRLF line endings replaced by LF, shortened to its first 12
  hexadecimal digits. It records which English text the translation follows, and it is always the hash of the English
  original, also in the Traditional Chinese translation:

  ```bash
  sed 's/\r$//' README.md | sha256sum | cut -c1-12
  ```

  ```powershell
  $text = [IO.File]::ReadAllText((Resolve-Path README.md)).Replace("`r`n", "`n")
  $sha = [Security.Cryptography.SHA256]::Create().ComputeHash([Text.Encoding]::UTF8.GetBytes($text))
  (-join ($sha | ForEach-Object { $_.ToString('x2') })).Substring(0, 12)
  ```

- `python scripts/ci/check_translations.py` checks the headers and the language bars, and lists the translations whose
  English file changed since; with `--fix` it writes the current hashes into their headers. Run `--fix` only once the
  translations follow the English text.
- **When you change an English document that has translations**, either update them in the same pull request and set
  their hashes to the new English file, or leave the translations and their hashes as they are and say in the pull
  request that they still have to follow.
- **Simplified Chinese uses mainland terminology** and the product terms of the [glossary](docs/glossary.md#chinese-terms)
  (社群, 基金, 银行, 委托, 持仓, 商品档, …). The interface texts are in `apps/kunlun-trading-app/src/i18n.rs`,
  `sdk/client/rust/src/i18n.rs` and `apps/kunlun-manager-app/src/i18n/`; their tests refuse Traditional characters and
  a shared list of avoided words. The trading App's Chinese texts must stay within GB2312, the character set of its
  embedded font.
- **Traditional Chinese** is written from the English original, not converted from the Simplified text, and uses the
  Traditional terms of the glossary's 繁體中文 column (the project is 昆侖, the Apps are 昆侖交易終端 and 昆侖經理人,
  a position is 部位). `check_translations.py` also checks the wording of every `.zh-TW.md` file, skipping fenced code
  blocks, inline code spans and the header comment: a character that exists only in Simplified script and the name
  崑崙 are errors; Simplified-only words such as 配置 or 地址 are warnings. A Simplified interface label that a
  Traditional text quotes goes in backticks.
- **The interface texts of the Apps and the SDKs stay in English and Simplified Chinese.** The trading App embeds a
  GB2312 subset of its Chinese font, so it cannot show Traditional Chinese or other CJK languages. The documents are
  different: `README`, `DISCLAIMER` and `docs/getting-started` also have Traditional Chinese versions, and so does the
  documentation site. The maintainer maintains all translations. Translations into other languages and pull requests
  that add or change translations are not accepted.

## Reporting bugs

Open an issue with the version (`kunlun-cli --version`, the App's **About**), the platform, the service involved, what
you did, what you expected and what happened, with the relevant log lines and configuration excerpts. Remove
passwords, password hashes, keys and addresses you do not want to publish before you post them.

## Notes for the maintainer

The `docs` branch holds the generated documentation site and the media that the READMEs and the site show, under
`assets/`. The branch is never deleted or renamed. Only `assets/` is edited by hand; everything else on the branch is
written from `site/` by the site workflow. The READMEs show new media at once; the site places them when it is built,
so after adding media run the site workflow on master (Actions, Site, Run workflow). The architecture diagram
of the site is drawn in every language by `python scripts/site/make_architecture.py <docs checkout>/assets`. No other branch may be named
`docs/...`: Git cannot hold a branch `docs` and a branch `docs/<name>` at the same time.
