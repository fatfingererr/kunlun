**English** | [简体中文](release-github.zh-CN.md)

# Releasing on GitHub (packages for every platform)

This runbook publishes a version of the trading App and the manager App as GitHub Release packages for Windows,
macOS and Linux, and connects the people who download them to your gateway: the one-time setup, each release, the
connection pack, and onboarding a user. The online update of the trading App is a separate channel with its own
runbook, [release-trading-app.md](release-trading-app.md); this runbook says where the two meet (§3, step 8).

Related: the update protocol [protocols/update-v1.md](../protocols/update-v1.md); the signing key
[deployment.md §7.10](../deployment.md#710-trading-app-update-signing-key); what a user does with the downloaded
packages [getting-started.md](../getting-started.md#using-the-release-packages).

## 1. Overview

**Neutral packages.** The packages on GitHub carry no connection and no CA: no `connection.env`, no `certs/ca.pem`, no
`.env`. They hold `connection.env.example` (the keys with a placeholder address) and `certs/README.md` instead, so the
address of your gateway never reaches a public page. The operator gives each user a **connection pack** (§4) with the
two missing files. Packages for your own use (`--profile release`) still carry the real connection and are never
uploaded to GitHub.

**Who does what.**

| Step | Where | Does |
|---|---|---|
| Rehearsal and build | GitHub Actions, `.github/workflows/release.yml` | Builds the neutral packages of both Apps for Windows (x86_64), macOS (universal) and Linux (x86_64, glibc 2.35 or newer), checks that no package holds a connection file, a CA or a key, writes one `SHA256SUMS`, attests where each file was built, and creates a **draft** release |
| Signing | The release machine, `scripts/dev/release-sign.ps1` | Downloads the draft, verifies the attestations and the checksums, signs `SHA256SUMS` with the offline update key |
| Update channel (optional) | The release machine | Builds the signed update directories from the same executables, then `publish-update.ps1` |
| Publishing | The release machine | `gh release edit --draft=false` |

The update signing key never leaves the release machine, and CI has no secrets. The executables of GitHub and of the
online update are the same bytes: `release-sign.ps1 -UpdateLayout` builds the update directories from the release's
Windows zip and macOS tar.gz without compiling again.

**Assets of a release** (`<version>` is `X.Y.Z`):

| Asset | Windows x86_64 | macOS universal | Linux x86_64 |
|---|---|---|---|
| Trading App | `kunlun-trading-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-trading-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-trading-app-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Manager App | `kunlun-manager-app-<version>-x86_64-pc-windows-msvc.zip` | `kunlun-manager-app-<version>-universal-apple-darwin.tar.gz` | `kunlun-manager-app-<version>-x86_64-unknown-linux-gnu.tar.gz` |
| Manager App installer | `kunlun-manager-app_<version>_x64-setup.exe` | | |
| Checksums | `SHA256SUMS` (one line `<sha256>  <name>` per asset), and after signing `SHA256SUMS.minisig` | | |

Support levels: Windows, both Apps; macOS, the trading App (the manager App is experimental); Linux desktop, both Apps
experimental. The packages are not code-signed (no Authenticode signature, no Apple Developer ID); the release text
tells users how to deal with SmartScreen and Gatekeeper.

**Where the App updates from.** The trading App never contacts GitHub. Its update check goes to the gateway it is
configured for (`connection.env`, or the session's gateway while logged in), and trusts only the update public keys built
into the executable (`apps/kunlun-trading-app/update-keys/`). So the update directory of **your** gateway decides what
`connection.env` a user has after an update (an update replaces that file as a whole, never `certs/ca.pem`), and a user
who points the App at somebody else's gateway is updated from that gateway, or not at all. The `connection.env` of your
update directories must therefore work for everyone who connects to you; the connection pack carries the same bytes
(§4).

## 2. One-time setup

1. **Immutable releases.** Enable immutable releases in the repository settings (Settings, General, Releases), so the
   assets of a published release can no longer be changed or deleted.
2. **Tags.** A pushed `v*` tag must not move; protect it with a tag ruleset (no deletion, no update). A release that
   went wrong is fixed by the next version.
3. **Gateway reachable.** For users outside your network, forward only the gateway ports (TCP 8888, 8889, 8890) from your
   router to the gateway host; never use a DMZ or forward everything, because the host runs other services (ssh, remote
   desktop). Give the gateway host a fixed address inside your network, and make sure the router's WAN address is the
   public address and not a carrier-grade NAT address. Test the three TCP ports from a network outside yours
   (`nc -vz <home-public-address> 8888`, or `Test-NetConnection <home-public-address> -Port 8888`). Do not log in
   repeatedly while testing: failed handshakes count toward the gateway's per-address block
   ([deployment.md](../deployment.md)).
4. **CA with a fixed end date.** The server certificate must name the address users put in `connection.env`
   (`<home-public-address>`) in its subject alternative names, and clients verify the gateway against the CA of the
   connection pack. Create the CA and the server certificate with a fixed end of validity (§8 of
   [release-trading-app.md](release-trading-app.md#8-ca-certificates-and-handed-out-packages) has the whole switch):

   ```powershell
   .\scripts\dev\new-gateway-ca.ps1 -NotAfter <yyyy-mm-dd> -Name 'kunlun gateway CA <yyyy-mm-dd>' `
       -OutDir <ca-dir>\<new-ca> -ServerDir <ca-dir>\<new-ca>\gateway `
       -San <home-public-address>,127.0.0.1,localhost
   ```

   The addresses go on the command line only, never into a tracked file. Keep `ca.key` offline. Packing refuses a CA with
   fewer than 30 days left, so the last day on which this CA can make a connection pack is 30 days before its end; make
   the next CA before that and give it to the users who stay.
5. **Release settings.** `configs/app-connection/release.env` (git-ignored, from `release.env.example`) holds the address
   of your gateway (`<home-public-address>:8888`); `scripts/dev/release.local.ps1` names the signing key and the CA
   (`KeyFile`, `ReleaseCa`). They stay on the release machine.
6. **Signing keys.** The update key and its backup are created once
   ([release-trading-app.md §2.1](release-trading-app.md#21-signing-keys)). `kunlun-secret` runs from a release build
   (`cargo build --release --locked -p kunlun-secret`); `release-sign.ps1` finds it in `target\` or
   `$env:CARGO_TARGET_DIR`, or takes `-SecretExe`.
7. **GitHub CLI.** `gh auth login` on the release machine; `release-sign.ps1` uses it to download the draft, verify the
   attestations and upload the signature.

## 3. Each release

1. **Version and notes.** Raise the version everywhere it lives (`scripts\dev\check-versions.ps1` must pass), move the
   `[Unreleased]` entries of `CHANGELOG.md` under `## [X.Y.Z] - YYYY-MM-DD` and open a new empty `[Unreleased]`. The
   text of that section becomes the top of the release notes. Optionally write the in-App notes
   `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json`.
2. **Checks.** Run `python scripts/ci/check_translations.py`, `check_links.py` and `check_forbidden.py`; push to master
   and wait until CI is green.
3. **Rehearsal.** Build everything on the current master without creating a release:

   ```bash
   gh workflow run release.yml -f ref=master
   ```

   The run builds the three platforms, checks the asset names and that no package holds `connection.env`, `ca.pem`, `.env`
   or a key, and keeps the packages as workflow artifacts. It is the way to find a macOS or Linux build problem before a
   tag exists.
4. **Tag.** `git commit -m "release: vX.Y.Z"`, `git tag -a vX.Y.Z -m "vX.Y.Z"`, `git push origin master vX.Y.Z`. The workflow
   fails at once when the tag, the workspace version or the changelog section disagree. A pushed tag never moves.
5. **Draft.** The tag run creates the draft release `vX.Y.Z` with all assets, `SHA256SUMS`, attestations and the
   release text from `.github/release-template.md`. Check it on the Releases page (still invisible to the public).
6. **Servers.** When the version changes the servers, deploy them first
   ([release-trading-app.md §2.6](release-trading-app.md#26-deployment-order)): the features a new App uses must be live
   before the App is published.
7. **Sign.** On the release machine:

   ```powershell
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z             # downloads, verifies, signs; nothing is uploaded
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -Upload     # the same, and attaches SHA256SUMS.minisig to the draft
   ```

   The script refuses a release that is not a draft, checks that the downloaded files are exactly the assets listed,
   runs `gh attestation verify` on each file, checks every line of `SHA256SUMS`, signs it with
   `kunlun-secret sign-file` (the key's password is asked once), and verifies the signature against
   `apps/kunlun-trading-app/update-keys/update.pub`. Users can then check it with the standard tool:
   `minisign -Vm SHA256SUMS -p update.pub`.

   The script checks everything it can before it downloads or signs anything (`gh` signed in, the draft, the key file,
   `kunlun-secret`), and a rerun resumes: it fetches `SHA256SUMS` first, keeps every local file whose SHA-256 matches
   and downloads only the others, skips an attestation already recorded in `<OutDir>\attested.txt`, does not sign (and
   does not ask for the password) when `SHA256SUMS.minisig` already verifies, and does not upload a signature the draft
   already holds. `-Fresh` ignores all of that.
8. **Update channel (optional).** Add `-UpdateLayout` to build the update directories `dist\updates\windows\X.Y.Z` and
   `dist\updates\macos\X.Y.Z` from the release's executables (no compiling; it needs the tag in this checkout, Git Bash,
   the release connection file and the release CA), then sign, verify and upload them as usual. The directories are
   built by the scripts of a temporary worktree at the tag, which the script removes afterwards, so uncommitted work in
   your checkout does not block a release. A platform whose directory already holds `update-manifest.json` is skipped
   (delete the directory to build it again), and a signed directory is never touched. `-LayoutOnly` builds only these
   directories from the files already in `<OutDir>`, without any call to GitHub, so it also works for a release that
   is already published; it needs `SHA256SUMS` and the two trading-App archives, recorded in `attested.txt` by an earlier
   run:

   ```powershell
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -UpdateLayout
   .\scripts\dev\release-sign.ps1 -Version X.Y.Z -LayoutOnly              # update directories only, no GitHub
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Step sign,verify
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target local     # a local cluster first
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod
   ```

   The steps from the trial on a local cluster to the notice to users are those of
   [release-trading-app.md §3](release-trading-app.md#3-each-release) (its steps 6 to 8). Not every version needs an
   update; every tag gets a GitHub release.
9. **Publish.** Check the asset list, the release text and the signature, then:

   ```bash
   gh release edit vX.Y.Z --draft=false
   ```

   With immutable releases the assets cannot change afterwards. A problem found later is announced in the release text
   (mark it as a pre-release) and fixed by the next version; the update channel withdraws a version as described in
   [release-trading-app.md §4](release-trading-app.md#4-withdrawing-a-version).
10. **Afterwards.** Download one asset from the published release and compare its hash with `SHA256SUMS`; on a clean
    machine, run through download, verification, connection pack and login (§5 and
    [getting-started.md](../getting-started.md#using-the-release-packages)). Tell your users whether to update and whether
    they need a new connection pack.
11. **Documentation site.** Confirm that the documentation site shows the newest `CHANGELOG.md`.

When the CI run fails after the tag exists, nothing is published; the fix is the next version, so rehearse first.

## 4. The connection pack

The connection pack is one small archive for all users; it does not depend on an App version and is made again only when
the gateway address or the CA changes.

```powershell
.\scripts\dev\make-connection-pack.ps1 -Ca <ca-dir>\ca.pem
```

```bash
scripts/dev/make-connection-pack.sh --ca <ca-dir>/ca.pem
```

It writes `kunlun-connection-pack-<yyyymmdd>.zip` (a `.tar.gz` without `zip`) into `dist/connection-pack/`, which git
ignores:

| File | Content |
|---|---|
| `connection.env` | The connection file of the release profile (`release.env`), the same bytes as in every update directory |
| `certs/ca.pem` | The CA certificate; with `-AdditionalCa <file>` (`--additional-ca`) the new and the old CA in one file, for the time a CA is replaced |
| `README-first-steps.txt` | Where the files go for each App and system, how to check the CA file, English and Simplified Chinese |
| `CONNECTION-SHA256.txt` | SHA-256 of the two files |

Before writing anything the script checks the connection file and the CA the way packing does (valid address, no private
key, only CA certificates, at least 30 days left; `-AllowExpiringCa` accepts fewer) and refuses a public address that a
tracked file carries. Its last log line is the SHA-256 of the CA file as the pack holds it: read its first and last 8
characters to the user by phone.

The pack holds your real gateway address. Hand it over through a private channel (an encrypted message, a private
link with an expiry), never through GitHub, and keep the pack and `release.env` out of the repository.

## 5. Onboarding a user

1. In the manager App create the trading account (market, risk control, initial funds); set the password yourself or
   generate a one-time password (shown once). A trading user cannot change the password, so a forgotten one is reset in
   the manager App.
2. Send the connection pack (§4) through a private channel; send the account and password in a separate message or
   channel.
3. By phone, read the first and last 8 characters of the SHA-256 of `certs/ca.pem`; the user computes it
   (`Get-FileHash`, `shasum -a 256`, `sha256sum`) and compares.
4. The user follows [Using the release packages](../getting-started.md#using-the-release-packages) and logs in once;
   check in the manager App that the login shows.
5. To stop one user, disable the account in the manager App (a disabled account is told so only after the right
   password). To cut off everyone who holds a CA, replace the CA ([release-trading-app.md §8](release-trading-app.md#8-ca-certificates-and-handed-out-packages))
   and give the users who stay a new connection pack.

When the address or the CA changes, make a new pack and send it; the trading App on Windows and macOS gets the new
`connection.env` with its next update, the Linux App and the manager App only from the new pack.
