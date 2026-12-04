+++
title = "Contributing"
description = "How to contribute to Kunlun: build and test, commit and sign-off rules, AI-assisted contributions, and how translations are maintained."
+++

Bug reports, questions, documentation fixes and code are welcome. Kunlun has a single maintainer who works on it on a best-effort basis, with no commitment to response times; clear, small and tested contributions are the easiest to accept. This page is a summary; the rules in full are in [`CONTRIBUTING.md`](https://github.com/fatfingererr/kunlun/blob/master/CONTRIBUTING.md).

## Before you start

- **Small fixes** (a typo, a broken link, an obvious bug with its test): open a pull request directly.
- **Larger changes** (a feature, a protocol or configuration change, a new dependency, a refactoring across crates): open an issue first and describe what and why.
- Everyone taking part follows the [Code of Conduct](https://github.com/fatfingererr/kunlun/blob/master/CODE_OF_CONDUCT.md). Security problems go through {{ link(to="about/security", text="private reporting") }}, never a public issue.

## Build and test

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
```

On Windows, run cargo in PowerShell or cmd, not in Git Bash. No test reaches the Internet. The repository checks of `scripts/ci/` (links, translation headers, machine-specific strings) run in CI and from the repository root. {{ link(to="getting-started", text="Getting started") }} runs the whole system locally; the {{ link(to="reference/development", text="development guide", en=true) }} (English) covers building and testing in depth.

## Commits and sign-off

Commits follow Conventional Commits (`type(scope): subject`). Every commit of a pull request carries a `Signed-off-by:` line (`git commit -s`), with which you certify the Developer Certificate of Origin 1.1. Contributions are licensed under the MIT License; there is no separate contributor agreement.

## AI-assisted contributions

You may use AI tools. You are responsible for what you submit: you have read it, understand it and can maintain it; it may be submitted under the MIT License; it comes with tests and passes the checks. Naming the tool in a `Co-Authored-By:` trailer is welcome.

## Documentation and translations

English is the original of every document. Some documents have Simplified Chinese (`.zh-CN.md`) and Traditional Chinese (`.zh-TW.md`) translations next to them; where they differ, the English text applies. A translation records which English text it follows in a header, and a check lists translations that are behind. The interface texts of the Apps and the SDKs stay in English and Simplified Chinese; the README, the disclaimer, the getting-started guide and this site also exist in Traditional Chinese. The maintainer maintains all translations; translations into other languages and pull requests that add or change translations are not accepted.

## Reporting bugs

Open an issue with the version (`kunlun-cli --version`, or the App's **About**), the platform, the service involved, what you did, what you expected and what happened, with the relevant log lines and configuration excerpts. Remove passwords, password hashes, keys and addresses you do not want to publish before you post them.
