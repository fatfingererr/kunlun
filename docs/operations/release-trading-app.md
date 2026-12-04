**English** | [简体中文](release-trading-app.zh-CN.md)

# Releasing the trading App (online update)

This runbook takes a new version of the trading App (`kunlun-trading-app`) to its users through the online update:
the one-time setup, each release, withdrawing a version, stopping updates, troubleshooting, and the CA certificate of
the packages handed out by hand. `scripts/dev/publish-update.ps1` (Windows PowerShell 5.1+) does the work;
`Get-Help .\scripts\dev\publish-update.ps1 -Detailed` documents every option.

Related: the update protocol [protocols/update-v1.md](../protocols/update-v1.md); server settings
[deployment.md §2.9](../deployment.md#29-trading-app-updates-kunlun-system) and the signing key
[deployment.md §7.10](../deployment.md#710-trading-app-update-signing-key); packaging
[development.md §2.1](../development.md#21-app-package); installation on three hosts
[deploy/README.md](../../deploy/README.md). The App's own guide is `apps/kunlun-trading-app/package/README.md`.
The packages of the GitHub releases, which carry no connection, are in [release-github.md](release-github.md).

## 1. Overview

| Placeholder | Meaning |
|---|---|
| `<gateway-host>` | The gateway host, which is the Gateway host and, in the two-host layout, also the Trading Platform host: kunlun-gateway, and in the two-host layout kunlun-quote and kunlun-order as well; `scripts/dev/start-gateway-host.sh` |
| `<system-host>` | The proxy host, the Middle Office host: kunlun-system and the services it launches; its kunlun-system serves the releases; `scripts/dev/start-proxy-host.sh` |
| `<build-host>` | A macOS machine with a build-only clone of the repository in `~/kunlun`, reached over ssh |
| `<signing-dir>` | Offline folder of the Windows signing machine with `update.key` (password-encrypted) and `update.pub` |
| `<backup-signing-dir>` | Another offline place (for example a removable drive) with `update-backup.key` |
| `<ca-dir>` | Folder of the gateway CA: `ca.pem` (public) and `ca.key` (offline) |

Releases are built, signed and uploaded from a Windows machine, the release machine, which holds the repository and
ssh keys for `<system-host>` and `<build-host>`. The commands name the upload target `prod`, a row of the release
settings (§2.2). A release goes out in two runs:

| Run | Command | Result |
|---|---|---|
| Build | `.\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build` | Signed, verified `dist\updates\windows\X.Y.Z\` and `dist\updates\macos\X.Y.Z\`; nobody sees them yet |
| Upload | `.\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod` | The directories in the update root of the target's kunlun-system, which rescans; every App there sees the version at its start-up check (`KUNLUN_GUI_UPDATE_CHECK`, on by default) or on "Check for updates" |

- You decide when an App version goes out; not every `vX.Y.Z` needs one. Servers may run a newer version than the
  Apps: an update compares only the App's own version.
- The same signed directories can go to a local cluster first (`-Target local`), then to the real target, without
  rebuilding or re-signing.
- Versions are strict `X.Y.Z` (no leading zeros, no `v`, no suffix); the git tag is `vX.Y.Z`. A version placed on a
  target is never reused: a fix is a higher version. Apps only update upwards, and kunlun-system offers a version
  directory only when every file and the signature check out.
- Every version directory carries `connection.env` (where the App connects and where it looks for the CA), which an
  update replaces as a whole. **A CA certificate never travels with an update**: only the packages handed out by
  hand carry one, as `certs\ca.pem` (§8).
- Connections: App → `<gateway-host>`:8888 (or its backup ports 8889, 8890) → `<system-host>`:7780, kunlun-system's
  update listener. Update connections need no login and never affect trading. kunlun-system's administration
  interface `127.0.0.1:7779` listens on loopback only, so the script calls `GET /admin/client-update` and
  `POST /admin/client-update/rescan` with `curl` over ssh.

| Item | Location |
|---|---|
| Public keys built into the App | `apps/kunlun-trading-app/update-keys/update.pub`, `update-backup.pub` (committed) |
| Release notes | `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json` (committed with the tag) |
| Release connection profile | `configs\app-connection\release.env` on the release machine (git-ignored, from `release.env.example`); the mac step copies it to the build host, so both platforms carry the same `connection.env` |
| Build output | `dist\updates\{windows,macos}\X.Y.Z\` (signed, no CA); the zip and tar.gz to hand out (version directory plus `certs/ca.pem`); `dist\SHA256SUMS` |
| Update root | `[client_update] root` of kunlun-system: `~/kunlun/updates/trading-app/<windows\|macos>/<X.Y.Z>/` on `<system-host>`; `updates\trading-app\` of the repository for a local cluster |
| Logs of `<system-host>` | `~/kunlun/logs/proxy.log` |

## 2. One-time setup

### 2.1 Signing keys

The App builds the public keys of `update-keys/` into its executable and accepts updates signed by those keys only.
**Generate and commit them before building the first version that updates itself.** When both secret keys (or their
passwords) are lost, no installed App accepts an online update again, so keep the two keys apart.

```powershell
cargo build --release --locked -p kunlun-secret
$secret = '.\target\release\kunlun-secret.exe'     # under $env:CARGO_TARGET_DIR when it is set
& $secret update-key generate --out-dir <signing-dir> --name update                  # asks for the password twice
& $secret update-key generate --out-dir <backup-signing-dir> --name update-backup
Copy-Item <signing-dir>\update.pub, <backup-signing-dir>\update-backup.pub apps\kunlun-trading-app\update-keys\
git add apps/kunlun-trading-app/update-keys/update.pub apps/kunlun-trading-app/update-keys/update-backup.pub
git commit -m "trading-app: add the update public keys"
```

- Keep both passwords in a password manager; `update-key generate` refuses an empty password and never overwrites a
  file. Secret keys never go to `<build-host>` or a server; `.gitignore` ignores `*.key`.
- Apps built without update keys cannot fetch a release: the first version that updates itself reaches its users by
  hand, as a package (§8); every later version goes online.

### 2.2 Release settings

Copy `scripts\dev\release.local.ps1.example` to `scripts\dev\release.local.ps1`, which git ignores, and fill it in
(`scripts\lib\release-local.ps1` describes the keys; `$env:KUNLUN_RELEASE_LOCAL` names another file):

```powershell
$KunlunRelease = @{
    Targets   = [ordered]@{
        'prod' = @{ SshHost = 'user@<system-host>'; Root = '~/kunlun/updates/trading-app'; Admin = 'http://127.0.0.1:7779'; Repo = 'kunlun' }
    }
    MacHost   = 'user@<build-host>'
    ReleaseCa = '<ca-dir>\ca.pem'
    KeyFile   = '<signing-dir>\update.key'
}
```

- `Targets` are the environments `publish-update.ps1 -Upload -Target <name>` and `announce.ps1 -Target <name>` reach
  over ssh; `local`, this machine, is built in. Host names and paths take letters, digits and `. _ / ~ - @` only; the
  host needs `curl`, and the ssh account must create and rename directories in the update root. On systemd hosts
  ([deploy/README.md](../../deploy/README.md)) the root is `/opt/kunlun/updates/trading-app`, readable by the `kunlun`
  account (`ProtectHome=yes` hides `/home` from the service).
- `MacHost`, `ReleaseCa` and `KeyFile` are the defaults of `-MacHost`, `-Ca` and `-KeyFile`; a parameter always wins.

### 2.3 Build host and ssh

```bash
rustup target add aarch64-apple-darwin x86_64-apple-darwin    # on <build-host>; the toolchain at least the workspace rust-version
arch -x86_64 /usr/bin/uname -m                                 # x86_64: Rosetta 2 works
cd ~/kunlun && git status --short                              # empty: a build-only clone, never edited
```

The script connects with `ssh -o BatchMode=yes`, which never asks for a password or a host key: connect once by hand
to accept each host key, then check `ssh -o BatchMode=yes user@<build-host> true` and the same for `<system-host>`.

### 2.4 Server settings and firewalls

| File | `[client_update]` |
|---|---|
| `system/system.toml` on `<system-host>` | `enabled = true`, `bind = "0.0.0.0:7780"`, `allowed_peers` with the gateway host (`${KUNLUN_GATEWAY_HOST:-127.0.0.1}`), `root = "./updates/trading-app"`, `require_signature = true` |
| `gateway/gateway.toml` on `<gateway-host>` | `enabled = true`, `system_addr = "${KUNLUN_PROXY_HOST:-127.0.0.1}:7780"` |

`configs/dev` has both on; each host's `.env` names the other host. `<system-host>` must let `<gateway-host>` reach
port 7780, for example:

```bash
sudo firewall-cmd --permanent --add-rich-rule='rule family="ipv4" source address="<gateway-host-ip>" port port="7780" protocol="tcp" accept' && sudo firewall-cmd --reload
```

`<gateway-host>` opens 8888, 8889 and 8890 to the Apps and needs nothing else for updates
([deploy/README.md §9](../../deploy/README.md#9-minimum-firewall-rules)).

### 2.5 Check

```bash
ssh user@<system-host> "curl -s http://127.0.0.1:7779/admin/client-update"     # "enabled":true, root_state "missing" or "ok"
ssh user@<system-host> "grep 'system.update' ~/kunlun/logs/proxy.log | tail -5"
```

An App's "Check for updates" (settings menu ▸ About…) answers "You have the latest version", and the log gets a
`system.update: hello …` line.

### 2.6 Deployment order

Push the commit and its tag first. On each host the start script updates the checkout (`git fetch`, rebase onto
upstream) and builds while the services keep running, and stops and starts them only after a successful build, so
they are down for the restart alone (`msg="services started" down.s=…`). A restart interrupts trading: deploy outside
trading hours, `<system-host>` first, then `<gateway-host>`.

- A **failed build** logs a `*.build` ERROR and ends without announcing or stopping anything. `target/release` may
  then mix old and new binaries: **never restart with `--no-build` after a failed build**; fix it and run again.
- A **rebase conflict** makes `prepare-host.sh` abort the rebase and end; the services keep running.

On `<system-host>`:

```bash
screen -S proxy -X quit
screen -dmS proxy bash -c "cd ~/kunlun && source ~/.cargo/env && scripts/dev/start-proxy-host.sh --announce; exec bash"
screen -r proxy                                                   # build, announcement, start; Ctrl+A D leaves
```

`--announce [minutes]` announces the maintenance to every client and manager once the build succeeded
(`maintenance_upgrade`, back in 5 minutes unless given), waits for kunlun-dispatch's acknowledgment and the lead
(`KUNLUN_ANNOUNCE_LEAD_S`, 5 s), then stops; the notice ends when kunlun-system starts again. Once the ports listen it
ends the maintenance notices still in force and announces `maintenance_done` for 10 minutes (`--no-done` leaves that
out). A failed announcement only logs a WARN. To build first and stop later: `scripts/dev/prepare-host.sh proxy`,
then `scripts/dev/start-proxy-host.sh --no-update --no-build --announce`.

`<gateway-host>` runs no kunlun-system, so the release machine announces its restart on `<system-host>`:

```powershell
# 1) gateway host: update and build while the services run (stop here when it fails)
#      cd ~/kunlun && source ~/.cargo/env && scripts/dev/prepare-host.sh gateway
# 2) release machine: a maintenance notice for 5 minutes, then the lead
.\scripts\dev\announce.ps1 -Target prod -Minutes 5
# 3) gateway host, in screen gateway: stop and start, then check the ports 8888-8890 and the reach of 7780
#      scripts/dev/start-gateway-host.sh --no-update --no-build
# 4) release machine: end the notice and announce maintenance_done
.\scripts\dev\announce.ps1 -Target prod -Done
```

- Without step 4 the notice expires after its minutes. `announce.ps1` requires `-Target`; `-DryRun` prints the
  commands, `-List` (`-All` with ended ones) lists, `-End <id>` ends one; exit codes 0 success, 1 a command failed,
  2 invalid options.
- A notice reaches only the Apps online at that moment, and the lead is too short to cancel orders. Announce ahead
  when clients need time, for example `.\scripts\dev\announce.ps1 -Target prod -Code maintenance_scheduled -Param
  start=16:00,end=16:30 -Minutes 60`; `--announce` and `-Done` end it as well.

**Why `<system-host>` first**: a gateway that does not know the update protocol takes an update connection (first
frame `0x03`) for a broken one and counts a failure for the source IP; five in a minute block the IP for five
minutes, **trading logins included**. kunlun-system must also listen on 7780 before the gateway forwards updates
(otherwise the Apps get 6003).

## 3. Each release

1. **Version.** One version for the repository: `[workspace.package] version` of the root `Cargo.toml`, and in the
   manager App `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json` and `package.json`. Then `cargo update --workspace`
   in the root and in `apps\kunlun-manager-app\src-tauri` (builds use `--locked`), and
   `.\scripts\dev\check-versions.ps1` must pass.
2. **Release notes (optional).** `apps/kunlun-trading-app/package/release-notes/X.Y.Z.json`, UTF-8, recorded in the
   manifest: `{ "en": "…", "zh-CN": "…" }` with at least one non-empty key and no other; `zh-CN` is Simplified
   Chinese written as characters, each in GB2312 (the App's Chinese font). pack-client checks it.
3. **Commit, tag, push.** `git commit -m "release: vX.Y.Z"`, `git tag -a vX.Y.Z -m "vX.Y.Z"`, `git push origin master`,
   `git push origin vX.Y.Z`. The tag points to that commit and the working tree is clean; both platforms build from
   it. A pushed tag never moves: a redo is the next version.
4. **Servers.** When the release changes the servers, deploy them first (§2.6): the features a new App uses must be
   live. The start scripts deploy the latest upstream commit, so keep master on the tag when the servers should carry
   exactly this version.
5. **Build, sign, verify** (§7.1):

   ```powershell
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Ca <ca-dir>\ca.pem -DryRun   # rehearsal: prints the commands, runs the read-only checks
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Build -Ca <ca-dir>\ca.pem
   ```

   `-Ca` is the CA that signed the gateway's current server certificate; it goes into the handed-out packages only.
   Close every `kunlun-trading-app` started from `target\release` first (it locks the file the build replaces) or
   set `$env:CARGO_TARGET_DIR`. `sign` asks for the key's password once. Success ends with `msg="ready to upload"`
   and `handout="…\dist\kunlun-trading-app-X.Y.Z-x86_64-pc-windows-msvc.zip" ca.sha256=…`; a failure prints
   `publish.failed: step=… rerun="…"`, the command that resumes at the failed step.
6. **Try it on a local cluster.** `.\scripts\dev\start-all.ps1 -Build`, unpack the previous version's zip into a test
   folder, and start that App against the local gateway (process variables take precedence over `connection.env`
   and carry over to the updated App):

   ```powershell
   $env:KUNLUN_GATEWAY_ADDR = '127.0.0.1:8888'
   $env:KUNLUN_TLS_CA = (Resolve-Path logs\gateway-dev-ca.pem).Path
   & <test-dir>\kunlun-trading-app.exe
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target local     # in another window
   ```

   In the old App: About… ▸ "Check for updates" → "Download" → "Restart and install", and confirm the list of open
   orders. The App restarts as X.Y.Z ("Updated from … to X.Y.Z"); `connection.env` is the new one, `.env` keeps every
   line (new keys appended empty in a marked block), `certs\ca.pem` and `logs\` are untouched, and
   `.update\backup-<previous>\` holds the old files. Try "Install at next start" too. The macOS build cannot be tried
   on Windows: after the upload, ask a Mac user to update first.
7. **Upload.**

   ```powershell
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod -DryRun
   .\scripts\dev\publish-update.ps1 -Version X.Y.Z -Upload -Target prod
   ```

   The script verifies both directories again, refuses trial builds (`-dirty`) and versions that are not newer or
   already present, asks you to **type the version**, uploads through `.incoming-X.Y.Z`, renames without replacing,
   rescans, and checks that `latest` is X.Y.Z (`publish.done: msg="offered…"`). `-Platform windows|macos` uploads one
   platform; `-Announce` sends an instant `app_release_available` notice to the online trading clients.
8. **Check and tell the users.** `GET /admin/client-update` on `<system-host>` shows `"latest":"X.Y.Z"` per platform
   and the version `"signed":true`; checks log `system.update: hello …`, finished downloads `system.update: file.done
   …`. A notice reaches only the Apps online at that moment, so tell the users as well; for the Simplified Chinese
   interface:

   > 交易终端新版本 X.Y.Z 已发布。程序启动时会自动检查，「设置」按钮出现提示后，打开「设置 ▸ 关于…」下载（也可以在那里按「检查更新」）。下载后选择「立即重启并安装」或「下次启动时安装」。委托保留在服务器上，不会因重启而撤销；重启后需要重新登录。

## 4. Withdrawing a version

```bash
ssh user@<system-host> "touch ~/kunlun/updates/trading-app/windows/X.Y.Z/YANKED && curl -s -X POST http://127.0.0.1:7779/admin/client-update/rescan"
```

`latest` falls back to the previous version and `skipped` lists `{"dir":"X.Y.Z","reason":"yanked"}` (the same under
`macos/`). Apps no longer see it, but **Apps already on X.Y.Z are not downgraded** and a finished download may still
be installed: a fix is always a higher version. Keep the directory (evidence, easy recovery, no file vanishing under
a download); remove `YANKED` and rescan to offer it again.

## 5. Stopping updates

Without a restart (preferred), withdraw every version on `<system-host>`; trading is not affected and running
downloads stop with an error:

```bash
for d in ~/kunlun/updates/trading-app/*/*/; do touch "$d/YANKED"; done
curl -s -X POST http://127.0.0.1:7779/admin/client-update/rescan
```

Alternatively set `[client_update] enabled = false` for kunlun-system (the Apps get 6003) or for the gateway (4004)
and restart that host, which interrupts trading. A local edit of a tracked configuration file is carried through the
start scripts' update (`git rebase --autostash`); `git checkout -- <file>` and a restart undo it.

## 6. Troubleshooting

### 6.1 `publish-update.ps1`

| Message | Cause and fix |
|---|---|
| `the working tree is not clean` / `tag vX.Y.Z does not exist` / `does not point to HEAD` / `origin has no tag` | Commit, create and push the tag (§3); HEAD must be on it |
| `tag vX.Y.Z on origin is commit …` | The tag moved after the push: release the next version |
| `update.pub is missing` | §2.1 is not done |
| `-Target is required` / `the mac step needs the macOS build host` / `the sign step needs the update signing key` | Set the target, `MacHost` or `KeyFile` in the release settings (§2.2) or pass `-Target`, `-MacHost`, `-KeyFile`; `-SkipMac` leaves the mac step out |
| `CA certificate … not found` / `expired` / `under the 30 days` / `not a CA certificate` | Pass the gateway's current public `ca.pem` with `-Ca` (not `ca.key` or `server.pem`); switch the CA in time (§8) |
| `the release connection profile …` | An invalid address in `release.env`, or a public address in a file git tracks (`configs/README.md`) |
| `… holds … .pem` / `has no connection.env` / `connection.env … differ` / `is not the CA certificate sent` | Never edit version directories by hand; check `-Ca` and run `-Step windows` or `-Step mac,sign,verify` again |
| `kunlun-trading-app runs from …\target\release\…` / cargo `Access is denied (os error 5)` | Close that App or set `$env:CARGO_TARGET_DIR` |
| `pack-client.ps1 failed` | Its log says why: versions differ, invalid release notes, failed tests, no update keys |
| `git status in ~/kunlun on … failed` / `is not clean` / `tag … on the Mac is commit …` | The build host is unreachable, or its clone changed: clean it; for a stale tag `git tag -d vX.Y.Z && git fetch --tags` there |
| `Rust target … is not installed` / `pack-client.sh --universal failed on the Mac` / `lipo -info …` | Add the target (§2.3), update the toolchain, free disk space (`cargo clean`), check Rosetta 2; for a Mac-specific test timing on a tag whose tests passed on Windows, `-MacSkipTests` |
| `sign-update failed` / `verify-update failed` / `built from different commits` | A wrong password or key, files changed after signing, or directories of different tags: run the steps from `windows` or `sign` again |
| `is a trial build (commit …-dirty)` | Trial builds go to `-Target local` only |
| `is not newer than …` / `already exists on …` | Release a higher version; a directory of an interrupted upload that was never offered may be deleted on the target first |
| `has client updates off` / `does not answer` / `does not serve the platform` | `[client_update]` is off, kunlun-system is down or starting (`screen -r proxy`), or `platforms` lacks the platform |
| `Permission denied (publickey)` / `Host key verification failed` | ssh keys or host keys (§2.3) |

### 6.2 `skipped` reasons of `GET /admin/client-update`

| `reason` | Fix |
|---|---|
| `yanked` | A `YANKED` file (§4) |
| `update-manifest.json is missing`, a file missing, of another size or another SHA-256 | An incomplete or changed copy: delete the directory and upload again with the script |
| `update-manifest.json.minisig is missing` / `the signature is for …` | Not signed, or signed for another version or platform: `-Build -Step sign,verify`, upload again |
| `the directory is …, the manifest is for …` | The directory does not match the manifest's platform and version |
| `the directory changed while it was being checked` | Rescan |
| `is a symbolic link …` / `is not a directory` | Version directories must be real directories |

A `root_state` of `error: …` means kunlun-system cannot read the update root; the Apps then get 6000.

### 6.3 In the App

| The App reports | Cause and fix |
|---|---|
| the server does not offer updates (4004) | The gateway's `[client_update]` is off, or the gateway has not restarted with it |
| the update service is not available (6003, 6000) | The gateway cannot reach `<system-host>`:7780 (firewall, kunlun-system down, listener off), or the update root cannot be read |
| too many downloads at the moment (6001) | `max_downloads` is reached; try later |
| the server closed the connection without an answer | The gateway does not know the update protocol. **Five tries in a minute block the IP for five minutes, trading logins included**: deploy the gateway (§2.6); a block ends by itself |
| the update is not signed by a trusted key | Signed with a key the App does not carry: sign with `update.key`, check with `verify-update` |
| this build has no update keys / move the program folder to a writable location / another instance is running | A build without keys (install by hand); a read-only folder such as `C:\Program Files` (move it); two Apps in one folder |
| connection settings or the CA certificate cannot be used | A broken `connection.env` or no usable CA (`certs\ca.pem`, then a root `ca.pem`): see the App's log, put a valid `certs\ca.pem` in place or hand out a new package |
| the update to X.Y.Z failed and the old version was restored | The new version did not start: collect `logs\` and `.update\state.json` |

Failed announcements (`dev.announce`, `publish.announce`) are warnings only: `exit=1` refused (404: no announcements
on that kunlun-system or `[announcements]` off), `exit=3` created but no kunlun-dispatch acknowledged it, `exit=2`
usage or connection error, `exit=90`/`91`/`92`/`255` kunlun-system does not answer, no binary, no repository, ssh
failed.

## 7. `publish-update.ps1` reference

### 7.1 Steps and phases

- `-Build` runs `checks` (version, clean tree, tag on HEAD and on origin, `update.pub`, `release.env`, the CA),
  `windows` (`pack-client.ps1 -Profile release -UpdateLayout dist\updates`), `mac` (over ssh on `<build-host>`: the
  tag checked out in the clean clone, `pack-client.sh --universal`, smoke tests of both architectures, the results
  copied back and compared with the Windows `connection.env` and the CA sent), `sign` (`kunlun-secret sign-update`,
  one password prompt) and `verify` (`kunlun-secret verify-update` with every key of `update-keys\`, the App's own
  check), always in this order. `-Step` picks steps (`-Step mac,sign,verify`); every step can run again.
- `-Upload` checks the local directories, reads `GET /admin/client-update` of the target, refuses what is not newer,
  asks for the version, copies to `.incoming-X.Y.Z`, renames with `mv -n -T`, rescans, and requires `latest` to be
  X.Y.Z. `publish.failed: placed=… rerun="…"` names the platforms already placed and the command for the rest.
- Release builds add `--remap-path-prefix` flags after the caller's `RUSTFLAGS` (`scripts/lib/remap-paths.ps1`), so
  the executables carry no path of the build machine. `-DryRun` prints every command that builds, copies, signs or
  contacts another host, which is also the manual fallback when the script cannot run.

### 7.2 Parameters

| Parameter | Meaning |
|---|---|
| `-Version X.Y.Z` | Required |
| `-Build` / `-Upload` | One of them |
| `-Step <steps>` | `-Build`: `checks`, `windows`, `mac`, `sign`, `verify` or `all` (default) |
| `-SkipMac` | `-Build`: Windows only; macOS can follow with `-Step mac,sign,verify` and `-Upload -Platform macos` |
| `-MacHost user@host` | `-Build`: the build host (default `MacHost` of the release settings) |
| `-MacSkipTests` | `-Build`: no `cargo test` on the build host; the smoke tests still run |
| `-Ca <file>` | `-Build`: CA of the handed-out packages (default `$env:KUNLUN_RELEASE_CA`, else `ReleaseCa`, else `kunlun-ca\ca.pem` in the user's home) |
| `-AllowExpiringCa` | `-Build`: accept a CA with fewer than 30 days left |
| `-KeyFile <file>` | `-Build`: the signing key (default `KeyFile` of the release settings) |
| `-PasswordStdin` | `-Build`: read the key's password from redirected standard input |
| `-Target <name>` | `-Upload`, required: `local` or a target of the release settings |
| `-Platform windows,macos` | `-Upload`: platforms (default both) |
| `-Yes` | `-Upload`: no version prompt |
| `-Announce` | `-Upload`: announce `app_release_available` to the online trading clients once offered |
| `-LayoutDir`, `-PubFile`, `-LocalRoot`, `-AdminJson` | Root of the version directories (default `dist\updates`); public keys for `verify-update`; update root of `-Target local`; a saved `/admin/client-update` answer for `-DryRun` |
| `-DryRun` | Print what would run, still run the local read-only checks; problems end with exit code 1 |

Exit codes: 0 success, 1 a step failed (or a dry run found a problem), 2 invalid options.

## 8. CA certificates and handed-out packages

- An update replaces `connection.env` but never touches `certs\ca.pem` or a root `ca.pem`, so **a new CA reaches every
  installation separately**. A handed-out package is the version directory plus `certs\ca.pem` (plus `.env` with
  `-Account`); the `windows` and `mac` steps make the Windows zip and the macOS tar.gz with the `-Ca` CA. The manager
  App has no online update: a new address or CA comes with a reinstall or a new portable package
  (`.\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\ca.pem`).
- Packing refuses a CA with fewer than 30 days left (unless `-AllowExpiringCa`), so switch the CA in time:

1. Check that the gateway's current server certificate is the one you hold (`kunlun-secret tls-cert show
   <ca-dir>\gateway\server.pem`, and `openssl x509 -noout -fingerprint -sha256 -enddate` on `<gateway-host>`).
2. On the CA machine create the new CA and the gateway's server certificate; the SANs name every host name and
   address clients use, public addresses given on the command line only. Back up the encrypted `ca.key` offline
   ([deployment.md §7.4](../deployment.md#74-issue-the-gateway-server-certificate)).

   ```powershell
   .\scripts\dev\new-gateway-ca.ps1 -NotAfter <yyyy-mm-dd> -Name 'kunlun gateway CA <yyyy-mm-dd>' `
       -OutDir <ca-dir>\<new-ca> -ServerDir <ca-dir>\<new-ca>\gateway `
       -San gateway-host,<gateway-private-ip>,localhost,127.0.0.1,<public IP>
   ```

3. Repack the current version from its signed version directories, without compiling (the repository stays at
   X.Y.Z; pack-client compares the version, sizes and SHA-256 of the executables):

   ```powershell
   .\scripts\dev\pack-client.ps1 -Profile release -BinDir dist\updates\windows\X.Y.Z -Ca <ca-dir>\<new-ca>\ca.pem
   scp <ca-dir>\<new-ca>\ca.pem user@<build-host>:kunlun-ca/ca.pem
   ssh user@<build-host> "cd kunlun && git checkout -q --detach vX.Y.Z && bash scripts/dev/pack-client.sh --bin-dir ~/dist/updates/macos/X.Y.Z --ca ~/kunlun-ca/ca.pem; git checkout -q -"
   scp user@<build-host>:kunlun/dist/kunlun-trading-app-X.Y.Z-universal-apple-darwin.tar.gz dist\
   .\scripts\dev\pack-manager.ps1 -Ca <ca-dir>\<new-ca>\ca.pem
   ```

   The tar.gz line of `dist\SHA256SUMS` comes from the build host; recompute it with `Get-FileHash`.
4. Outside trading hours install `server.pem` and `server.key` on `<gateway-host>` (keep the old ones), restart the
   gateway, and check `gateway.tls: loaded … not_after=…` in `logs/gateway.log`.
5. Give every installation the new `certs\ca.pem` (it takes precedence over a root `ca.pem`); the Apps use it at the
   next login. Update `ReleaseCa`, `KUNLUN_TLS_CA` of development machines and `kunlun-cli --ca` as well.
6. Verify with `kunlun-cli --addr <gateway-host>:8888 --backup-ports none --ca <ca-dir>\<new-ca>\ca.pem --account
   <account>` (and port 8889); the old CA must fail TLS.

Clients who should keep their connection through the switch get a combined old-and-new `certs\ca.pem` beforehand
([deployment.md §7.8](../deployment.md#78-replacing-the-ca)); clients without the new CA cannot connect after the
switch, not even to check for updates.
