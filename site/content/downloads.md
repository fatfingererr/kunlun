+++
title = "Downloads and verification"
description = "The portable packages of the trading terminal and the manager App for Windows, macOS and Linux, and how to verify them."
+++

Every version of Kunlun is published on [GitHub Releases](https://github.com/fatfingererr/kunlun/releases/latest) with portable packages of both Apps for Windows (x86_64), macOS (universal, Intel and Apple silicon) and Linux (x86_64, glibc 2.35 or newer). Each package is an archive: unpack it into a folder you can write to and start the program from there. This site names no version; the link below always shows the latest release.

<p class="actions"><a class="button primary" href="https://github.com/fatfingererr/kunlun/releases/latest" rel="noopener noreferrer">Latest release on GitHub</a></p>

## Which file

Replace `<version>` with the version of the release.

| | Windows x64 | macOS (Intel and Apple silicon) | Linux x86_64 |
|---|---|---|---|
| Trading App | `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz` (experimental) |
| Manager App | `kunlun-manager-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-manager-app-<version>-universal-apple-darwin.tar.gz` (experimental) | `kunlun-manager-app-<version>-x86_64-unknown-linux-gnu.tar.gz` (experimental) |
| Manager App installer | `kunlun-manager-app_<version>_x64-setup.exe` | | |

The trading App archives also hold the `kunlun-cli` command-line tool. `SHA256SUMS` lists every file above, `SHA256SUMS.minisig` is its signature.

## Verify the download

1. Check the SHA-256 of the file against `SHA256SUMS` (download both into one folder).
   - Windows (PowerShell): `(Get-FileHash .\<file> -Algorithm SHA256).Hash.ToLower()`, then compare it with the line of `<file>` in `SHA256SUMS`.
   - macOS: `grep " <file>$" SHA256SUMS | shasum -a 256 --check`
   - Linux: `grep " <file>$" SHA256SUMS | sha256sum --check`
2. Check the maintainer's signature of `SHA256SUMS` with [minisign](https://jedisct1.github.io/minisign/). The public key is [`update.pub`](https://github.com/fatfingererr/kunlun/blob/master/apps/kunlun-trading-app/update-keys/update.pub) of the repository; take it from the repository, not from a download page.

   ```
   minisign -Vm SHA256SUMS -p update.pub
   ```

3. Check where the file was built (this needs the [GitHub CLI](https://cli.github.com/)):

   ```
   gh attestation verify <file> -R fatfingererr/kunlun
   ```

{{ figure(id="R01", alt="Downloading a package and SHA256SUMS and comparing the checksum", caption="Download and verify a package.") }}

## The packages are not code-signed

The programs carry no Authenticode signature and no Apple Developer ID. The checks above are the way to know that a file is the one the release published.

- **Windows:** SmartScreen may say "Windows protected your PC". Choose "More info", then "Run anyway".
- **macOS:** Gatekeeper may refuse the first start. Remove the quarantine mark of the unpacked folder, then start the program again: `xattr -dr com.apple.quarantine <folder>`

## Connection settings

A package contains no connection settings. Ask the operator of the gateway you want to use for a connection pack (`connection.env` and `certs/ca.pem`) and put both next to the program, as {{ link(to="getting-started", text="Getting started", anchor="using-the-release-packages") }} describes. The operator also gives you the account and the first password. Compute the SHA-256 of `certs/ca.pem` and confirm it with the operator through another channel than the one that carried the pack.

## Support level

| | Windows | macOS | Linux desktop |
|---|---|---|---|
| Trading App | supported | supported | experimental |
| Manager App | supported | experimental | experimental |

The Linux packages are built on Ubuntu 22.04 (glibc 2.35, WebKitGTK 4.1) and expect a distribution at least that recent. The servers and `kunlun-cli` run on Linux (deployed with systemd) and, for development, on Windows.

## Disclaimer

Kunlun is a simulation. Read the {{ link(to="about/disclaimer", text="disclaimer") }} before you use it.
