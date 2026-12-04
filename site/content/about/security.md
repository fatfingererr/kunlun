+++
title = "Security"
description = "How to report a vulnerability in Kunlun privately, what is in scope, and the threat model in short."
+++

This page is a summary. The policy in full is [`SECURITY.md`](https://github.com/fatfingererr/kunlun/blob/master/SECURITY.md) in the repository.

## Report a vulnerability privately {#reporting}

Report vulnerabilities **only through GitHub's private vulnerability reporting**: on the repository's **Security** tab choose **Report a vulnerability**, or open [the private report form](https://github.com/fatfingererr/kunlun/security/advisories/new). Do not open a public issue, pull request or discussion about it, and do not test against systems you do not run yourself.

Please include the affected component and version or commit, the configuration involved with secrets removed, the steps to reproduce and what an attacker gains, and a proof of concept or a suggested fix if you have one. Reports are answered on a best-effort basis; there is no commitment to a response time. A confirmed vulnerability is fixed in private, then published as a GitHub security advisory together with the release that fixes it, crediting the reporter unless the reporter prefers not to be named.

## Supported versions

Security fixes are made on `master` and in the next release. Only the latest release and `master` are supported. Kunlun is at version 0.x and has a single maintainer who works on a best-effort basis.

## Scope

In scope: the gateway and the client protocol, logins (trading and manager), dispatch's session handling, kunlun-system's manager interface, the client and manager SDKs, the trading App and the manager App, the trading App's online update (its signatures and installation), `kunlun-secret`, and the default configuration templates.

Out of scope: the correctness of simulated fills, prices or P&L (these are bugs, not vulnerabilities; Kunlun is a simulator), attacks that need access to the internal network the threat model assumes to be trusted, deployments that use the development options, and the third-party data sources a deployment configures.

## The threat model in short {#threat-model}

- **Only the gateway faces the Internet**, over TLS, with a server certificate issued by a private CA that the clients trust. It limits connections per source address and blocks an address after repeated failures.
- **Internal links assume a trusted private network.** Each internal listener accepts only the source addresses it is configured for, and the hosts' firewalls admit only the expected peers.
- **Administration HTTP interfaces are loopback only**, without authentication; never bind them to another address.
- **Manager logins** use argon2id password hashes and lock only a username and source address pair after repeated failures; **trading logins** are delayed, never locked, so nobody can lock an account out from another address.
- **Secrets** never belong in the repository: host settings and secrets live in a git-ignored `.env` created with `kunlun-secret`.
- **The trading App's updates** are installed only when the manifest carries a valid minisign signature of one of the two public keys compiled into the App.

## Development options that must not be used in production

The `dev-stub` authenticator, `kunlun-cli --insecure-dev`, a gateway without TLS or with a development certificate, the public sample accounts of `configs/dev/clients.toml`, and the order fault injection are for local development only.

## Related

- {{ link(to="about/disclaimer", text="Disclaimer") }}
- {{ link(to="about/contributing", text="Contributing") }}
