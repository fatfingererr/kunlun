## Downloads

Every package is a portable archive: unpack it into a folder of your own and start the program from there.

| | Windows x64 | macOS (Intel and Apple silicon) | Linux x86_64 (glibc 2.35 or newer) |
|---|---|---|---|
| Trading App | [`kunlun-trading-app-{{VERSION}}-x86_64-pc-windows-msvc.zip`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-trading-app-{{VERSION}}-x86_64-pc-windows-msvc.zip) | [`kunlun-trading-app-{{VERSION}}-universal-apple-darwin.tar.gz`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-trading-app-{{VERSION}}-universal-apple-darwin.tar.gz) | [`kunlun-trading-app-{{VERSION}}-x86_64-unknown-linux-gnu.tar.gz`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-trading-app-{{VERSION}}-x86_64-unknown-linux-gnu.tar.gz) (experimental) |
| Manager App | [`kunlun-manager-app-{{VERSION}}-x86_64-pc-windows-msvc.zip`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-manager-app-{{VERSION}}-x86_64-pc-windows-msvc.zip) | [`kunlun-manager-app-{{VERSION}}-universal-apple-darwin.tar.gz`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-manager-app-{{VERSION}}-universal-apple-darwin.tar.gz) (experimental) | [`kunlun-manager-app-{{VERSION}}-x86_64-unknown-linux-gnu.tar.gz`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-manager-app-{{VERSION}}-x86_64-unknown-linux-gnu.tar.gz) (experimental) |
| Manager App installer | [`kunlun-manager-app_{{VERSION}}_x64-setup.exe`](https://github.com/fatfingererr/kunlun/releases/download/{{TAG}}/kunlun-manager-app_{{VERSION}}_x64-setup.exe) | | |

The trading App archives also hold the `kunlun-cli` command-line tool. `SHA256SUMS` lists every file above.

## Verify the download

1. Check the SHA-256 of the file against `SHA256SUMS` (download both into one folder).

   - Windows (PowerShell): `(Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()`, then compare it with the line
     of `<file>` in `SHA256SUMS`.
   - macOS: `grep " <file>$" SHA256SUMS | shasum -a 256 --check`
   - Linux: `grep " <file>$" SHA256SUMS | sha256sum --check`

2. Check the maintainer's signature of `SHA256SUMS` (`SHA256SUMS.minisig`, added by the maintainer when the release
   is published) with [minisign](https://jedisct1.github.io/minisign/). The public key is
   `apps/kunlun-trading-app/update-keys/update.pub` of this repository; take it from the repository, not from this
   page.

   ```text
   minisign -Vm SHA256SUMS -p update.pub
   ```

3. Check where the file was built (needs the [GitHub CLI](https://cli.github.com/)):

   ```text
   gh attestation verify <file> -R fatfingererr/kunlun
   ```

## The packages are not code-signed

The programs carry no Authenticode signature and no Apple Developer ID. The checks above are the way to know that a
file is the one this release published.

- Windows: SmartScreen may say "Windows protected your PC". Choose "More info", then "Run anyway".
- macOS: Gatekeeper may refuse the first start. Remove the quarantine mark of the unpacked folder, then start the
  program again: `xattr -dr com.apple.quarantine <folder>`

## Connection settings

This package contains no connection settings. Ask your operator for the connection pack (`connection.env` and
`certs/ca.pem`) and put both next to the program as described in
[docs/getting-started.md](https://github.com/fatfingererr/kunlun/blob/{{TAG}}/docs/getting-started.md). Your operator
also gives you the account and the first password.

## Support level

- Windows: both Apps.
- macOS: the trading App; the manager App is experimental.
- Linux desktop: both Apps are experimental. They are built on Ubuntu 22.04 (glibc 2.35, WebKitGTK 4.1) and expect
  a distribution at least that recent.

## Disclaimer

Kunlun is a simulation. Read [DISCLAIMER.md](https://github.com/fatfingererr/kunlun/blob/{{TAG}}/DISCLAIMER.md)
before you use it.
