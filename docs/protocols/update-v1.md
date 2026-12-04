# Update Protocol v1 (K1, K29)

This document defines how kunlun-trading-app checks for and downloads a new version of itself: a separate K1
connection whose first frame is `UpdateHello` (`0x03`). The gateway relays it to kunlun-system's client-update
listener (K29), which serves the releases placed under its `[client_update] root`. No login is needed; the
connection only reads releases, and the integrity of what it reads rests on the per-file SHA-256 of the release
manifest and on the manifest's offline signature, not on the connection.

The frames are in `kunlun_common::wire::update` (feature `client-update`), the release format (versions, manifest,
paths, signatures) in `kunlun_common::client_update`, the server in `services/system/src/client_update/`.

Related documents:

- Client Frame v1, the frame and the other connection kinds: [`client-v1.md`](client-v1.md)
- Error-code catalog: [`../error-codes.md`](../error-codes.md)
- Configuration of `[client_update]`: [`../configuration.md`](../configuration.md)
- Placing releases, ports and firewall: [`../deployment.md`](../deployment.md)

---

## 1. Topology

```text
trading-app ──TLS :8888 (or a backup port)──► gateway (Gateway host)
  first frame 0x03 UpdateHello      │ blocklist, connection limits, handshake deadline, first-frame length
                                    │ [client_update] enabled? no → 0x83 E4004 not_served, close
                                    ▼
                     TCP to [client_update] system_addr (Middle Office host :7780)
                     32-byte RelayHeader + the hello, then both directions
                     (client frames checked for length and a second 0x03; server bytes copied unchanged)
                                    ▼
                     kunlun-system client-update listener (K29, [client_update] bind)
                       allowed_peers / loopback → RelayHeader → UpdateHello → 0x83
                       0x40 manifest → 0xC0 frames;  0x40 file → 0xC1 frames
                       reads [client_update] root/<platform>/<MAJOR.MINOR.PATCH>/
```

| Link | Client | Server | Address | Transport |
|---|---|---|---|---|
| K1 | kunlun-trading-app | gateway (Gateway host) | `0.0.0.0:8888`; backup ports `8889`, `8890` (`[gateway] backup_ports`) | TLS; the App trusts only its `ca.pem` |
| K29 | gateway | kunlun-system (Middle Office host) | `0.0.0.0:7780` (`[client_update] bind`) | TCP; the gateway's RelayHeader (`kunlun_common::wire::relay`) first |
| K29 (direct) | a tool on the Middle Office host | kunlun-system | `127.0.0.1:7780` | TCP from a loopback address, without a RelayHeader |

- An update connection is independent of the trading connection: it can be opened before or without a login and
  never shares a TCP connection with orders and reports.
- kunlun-system accepts a connection from a peer in `[client_update] allowed_peers` or from a loopback address,
  at most `max_connections` at once. A connection whose first four bytes are `KLRH` carries a RelayHeader and must
  come from an allowed peer; any other connection must come from a loopback address and starts directly with the
  hello. Anything else is closed without an answer.
- The gateway applies the same TLS, blocklist, connection limits and handshake deadline as to every connection, on
  every one of its ports.
- The App opens an update connection the way it logs in: the gateway address and then each backup port while one
  cannot be connected to (refused, unreachable, timed out, closed during the TLS handshake). Logged in, it starts at
  the address the trading connection reached, then the gateway's other ports in their configured order. Once a
  connection's TLS handshake succeeded it never moves to another port, so a user action has at most one connection
  that reaches the server.

## 2. Frames

The frame is Client Frame v1 ([`client-v1.md`](client-v1.md) §2): `[u32 BE len][u8 msg_type][payload]`,
`len` in `1..=65536`. Integers are big-endian.

| Direction | `msg_type` | Message | Payload |
|---|---|---|---|
| Upstream | `0x03` | `UpdateHello` | `[JSON Hello]`; the first frame, exactly once |
| Upstream | `0x40` | `UpdateRequest` | `[u32 request_id][JSON UpdateCall]` |
| Both | `0x7F` | `Heartbeat` | `[u64 ts_ms]` |
| Downstream | `0x83` | `UpdateHelloResponse` | `[u16 status][JSON reply]` |
| Downstream | `0xC0` | `UpdateResponse` | `[u32 request_id][u16 status][u8 is_last][JSON chunk]` |
| Downstream | `0xC1` | `UpdateData` | `[u32 request_id][u64 offset][u8 is_last][bytes]` |

