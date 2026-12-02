# Gateway CA certificate

The App and `kunlun-cli` verify the gateway with the certificate of the gateway's certificate
authority (CA). A package prepared by your operator contains it in this folder as `certs/ca.pem`; the
App finds it there by itself (`connection.env` next to the executable names where to look). The
server address and the CA certificate cannot be set in the login panel.

- Updates never change or remove `certs/ca.pem` (nor a `ca.pem` next to the executable): they
  replace only the App's own files.
- An installation from an older package may keep its CA certificate as `ca.pem` next to the
  executable. The App still finds it there, after `certs/ca.pem`.
- When the App says that it cannot find the CA certificate, or that the file cannot be used or has
  expired, ask your operator for a new `ca.pem` and save it in this folder as `ca.pem`. Get it through
  a channel you trust, or confirm with the operator, for example by phone, that the file you received
  is theirs: whoever could swap this file could impersonate the gateway. The next **Log in** uses it;
  the App need not be restarted.
- Do not put the certificate anywhere else: the App does not look there. For `kunlun-cli`, pass it as
  `--ca certs\ca.pem` (`--ca certs/ca.pem` on Linux and macOS).

The certificate is public and contains only `-----BEGIN CERTIFICATE-----` blocks. A file that also
contains a private key is not what you need: the App refuses it. Do not use or forward it, and tell
your operator.

The CA certificate stays valid when the gateway restarts or renews its server certificate. You only
need a new one when your operator announces a CA change, or when the App says the certificate expires
soon or has expired.
