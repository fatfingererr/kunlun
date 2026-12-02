# MySQL 8.4 test server (Docker Compose)

This directory holds a MySQL 8.4 test server for kunlun-data (database `kunlun`) and kunlun-quote (database
`kunlun_quote`), run with Docker Compose on any Linux host (Docker 24 and Compose v2.20 or newer). It is a **test**
setup: one container, a self-signed TLS certificate, no binary log, no replication.

| File | Purpose |
|---|---|
| `compose.yaml` | `mysql:8.4.13`, bound to `127.0.0.1:3306`, passwords from file secrets, health check, 1 GiB memory limit |
| `conf.d/kunlun.cnf` | Server settings: `utf8mb4`, UTC (`+00:00`), TLS required, no name resolution, no `LOAD DATA LOCAL`, conservative memory |
| `initdb/10-kunlun-test.sh` | First-start script: creates the `kunlun_test` database and account (TLS required, rights on `kunlun_test.*` only) |
| `initdb/20-kunlun-quote.sh` | First-start script: creates the `kunlun_quote` database and account (TLS required, rights on `kunlun_quote.*` only) and grants the `kunlun` account `SELECT` on `kunlun_quote.*` (bar pages read by kunlun-data) |

`secrets/` and `data/` are created on the host and are git-ignored; secrets never enter the repository.

In the commands below, `<db-host>` is the database host as the kunlun hosts reach it, `<user>` an ssh account on it,
and `<project-dir>` the Compose project directory there (for example `/srv/kunlun-mysql`).

## 1. Directory layout and permissions

```text
<project-dir>/                         0755   compose project directory
├── compose.yaml                       0644
├── conf.d/                            0755
│   └── kunlun.cnf                     0644   must not be world-writable (mysqld ignores it otherwise)
├── initdb/                            0755
│   ├── 10-kunlun-test.sh              0644   not executable: the entrypoint sources it
│   └── 20-kunlun-quote.sh             0644   not executable: the entrypoint sources it
├── secrets/                           0700 root:root
│   ├── mysql_root_password            0400 999:999
│   ├── mysql_kunlun_password          0400 999:999
│   ├── mysql_kunlun_test_password     0400 999:999
│   └── mysql_kunlun_quote_password    0400 999:999
└── data/                              0700   /var/lib/mysql; the entrypoint chowns it to 999 on first start
```

- MySQL runs as uid 999 inside the container. Compose file secrets are bind mounts, so the secret files must be
  readable by 999; the `secrets/` directory itself (root, 0700) keeps other accounts of the host out.
- Keep everything on a data volume with room to grow, not on a small system partition.

### 1.1 World-writable files

**mysqld silently ignores a world-writable configuration file** (`World-writable config file ... is ignored` in
the log), so the character set, the UTC time zone, and the TLS requirement would all be missing while the container
still starts normally. File systems or shares that grant everyone write access through ACLs (a permission string
ending in `+`, such as `-rwxrwxrwx+`) cause exactly that. After copying the files, set plain permissions:

```bash
cd <project-dir>
chmod 755 . conf.d initdb
chmod 700 data
chmod 644 compose.yaml conf.d/kunlun.cnf initdb/10-kunlun-test.sh initdb/20-kunlun-quote.sh
ls -la . conf.d initdb          # no permission string may end in '+'
```

Items created below a directory after this `chmod` do not inherit an ACL; still check `secrets/` once it exists
(§3).

### 1.2 Optional: btrfs copy-on-write

On btrfs, InnoDB files fragment under copy-on-write. Disable it on the **empty** `data/` directory before the first
start:

```bash
chattr +C data && lsattr -d data   # shows C
```

## 2. Copy the files to the database host

```bash
ssh <user>@<db-host> 'mkdir -p <project-dir>/conf.d <project-dir>/initdb <project-dir>/data'
scp deploy/mysql/compose.yaml <user>@<db-host>:<project-dir>/
scp deploy/mysql/conf.d/kunlun.cnf <user>@<db-host>:<project-dir>/conf.d/
scp deploy/mysql/initdb/10-kunlun-test.sh deploy/mysql/initdb/20-kunlun-quote.sh <user>@<db-host>:<project-dir>/initdb/
```

Copy the files with LF line endings, then apply the permissions of §1.1. A host without an SFTP server needs legacy
`scp -O`, or a plain `ssh` pipe (`ssh <user>@<db-host> 'cat > <file>' < <file>`). `docker compose config` only parses
the files, which checks them without starting anything.

## 3. Generate the secrets on the host

Generate the four passwords on the database host itself; they never pass through the repository or a chat. Each is
64 hexadecimal characters, which is safe inside SQL strings, URLs, and kunlun's `.env`:

