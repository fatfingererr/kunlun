# Update public keys

The trading App verifies every update against the signature of its `update-manifest.json`. The
public keys it accepts are compiled into the App from this folder by `build.rs`:

| File | Key |
|---|---|
| `update.pub` | Main key: signs every release |
| `update-backup.pub` | Backup key: kept offline in another place, used when the main key is lost |

Both are minisign public key files (Ed25519) as written by `kunlun-secret update-key generate`: an
`untrusted comment:` line followed by one base64 key line. They are public and committed with the
source, so every build from the same commit carries the same keys.

- Only `.pub` files belong here. The secret keys (`update.key`, `update-backup.key`) are encrypted
  with a password and kept offline; they are never copied into the repository (`.gitignore` ignores
  `*.key`). `update.key` stays in an offline folder of the Windows signing machine (`<signing-dir>`),
  next to the `update.pub` copied here; `update-backup.key` is kept in another offline place, never
  together with `update.key`. Creating, keeping and using them: `docs/deployment.md` §7.10 and the
  release runbook `docs/operations/release-trading-app.md`.
- A missing file leaves its key out; without both files the App has no update key and the build
  still succeeds. `kunlun-trading-app --update-keys` prints the key lines the executable carries, one
  per line, and nothing when it has none; a release package must not be built from an executable
  that prints nothing.
- A file that is not a minisign Ed25519 public key stops the build.
- Changing a key here changes which updates the next build accepts. Executables already installed
  keep the keys they were built with, so a new key reaches them only through an update signed with a
  key they already carry.