- `request_id` is chosen by the client, non-zero, and pairs a request with the frames answering it.
- `status` is 0 on success, otherwise the error catalog code that the JSON's `error.code` repeats (§5).
- `0xC0`: a JSON answer longer than one frame is cut into chunks of at most 65 528 bytes (`MAX_RESPONSE_CHUNK`),
  sent in order with the same `request_id` and `status`; the last has `is_last = 1` and the answer is the
  concatenation (a cut may fall inside a UTF-8 character). The layout is the manager protocol's `0xB0`.
- `0xC1`: at most 65 522 bytes of file data per frame (`MAX_DATA_CHUNK` = 65 536 − 1 − 13), so the frame never
  exceeds the frame limit. `offset` is the position of the first byte in the file. Only the last piece
  (`is_last = 1`) may be empty.
- `is_last` is 0 or 1; anything else is a format error.
- On an update connection only these types are valid. A frame kunlun-system cannot decode, or a second
  `UpdateHello`, closes the connection; the gateway closes it as a protocol violation on a second `0x03` and
  counts a source-IP failure.

## 3. Hello

### 3.1 `UpdateHello` (`0x03`)

```json
{ "protocol_version": 1,
  "app": "kunlun-trading-app",
  "platform": "windows",
  "target": "x86_64-pc-windows-msvc",
  "version": "0.0.1",
  "build": "cc1f5bc",
  "lang": "zh-CN" }
```

| Field | Rule |
|---|---|
| `protocol_version` | `1` (`UPDATE_PROTOCOL_VERSION`). Read first: another value is refused with 4005 `unsupported_protocol` before anything else is read |
| `app` | `kunlun-trading-app`; another valid name is refused with 4005 `unknown_app` |
| `platform` | Platform directory of the releases, `[a-z0-9-]{1,32}`: `windows`, `macos` (equal to Rust's `std::env::consts::OS`) |
| `target` | Rust target triple of the running executable, `[A-Za-z0-9_.-]{1,64}` |
| `version` | Running version, strict `MAJOR.MINOR.PATCH` (§9.1) |
| `build` | Optional, for the server log only: up to 64 printable ASCII characters without spaces |
| `lang` | Optional, informational: up to 16 of `A-Z a-z 0-9 -`; the answer carries every language of the release notes |

Unknown fields are ignored; a field given twice is an error. The hello must arrive within
`[client_update] handshake_timeout_ms` (10 s) of the accept (behind the gateway, within its own handshake deadline).

### 3.2 `UpdateHelloResponse` (`0x83`)

Success (`status` 0):

```json
{ "result": {
    "server_time_ms": 1793846400000,
    "current": "0.0.1",
    "latest": { "version": "0.0.2",
                "published_at": "2026-11-20T08:00:00Z",
                "notes": { "en": "…", "zh-CN": "…" },
                "files": 12,
                "total_bytes": 10485760,
                "manifest_sha256": "9f2c…(64 hex)",
                "signed": true },
    "update_available": true } }
```

| Field | Meaning |
|---|---|
| `server_time_ms` | The server's clock, Unix milliseconds |
| `current` | The hello's `version` |
| `latest` | The newest offered release of the hello's platform whose manifest `targets` contain the hello's `target`; `null` when there is none (also when the release root does not exist or the platform is not served) |
| `latest.notes` | The manifest's release notes (`en`, `zh-CN`, each optional), or `null` |
| `latest.files`, `latest.total_bytes` | Number of files of the manifest and their summed size |
| `latest.manifest_sha256` | SHA-256 of the raw `update-manifest.json` the `manifest` request returns |
| `latest.signed` | Whether the version directory holds `update-manifest.json.minisig` |
| `update_available` | `latest.version > current` (three-number comparison). A release older than the running version is never offered, whatever the server holds |

Failure: `status` is the error code and the JSON is `{"error": {…}}` (§5); the server closes the connection after it.

A first frame other than `UpdateHello` (sent directly to kunlun-system) is answered with a `0x83` E4004 and the
connection is closed.

## 4. Requests

After the hello the client sends `UpdateRequest` (`0x40`) frames:

```json
{ "op": "manifest", "version": "0.0.2" }
{ "op": "file", "version": "0.0.2", "path": "kunlun-trading-app.exe", "offset": 0 }
```

| `op` | Fields | Answer |
|---|---|---|
| `manifest` | `version` | `0xC0` frames: the raw manifest and signature (§4.1) |
| `file` | `version`, `path`, `offset` (default 0) | `0xC1` frames from `offset` to the end of the file (§4.2) |

- `version` must be an offered version of the hello's platform (any offered version, not only `latest`);
  otherwise 4005 `unknown_version`. A version withdrawn (§9.4) after the hello is no longer offered.
- An unknown `op` is answered 4004 `unknown_op`; malformed JSON or fields 4005. Unknown fields are ignored.
- Requests are answered in the order the server reads them; `0xC0` frames of a `manifest` request may come between
  the `0xC1` frames of a `file` request, so the client tells them apart by `request_id`.

### 4.1 `manifest`

```json
{ "result": { "manifest": "<the bytes of update-manifest.json as a JSON string>",
              "signature": "<the text of update-manifest.json.minisig, or null>" } }
```

- `manifest` and `signature` are the files' exact text, not a re-serialization: the UTF-8 bytes of `manifest` are
  the bytes the signature covers, and their SHA-256 is the hello's `manifest_sha256`.
- `signature` is `null` only when the version directory has no signature file, which a server with
  `require_signature = true` (the default) never offers.

### 4.2 `file`

- `path` must equal, byte for byte, a `path` of the version's manifest; no other path is ever served (the manifest
  and its signature are not files of the manifest, and `..`, absolute paths and backslashes never are). Otherwise
  4005 `unknown_path`.
