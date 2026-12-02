# Gateway CA certificate

The App verifies the gateway with the certificate of the gateway's certificate authority (CA). The
installer and the portable package put it in this folder as `certs/ca.pem`, next to
`connection.env`, which tells the App where to look for it. Nothing about it can be set in the App
or in `.env`.

If the App says that the CA certificate cannot be found, cannot be used or has expired:

1. Ask your administrator for the CA certificate, or for a new installation package. Get it
   through a channel you trust, or confirm with the administrator, for example by phone, that the
   file you received is theirs. Whoever could swap this file could impersonate the gateway.
2. Save it in this `certs/` folder as `ca.pem` (installed App: in the installation folder, next to
   `kunlun-manager-app.exe`). Do not put it anywhere else and do not edit `connection.env`.
3. Click **Sign in** again; the App checks the certificate at every sign-in, so it does not need
   to be restarted.

The certificate is public and contains only `-----BEGIN CERTIFICATE-----` blocks. A file that also
contains a private key is not what you need: the App refuses it. Do not use or forward it, and tell
your administrator.
