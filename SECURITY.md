**English** | [简体中文](SECURITY.zh-CN.md)

# Security policy

## Supported versions

Security fixes are made on `master` and in the next release. Only the latest release and `master` are supported;
older releases receive no fixes. Kunlun is at version 0.x and is maintained by a single maintainer on a best-effort
basis.

## Reporting a vulnerability

Report vulnerabilities **only through GitHub's private vulnerability reporting**: on the repository's **Security**
tab, choose **Report a vulnerability** (<https://github.com/fatfingererr/kunlun/security/advisories/new>). Do not open
a public issue, pull request or discussion about it, and do not test against systems you do not run yourself.

Please include:

- the affected component (service, App, SDK, script) and version or commit;
- the configuration involved, with secrets removed;
- the steps to reproduce, and what an attacker gains;
- a proof of concept or a suggested fix, if you have one.

Reports are answered on a best-effort basis; there is no commitment to a response time. A confirmed vulnerability is
fixed in private, then published as a GitHub security advisory together with the release that fixes it, crediting the
reporter unless they prefer not to be named.

## Scope

In scope: the gateway and the client protocol, logins (trading and manager), dispatch's session handling, kunlun-system's
manager interface, the client and manager SDKs, the trading App and the manager App, the trading App's online update
(its signatures and installation), `kunlun-secret`, and the default configuration templates.

Out of scope: the correctness of simulated fills, prices or P&L (bugs, not vulnerabilities; Kunlun is a simulator,
see [DISCLAIMER.md](DISCLAIMER.md)); attacks that need access to the internal network the threat model below assumes
to be trusted; deployments that use the development options listed below; the third-party data sources a deployment
configures.

## Threat model

- **Only the gateway faces the Internet.** Clients connect to `kunlun-gateway` on port 8888 (and its backup ports 8889
  and 8890) over TLS, with the gateway's server certificate issued by a private CA that the clients trust. The gateway
  limits connections per source address and blocks an address after repeated failures (`[guard]`).
- **Internal links assume a trusted private network.** The links between the services (K2–K31) are plain TCP on the
  hosts' private network. Each listener accepts only the source addresses in its `allowed_peers` (order: the hosts of
  account and kunlun-system), and the hosts' firewalls admit only the expected peers ([deployment.md §3](docs/deployment.md#3-ports-and-firewall)).
- **DMA is off by default.** dispatch's DMA listener (`[dma]`, port 8081) does not run unless `enabled = true`, and is
  plain TCP unless `[dma.tls]` is enabled. Enable it only for DMA clients on a trusted network.
- **Administration HTTP interfaces are loopback only.** The services' `/health`, `/ready`, `/metrics` and `/admin/*`
  endpoints have no authentication and are bound to `127.0.0.1`; never bind them to another address.
- **Manager logins** (the manager App, `kunlun-cli manager`): argon2id password hashes; an unknown username is checked
  against a dummy hash. Failures are counted per username and source address: `[manager] max_failed_logins` failures
  lock that pair only, so nobody can lock a user out from another address. A source address that fails repeatedly,
  whatever the usernames, must wait between attempts (`source_backoff_after`, `source_backoff_ms`), and the gateway
  counts every manager login refused for its credentials toward blocking the address.
- **Trading logins** are delayed, never locked: argon2id hashes; an unknown account or one without a hash is checked
  against a dummy hash, so the answer time does not tell whether it exists; a wrong password gets the same answer
  whether the account is active or disabled, and only the right password learns that an account is disabled.
  Repeated failed logins of an account delay its next logins (dispatch `[login_backoff]`), and dispatch blocks source
  addresses whose logins fail repeatedly.
- **Secrets** (password hashes, the ClOrdID key, database passwords, the CA key, the update signing keys) never belong
  in the repository: host settings and secrets are in the git-ignored `.env`, created with `kunlun-secret`.

### Development options that must not be used in production

| Option | Effect |
|---|---|
| Cargo feature `dev-stub` of `kunlun-common` | An authenticator that accepts every login; no service enables it |
| `kunlun-cli --insecure-dev` | Skips the validation of the gateway's certificate |
| gateway `[tls] enabled = false` | Plain-text client connections |
| gateway `[tls] dev_self_signed = true` | A development certificate made at every start (`logs/gateway-dev-ca.pem`) when no fixed certificate is configured |
| The sample accounts of `configs/dev/clients.toml` | Public development accounts; production uses only accounts created in the manager App |
| order `fault_reject_every_n` above 0 | Fault injection: rejects one in every n order packets |

## Update signing keys

The trading App installs an online update only when its `update-manifest.json` carries a valid signature of one of the
two minisign (Ed25519) public keys compiled into it from `apps/kunlun-trading-app/update-keys/`:

| File | Key ID | Public key |
|---|---|---|
| `update.pub` (main key, signs every release) | `E67FF22971F8FE80` | `RWSA/vhxKfJ/5v6UY+W5S1NstWlHic8ZlbXK5BHugaQsoTP+aamnJXLD` |
| `update-backup.pub` (backup key, kept offline) | `9DC49016D357D0E6` | `RWTm0FfTFpDEnaUb8eKSv+Qs1ReUo2Pyx0DAwdtEtponLvVJTnnIyVc+` |

`kunlun-trading-app --update-keys` prints the keys an executable carries. To check a release yourself with
[minisign](https://jedisct1.github.io/minisign/), verify the manifest against its signature
`update-manifest.json.minisig`, then compare every file with the size and SHA-256 the manifest lists:

```bash
minisign -Vm update-manifest.json -p apps/kunlun-trading-app/update-keys/update.pub
minisign -Vm update-manifest.json -P RWSA/vhxKfJ/5v6UY+W5S1NstWlHic8ZlbXK5BHugaQsoTP+aamnJXLD
```

`kunlun-secret verify-update --pub <update.pub> <dir>` runs the same checks as the App on a whole release directory.
A fork that publishes its own releases generates its own keys with `kunlun-secret update-key generate` and replaces
both files ([docs/operations/release-trading-app.md](docs/operations/release-trading-app.md)).