- `offset` greater than the file's size is refused with 4005 `bad_offset`. `offset` equal to the size, and any
  request for an empty file, is answered with one empty `0xC1` with `is_last = 1`.
- The answer is `0xC1` frames with consecutive `offset`s; the last ends at the file's size and has `is_last = 1`.
  The server sends exactly the manifest's size, never more.
- A failure is one `0xC0` with a non-zero `status`, possibly after some `0xC1` frames: 9000 `file_changed` when
  the file on the server no longer has the size and modification time the catalog checked (the catalog is then
  rescanned at the next hello and the version may disappear), 9000 `read_failed` on an I/O error.
- One `file` request at a time per connection: another one while a file is streaming is answered 6001
  `file_in_flight`. The server gives the slot back before it queues the last frame, so the client may ask for the
  next file as soon as it receives `is_last = 1`.
- At most `[client_update] max_downloads` (4) files stream at once over all connections; a `file` request beyond
  that is answered 6001 `downloads_busy` with `retry_after_ms` (5000).
- Each connection streams at most `[client_update] max_bytes_per_sec` (4 MiB/s; 0 = unlimited). Data frames are
  then about an eighth of a second's worth (at least 1 KiB, at most 65 522 bytes). A client that reads slowly
  slows the stream down further (TCP backpressure through the gateway).

### 4.3 Heartbeat and idle connections

- A `Heartbeat` (`0x7F`) is answered with a `Heartbeat` carrying the server's time.
- kunlun-system closes a connection that sent no request or heartbeat for `[client_update] idle_timeout_ms`
  (60 s) unless a file is streaming to it. The App opens a connection per action (check, download) rather than
  keeping one.

## 5. Status Codes

The error JSON has the shape of the manager protocol's; every field is always present:

```json
{ "error": { "code": 6001, "slug": "rate_limited", "retriable": true, "reason": "downloads_busy",
             "retry_after_ms": 5000, "message": "all 4 download slots are taken" } }
```

| `status` | `slug` | `reason` | When | Client |
|---|---|---|---|---|
| 0 | — | — | Success | — |
| 4004 | `unsupported_message` | `not_served` | The gateway's `[client_update]` is off (`0x83` from the gateway) | "Updates are not offered"; no retry |
| 4004 | `unsupported_message` | `unknown_op` | Unknown `op` | No retry |
| 4004 | `unsupported_message` | `null` | First frame of a direct connection is not `UpdateHello` | — |
| 4005 | `invalid_field` | `unsupported_protocol` | The hello's `protocol_version` is not 1 | Update the App by hand |
| 4005 | `invalid_field` | `unknown_app` | The hello names another application | No retry |
| 4005 | `invalid_field` | `unknown_version` | The version is not offered for the hello's platform (never was, or withdrawn) | Check again |
| 4005 | `invalid_field` | `unknown_path` | The path is not a file of the version's manifest | No retry |
| 4005 | `invalid_field` | `bad_offset` | `offset` beyond the end of the file | Restart the file from 0 |
| 4005 | `invalid_field` | `null` | Malformed hello or request | No retry |
| 6000 | `service_not_ready` | `catalog_unavailable` | The release root or the platform directory cannot be read | Retry later |
| 6001 | `rate_limited` | `downloads_busy` | Every download slot is taken | Retry after `retry_after_ms` |
| 6001 | `rate_limited` | `file_in_flight` | Another `file` request of the connection is still streaming | Wait for its last frame |
| 6003 | `downstream_unavailable` | `system_unavailable` | The gateway cannot reach kunlun-system (`0x83` from the gateway) | Retry later |
| 9000 | `internal_error` | `file_changed` | The file changed on the server after the catalog checked it | Check again |
| 9000 | `internal_error` | `read_failed` | The server could not read the file | Check again later |