```bash
cd <project-dir>
sudo install -d -m 700 -o root -g root secrets
for f in mysql_root_password mysql_kunlun_password mysql_kunlun_test_password mysql_kunlun_quote_password; do
  head -c 32 /dev/urandom | od -An -tx1 | tr -d ' \n' | sudo tee "secrets/$f" >/dev/null
  sudo chown 999:999 "secrets/$f"; sudo chmod 400 "secrets/$f"
done
ls -ld secrets          # drwx------ root root, no trailing '+'
sudo ls -l secrets      # four -r-------- 999 999 64 ... files, no trailing '+'
```

`kunlun-secret db-password` prints a value of the same form if you prefer to generate it elsewhere.
`secrets/mysql_kunlun_password` is the value of `KUNLUN_DB_PASSWORD` on the host of kunlun-data (§5), and
`secrets/mysql_kunlun_quote_password` the value of `KUNLUN_QUOTE_DB_PASSWORD` on the host of kunlun-quote (§5.1).

## 4. Start and verify

Make sure no container named `kunlun-mysql` exists yet. Where Docker needs root, prefix the commands with `sudo`
(and, since `sudo` resets `PATH`, call Docker by its full path when it is not in the default one).

```bash
cd <project-dir>
docker ps -a --format '{{.Names}}' | grep -x kunlun-mysql || echo "no conflict"

docker compose pull
docker compose up -d
docker compose ps                    # healthy within 60-90 s
docker logs --tail 80 kunlun-mysql   # "ready for connections" and the initdb script
docker logs kunlun-mysql 2>&1 | grep -i "world-writable" && echo "kunlun.cnf was ignored: see 1.1"

# Server settings; the root password is read inside the container and never appears on the host's command line.
docker exec -it kunlun-mysql sh -c 'exec mysql -uroot -p"$(cat /run/secrets/mysql_root_password)" -e "
  SELECT VERSION(), @@character_set_server, @@collation_server, @@time_zone, @@require_secure_transport;
  SHOW DATABASES;
  SELECT user, host, plugin, ssl_type FROM mysql.user WHERE user LIKE \"kunlun%\" OR user = \"root\";
  SHOW GRANTS FOR \"kunlun\"@\"%\";"'

ss -ltn | grep 3306                  # only 127.0.0.1:3306
```

Expected: version `8.4.13`, `utf8mb4` / `utf8mb4_0900_ai_ci`, `@@time_zone = +00:00`,
`@@require_secure_transport = 1`, databases `kunlun`, `kunlun_quote`, and `kunlun_test`, the accounts
`root@localhost`, `kunlun@%`, `kunlun_quote@%`, `kunlun_test@%` (plugin `caching_sha2_password`), and among the
grants of `kunlun@%` a `GRANT SELECT ON kunlun_quote.*`. **If `@@time_zone` is `SYSTEM` or
`@@require_secure_transport` is `0`, `kunlun.cnf` was ignored** (§1.1): fix the permissions and run
`docker compose restart`.

The official image initializes only an empty `data/` directory: it creates `kunlun` with full rights on
`kunlun.*` and runs `initdb/` once. Changing the secrets later does not change existing accounts.

### 4.1 Network reachability

The port is published on `127.0.0.1:3306` only, so nothing outside the host reaches it directly. Make it reachable
for the kunlun hosts through a private path you control: an ssh tunnel, a VPN whose client on the database host
forwards to its loopback, or a `ports:` entry bound to a private interface address together with a firewall rule
that admits only the kunlun hosts. When a forwarder delivers the connections from a local address, MySQL's
`user@host` restrictions cannot tell the clients apart, and access control rests on the password, TLS, and the
network's own access rules.

From a kunlun host:

```bash
nc -zv <db-host> 3306                                            # Linux, macOS
```

```powershell
Test-NetConnection -ComputerName <db-host> -Port 3306     # TcpTestSucceeded : True
```

### 4.2 Compose 2.20 compatibility

`compose.yaml` avoids syntax newer than Compose v2.20 and Docker 24: no `env_file` entries with `required:`, and no
`healthcheck.start_interval`. Keep it that way when editing; `docker-compose.dev.yml` in the repository root uses
newer syntax and does not run on hosts with these older versions.

### 4.3 Adding kunlun_quote to an initialized server

A server initialized before `initdb/20-kunlun-quote.sh` existed has no `kunlun_quote` database. Copy the script and
`compose.yaml` (§2), create `secrets/mysql_kunlun_quote_password` like the others (§3), recreate the
container so it mounts that secret (`docker compose up -d`), and run the same statements once by hand; both
passwords are read inside the container:

```bash
docker exec -it kunlun-mysql sh -c 'exec mysql -uroot -p"$(cat /run/secrets/mysql_root_password)" -e "
  CREATE DATABASE IF NOT EXISTS kunlun_quote CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci;
  CREATE USER IF NOT EXISTS \"kunlun_quote\"@\"%\" IDENTIFIED BY \"$(cat /run/secrets/mysql_kunlun_quote_password)\" REQUIRE SSL;
  GRANT ALL PRIVILEGES ON kunlun_quote.* TO \"kunlun_quote\"@\"%\";
  GRANT SELECT ON kunlun_quote.* TO \"kunlun\"@\"%\";"'
```

The statements are idempotent. `kunlun_quote` can reach only `kunlun_quote.*`; `kunlun` keeps its rights on `kunlun.*`
and may only read `kunlun_quote.*`.

## 5. Connect kunlun-data

On the kunlun host, put the connection into the git-ignored `.env` (template `.env.example`):

```dotenv
KUNLUN_DB_BACKEND=mysql
KUNLUN_DB_HOST=<db-host>
KUNLUN_DB_PORT=3306
KUNLUN_DB_NAME=kunlun
KUNLUN_DB_USER=kunlun
KUNLUN_DB_PASSWORD='<contents of secrets/mysql_kunlun_password>'
KUNLUN_DB_SSL_MODE=required
```

Then check the connection:

```bash
kunlun-data db-check --config configs/dev/data/data.toml
```

It prints the server version, `character_set_server` (`utf8mb4`), `time_zone` (`+00:00`),
`require_secure_transport` (`1`), the TLS version and cipher of its connection, and the migration status, and
exits with 0 when kunlun-data can run against the database. kunlun-data applies its migrations to `kunlun` at
startup. `ssl_mode = required` is mandatory here: the server refuses unencrypted connections, and kunlun-data
completes `caching_sha2_password` logins only over TLS.

kunlun-data also serves the gateway's bar pages from kunlun-quote's bars: with `[bars] source = "mysql_cross_db"`
it reads `kunlun_quote.quote_cna_bar` through its own connection, using the `SELECT` grant of §4. Its `/ready` shows
`"bars": {"source": "mysql_cross_db", "ok": true, "schema_version": 2}` once kunlun-quote has created its tables
there (§5.1).

### 5.1 Connect kunlun-quote

On the host of kunlun-quote (the order host), put its own connection into that host's `.env`:

```dotenv
KUNLUN_QUOTE_DB_BACKEND=mysql
KUNLUN_QUOTE_DB_HOST=<db-host>
KUNLUN_QUOTE_DB_PORT=3306
KUNLUN_QUOTE_DB_NAME=kunlun_quote
KUNLUN_QUOTE_DB_USER=kunlun_quote
KUNLUN_QUOTE_DB_PASSWORD='<contents of secrets/mysql_kunlun_quote_password>'
KUNLUN_QUOTE_DB_SSL_MODE=required
```

Check it, and copy what kunlun-quote stored in its local SQLite file so far (subscriptions, subscribers, bars) into
MySQL, with the service stopped:

```bash
kunlun-quote db-check --config configs/dev/quote/quote.toml       # 0 when the service can run against it
kunlun-quote db-copy --config configs/dev/quote/quote.toml        # repeatable; reads [database] sqlite_path
```

kunlun-quote applies its migrations to `kunlun_quote` at startup and records them in `_quote_migrations`, apart from
kunlun-data's `_sqlx_migrations`. While MySQL is unreachable it keeps serving and writes to its local buffer
(`KUNLUN_QUOTE_DB_BUFFER_PATH`), which it replays when the server is back.

## 6. Run the MySQL tests

The `#[ignore]` MySQL tests of kunlun-data use the `kunlun_test` database and account and empty its tables
before each check. Set the URL in the shell only, never in a file:

```bash
KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<db-host>:3306/kunlun_test?ssl-mode=required' \
  cargo test -p kunlun-data --test mysql -- --include-ignored
```

```powershell
$env:KUNLUN_TEST_MYSQL_URL = 'mysql://kunlun_test:<password>@<db-host>:3306/kunlun_test?ssl-mode=required'
cargo test -p kunlun-data --test mysql -- --include-ignored
```

`<password>` is the contents of `secrets/mysql_kunlun_test_password`. Write throughput against the server:
`cargo test -p kunlun-data --test throughput -- --ignored --nocapture mysql`.

The MySQL tests of kunlun-quote (its store, migrations, buffer replay) and kunlun-data's bar pages read across
databases can use the same `kunlun_test` database; each creates and empties only its own tables:

```bash
KUNLUN_QUOTE_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<db-host>:3306/kunlun_test?ssl-mode=required' \
  cargo test -p kunlun-quote --test mysql -- --include-ignored mysql
KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<db-host>:3306/kunlun_test?ssl-mode=required' \
  cargo test -p kunlun-data --test bars_query -- --include-ignored mysql
```

## 7. Security notes

- **Secrets stay on the database host**: the repository holds only `compose.yaml` and settings without passwords;
  the secret files exist only under `secrets/`, and the kunlun password only in the kunlun host's `.env`.
- **Exposure**: bound to loopback, no port forwarding on any router. Whatever path makes port 3306 reachable
  (§4.1) decides who can reach it: before the database holds real client or trading data, or before kunlun connects
  across networks, limit that path to the kunlun hosts.
- **Encryption**: `require_secure_transport = ON`; clients use `ssl-mode=required`. Against man-in-the-middle
  attacks use `verify_ca` with the `ca.pem` the container generated in `data/`.
- **Least privilege**: `root` can log in only inside the container; `kunlun` has rights on `kunlun.*` (and may read
  `kunlun_quote.*`), `kunlun_quote` on `kunlun_quote.*`, and `kunlun_test` on `kunlun_test.*` only. In production,
  split the migration (DDL) account from the service (DML) account and set `[database] run_migrations = false` for
  the service.
- **Docker access**: keep `sudo` with a password for Docker; do not loosen `docker.sock` permissions or make
  `sudo` passwordless for it (both amount to root).
- **Image**: only the official `mysql` image, pinned to a patch release; read the release notes before an upgrade.
- **Logs**: the container log rotates at 10 MB × 3 files.

## 8. Troubleshooting

| Symptom | Cause | Fix |
|---|---|---|
| `docker: command not found` over SSH or with `sudo` | The non-interactive or `sudo` `PATH` lacks Docker's directory | Call Docker by its full path (`command -v docker` in a login shell shows it) |
| `permission denied ... docker.sock` | Docker needs root | `sudo docker ...` |
| Compose parse error on `env_file` or `start_interval` | Syntax newer than Compose 2.20 | Keep the syntax of this `compose.yaml` |
| Container restarts; log shows `Permission denied` on a secret | Secret not readable by uid 999 | `sudo chown 999:999 secrets/* && sudo chmod 400 secrets/*` |
| `@@time_zone` is `SYSTEM`, `@@require_secure_transport` is `0`, character set not `utf8mb4` | `kunlun.cnf` is world-writable and ignored | §1.1, then `compose restart` |
| New files show `-rwxrwxrwx+` | An ACL inherited from the directory | `chmod` the file or directory |
| kunlun-data: `RSA auth backend disabled` | Connection without TLS | `KUNLUN_DB_SSL_MODE=required` |
| kunlun-data: `Connections using insecure transport are prohibited` | `ssl_mode = disabled` | `KUNLUN_DB_SSL_MODE=required` |
| Reachable on the database host but not from a kunlun host | The path of §4.1 is down or does not admit that host | Check the tunnel, VPN or firewall rule for `tcp:3306` |
| `scp` fails mentioning `sftp-server` | No SFTP server on the database host | `scp -O` or `ssh ... 'cat > file' < file` |
| Slow writes, fragmented `data/` | btrfs copy-on-write | Recreate with `chattr +C` on an empty `data/` |

## 9. Backup, upgrade, reset, removal

```bash
# Backup of the kunlun and kunlun_quote databases (the root password is read inside the container)
docker exec kunlun-mysql sh -c 'exec mysqldump --single-transaction --databases kunlun kunlun_quote -uroot -p"$(cat /run/secrets/mysql_root_password)"' \
  > <backup-dir>/kunlun-$(date -u +%Y%m%d).sql
```

- **Upgrade**: change `image:` to the new 8.4.x release, then `compose pull && compose up -d`. Try a new major
  version against `kunlun_test` first.
- **Reset**: `compose down`, empty `data/`, `compose up -d`; initialization and `initdb/` run again.
- **Removal**: `compose down`, delete the project directory, `docker image rm mysql:8.4.13`.

## Note: NAS appliances and VPN access

The setup also runs on NAS appliances with a Docker package. Such systems often keep Docker outside the default
`PATH` (call it by its full path under `sudo`), lack an SFTP server (`scp -O`), and put ACLs on shared folders that
make every new file world-writable (§1.1); use a project directory on the data volume. When the kunlun hosts reach
the NAS through a VPN whose client forwards connections to the NAS loopback, the published loopback port is enough,
and the VPN's access rules should admit only the kunlun hosts on `tcp:3306`.