The gateway's refusals (4004 `not_served`, 6003 `system_unavailable`) never count against the client's address.
The reasons are constants of `kunlun_common::wire::update` (`REASON_*`).

## 6. Flows

### 6.1 Check

```text
App                                   gateway                               kunlun-system (K29)
 │ TLS + 0x03 Hello ─────────────────►│ first frame 0x03 → connect ────────►│ RelayHeader + Hello
 │                                    │                                     │ rescan when due (§9.5)
 │◄──────────────────────── 0x83 {result: latest, update_available} ───────│
 │ close
```

### 6.2 Download

```text
 │ TLS + 0x03 Hello ───────────────────────────────────────────────────────►│
 │◄──────────────────────────────────────────────────────────── 0x83 ──────│
 │ 0x40 #1 {op: manifest, version} ───────────────────────────────────────►│
 │◄────────────── 0xC0 #1 … 0xC0 #1 (is_last) {manifest, signature} ────────│
 │ verify: SHA-256 of the manifest text = manifest_sha256; signature with the built-in keys;
 │         trusted comment = app, version, platform of the manifest (§9.3); version > running version
 │ 0x40 #2 {op: file, path: kunlun-trading-app.exe, offset: 0} ───────────►│
 │◄────────── 0xC1 #2 (offset 0) … 0xC1 #2 (offset n, is_last) ─────────────│
 │ check the size and SHA-256 of the file against the manifest; next file …
 │ close
```

### 6.3 Resume

The server keeps no state between requests. A client keeps the bytes it received (for example in a `.partial`
file) and, after a lost connection, opens a new one, sends the hello and asks for the same file with
`offset` = bytes already received. It never accepts more bytes than the manifest's `size` and checks the
SHA-256 of the whole file at the end. A `bad_offset` or a hash mismatch means starting the file again from 0;
an `unknown_version` means the release was withdrawn.

## 7. Limits

| Limit | Value | Where |
|---|---|---|
| Frame | `len` 1..=65536 | Client Frame v1 |
| Data per `0xC1` | 65 522 bytes | `MAX_DATA_CHUNK` |
| JSON per `0xC0` | 65 528 bytes | `MAX_RESPONSE_CHUNK` |
| Assembled JSON answer (client side) | 8 MiB | `MAX_ASSEMBLED_RESPONSE` |
| Manifest file | 1 MiB | `client_update::MAX_MANIFEST_BYTES` |
| Signature file | 4 KiB | `client_update::MAX_SIGNATURE_BYTES` |
| Files of one manifest | 1 000, summing to at most 256 MiB | `client_update::{MAX_FILES, MAX_TOTAL_SIZE}` |
| Connections | `max_connections` (32) | kunlun-system |
| Concurrent downloads | `max_downloads` (4) over all connections | kunlun-system |
| Rate | `max_bytes_per_sec` (4 MiB/s) per connection | kunlun-system |
| Hello deadline | `handshake_timeout_ms` (10 s) | kunlun-system |
| Idle connection | `idle_timeout_ms` (60 s), not while streaming | kunlun-system |
| Per source address | gateway `[guard]`: 20 concurrent, 10 new per second | gateway |

## 8. Compatibility and Deployment Order

| Combination | Result |
|---|---|
| App with updates → gateway that predates `0x03` | The gateway treats `0x03` as a bad first frame: it closes without an answer and counts a source-IP failure; five within a minute block the address (trading logins included) for five minutes |
| App → gateway with `[client_update] enabled = false` | `0x83` 4004 `not_served`; not counted |
| App → gateway → kunlun-system unreachable or without the listener | `0x83` 6003 `system_unavailable`; not counted |
| Older App → any gateway | Unaffected: it never sends `0x03` |

Therefore: deploy kunlun-system (Middle Office host) first, then the gateway (Gateway host), and only then release an App that sends
`UpdateHello`. The App checks once per user action, without automatic retries, and limits its resume attempts.
`protocol_version` lets a later protocol be refused clearly (4005 `unsupported_protocol`) instead of misread.

## 9. Releases

### 9.1 Versions

Strict `MAJOR.MINOR.PATCH`: three decimal `u32` without leading zeros, no `v`, no pre-release or build suffix,
ordered by the three numbers (`kunlun_common::client_update::AppVersion`).

### 9.2 Directory layout

```text
<root>/                                    [client_update] root (./updates/trading-app)
  windows/
    0.0.2/                                 the whole package directory made by pack-client
      kunlun-trading-app.exe
      …                                    every other file of the package
      update-manifest.json                 the manifest
      update-manifest.json.minisig         its signature
    0.0.3/
      YANKED                               withdrawn (§9.4)
  macos/
    0.0.2/
      …
```

- `<platform>` is one of `[client_update] platforms` (`windows`, `macos`). The version directory's name is the
  strict version; the CPU architecture is not part of the path, the manifest's `targets` name it (one triple for
  Windows, both Apple triples for a universal macOS build).
- The manifest (`update-manifest.json`, `kunlun_common::client_update::UpdateManifest`) lists every file of the
  version with its `/`-separated relative path, size, lowercase SHA-256 and `exec` flag, plus `app`, `version`,
  `platform`, `targets`, `published_at`, `commit`, `entry`, `env_template` and optional `notes`. It never lists
  itself, its signature, or a protected path (`.env`, `ca.pem`, `certs/**/*.pem`, `logs/**`, `.update/**`).
- A directory must hold nothing the user's installation owns: no `.env`, no `ca.pem`, no certificates. A
  connection package (with an account, a CA and a filled `.env`) is never a release.

### 9.3 Signature

`update-manifest.json.minisig` is a minisign signature (Ed25519, pre-hashed `ED`) of the manifest's raw bytes,
made offline with the release key. Its trusted comment, covered by the global signature, names the release:

```text
kunlun-trading-app version=<MAJOR.MINOR.PATCH> platform=<platform>
```

Further `key=value` tokens are allowed and ignored. kunlun-system holds no public key: with
`require_signature = true` it requires the signature file to be present, well-formed and to name the manifest's
app, version and platform. The App verifies it with the public keys built into it (the release key and its
backup) and requires the same trusted comment, so a signature of another release, or an older manifest offered as
a newer version, is refused.

### 9.4 Catalog rules

A scan of `<root>/<platform>/` offers a version directory only when all of these hold:

1. Its name is a strict version; other names (`.incoming-0.0.3`, `0.0.3-rc1`, `old`) are ignored. Copying a
   release under a temporary name and renaming it when complete keeps a half-copied directory out of view.
2. It is a real directory (not a symbolic link) and holds no `YANKED` file. An empty `YANKED` file withdraws a
   version: it is no longer offered, `latest` falls back to the next lower version, and Apps already on the
   withdrawn version are not downgraded (a fix ships as a higher version). The directory stays for evidence and
   recovery.
3. `update-manifest.json` exists, is not a symbolic link, parses and passes every manifest rule, its `app` is
   `kunlun-trading-app`, and its `version` and `platform` equal the directory names.
4. Every listed file exists under the directory without passing through a symbolic link or junction, and has the
   listed size and SHA-256. An incomplete copy therefore never is offered.
5. With `require_signature = true` (the default), the signature file exists, is well-formed and names the
   release; without it a present signature file must still be well-formed and name the release.

Every directory that is not offered is listed with its reason by `GET /admin/client-update`, and each new reason is
logged once (`system.update: catalog.skip`). A missing root offers nothing (not an error); a root that cannot be
read answers hellos with 6000.

### 9.5 Rescans

- A hello rescans the root when the last scan is older than `[client_update] rescan_ms` (10 s; 0 = every hello),
  or when a served file was found changed; `POST /admin/client-update/rescan` on the Middle Office host's loopback administration
  interface rescans at once.
- A version's check (which hashes every file) is cached together with the size and modification time of its
  manifest, its signature and every listed file; a rescan stats those files and reuses the check while none of
  them changed. A directory that changes while it is being checked is skipped and checked again by the next scan.
- Scans run on a blocking thread, one at a time; concurrent hellos wait for the same scan.

## 10. What the App Checks

The server only carries releases; the App decides:

- TLS to the gateway with its own `ca.pem`; without certificate verification it checks but does not download.
- The manifest's SHA-256 equals the hello's `manifest_sha256`; the signature verifies with a built-in key; the
  trusted comment names the manifest's app, version and platform; the manifest's `version` is newer than the
  running one and its `targets` contain the running target.
- Each file: no more bytes than its `size`, then size and SHA-256 equal to the manifest's.
- Only paths of the manifest are written, never a protected path.
