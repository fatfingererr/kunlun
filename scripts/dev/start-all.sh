#!/usr/bin/env bash
# Start all kunlun services locally in C → B → A order (Linux/macOS).
#
#   Host C: kunlun-quote                       wait for 9130, 9131
#           kunlun-order                       wait for 9999
#   Host B: kunlun-system                      wait for 7777, 7778 (manager listener), 7779 (admin),
#                                              7780 (client-update listener)
#           launcher mode (default): system starts data → position → account → dispatch → reply
#                                    in order, then waits for 9110, 9111, 9120, 9121, 9101, 9102,
#                                    8080, 8081 (only with [dma] enabled = true in dispatch.toml),
#                                    and 4880
#           --separate: start data (9110/9111), position (9120/9121), account (9101), dispatch
#                       (9102/8080, and 8081 with DMA enabled), and reply (4880) individually;
#                       requires [launcher] enabled = false in system.toml
#   Host A: kunlun-gateway                     wait for 8888, 8889, 8890 (backup listeners)
#
# Each service writes stdout/stderr to <log-dir>/<svc>.log; the previous log is retained as <svc>.prev.log.
# In launcher mode, data, position, account, dispatch, and reply output is merged into system.log. PIDs go to <log-dir>/pids/.
# Stop services with scripts/dev/stop-all.sh.
# The working directory is fixed to the repository root, which anchors relative data/ and logs/ configuration paths.
#
# Usage: scripts/dev/start-all.sh [options]
#   --release            Use release binaries (default: debug)
#   --build              Run cargo build --workspace --bins without the desktop Apps (--exclude
#                        kunlun-trading-app --exclude kunlun-chan) before startup, with --features
#                        $KUNLUN_CARGO_FEATURES when it is set (comma- or space-separated, e.g.
#                        kunlun-quote/cn-vendor-sources)
#   --target-dir <dir>   Cargo target directory (default: $CARGO_TARGET_DIR, or ./target when unset)
#   --config-dir <dir>   Configuration directory (default: $KUNLUN_CONFIG_DIR, else configs/dev)
#   --log-dir <dir>      Log directory (default: logs)
#   --separate           Start data, position, account, dispatch, and reply individually without the system launcher
#   --timeout <sec>      Maximum wait per port (default: 60 seconds)
#   -h, --help           Show help
#
# Waited ports are the configs/dev defaults; update this script's port list when bind addresses change.
#
# Environment file: KUNLUN_ENV_FILE, otherwise <repo>/.env (template: .env.example), is
# loaded with `set -a` before the services start, so they inherit its host addresses, client
# secrets, and database settings. Without it the services fall back to loopback addresses,
# account stops at startup because KUNLUN_CLORDID_KEY is missing, and data stops because
# KUNLUN_DB_PASSWORD is missing. kunlun-system creates its first manager-app admin only
# from KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH. KUNLUN_CONFIG_DIR and KUNLUN_CARGO_FEATURES may come
# from the file too; the configuration directory in use is exported as KUNLUN_CONFIG_DIR.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"

PROFILE="debug"
DO_BUILD=0
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
CONFIG_DIR=""
LOG_DIR="logs"
SEPARATE=0
TIMEOUT_SEC=60

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --release) PROFILE="release" ;;
        --build) DO_BUILD=1 ;;
        --target-dir) TARGET_DIR="$2"; shift ;;
        --config-dir) CONFIG_DIR="$2"; shift ;;
        --log-dir) LOG_DIR="$2"; shift ;;
        --separate) SEPARATE=1 ;;
        --timeout) TIMEOUT_SEC="$2"; shift ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR dev.start msg="unknown option: $1"; usage; exit 2 ;;
    esac
    shift
done

cd "$REPO_ROOT"

# Load the env file into the environment the services inherit; variables the caller
# already set keep their values (the same precedence the services apply).
ENV_FILE="${KUNLUN_ENV_FILE:-$REPO_ROOT/.env}"
case "$ENV_FILE" in
    /*) ;;
    *) ENV_FILE="$REPO_ROOT/$ENV_FILE" ;;
esac
if [ -f "$ENV_FILE" ]; then
    ENV_PRESET=()
    for name in $(sed -nE 's/^[[:space:]]*(export[[:space:]]+)?([A-Za-z_][A-Za-z0-9_]*)=.*/\2/p' "$ENV_FILE"); do
        if [ -n "${!name+x}" ]; then
            ENV_PRESET+=("$name=${!name}")
        fi
    done
    set -a
    # shellcheck disable=SC1090
    . "$ENV_FILE"
    set +a
    for entry in ${ENV_PRESET[@]+"${ENV_PRESET[@]}"}; do
        export "$entry"
    done
    klog INFO dev.env file="$ENV_FILE" state=loaded kept_from_caller="${#ENV_PRESET[@]}"
else
    klog WARN dev.env file="$ENV_FILE" state=not_found hint="copy .env.example to .env and fill in the secrets"
fi

# --config-dir, else KUNLUN_CONFIG_DIR (caller or env file), else configs/dev; exported so that a
# configuration naming its files as ${KUNLUN_CONFIG_DIR}/... reads the same directory.
[ -n "$CONFIG_DIR" ] || CONFIG_DIR="${KUNLUN_CONFIG_DIR:-configs/dev}"
export KUNLUN_CONFIG_DIR="$CONFIG_DIR"

if [ "$DO_BUILD" -eq 1 ]; then
    build_args=(build --workspace --bins --exclude kunlun-trading-app --exclude kunlun-chan)
    [ "$PROFILE" = "release" ] && build_args+=(--release)
    features="$(printf '%s' "${KUNLUN_CARGO_FEATURES:-}" | tr ' ' ',' | tr -s ',' | sed 's/^,//; s/,$//')"
    [ -n "$features" ] && build_args+=(--features "$features")
    klog INFO dev.start step=build profile="$PROFILE" features="${features:--}"
    CARGO_TARGET_DIR="$TARGET_DIR" cargo "${build_args[@]}"
fi

BIN_DIR="$TARGET_DIR/$PROFILE"
PID_DIR="$LOG_DIR/pids"
mkdir -p "$LOG_DIR" "$PID_DIR"

for svc in quote order system gateway data position account dispatch reply; do
    if [ ! -x "$BIN_DIR/kunlun-$svc" ]; then
        klog ERROR dev.start msg="binary not found" path="$BIN_DIR/kunlun-$svc" hint="run with --build"
        exit 1
    fi
done

# ---------------------------------------------------------------- helpers

pid_alive() { kill -0 "$1" 2>/dev/null; }

# Check whether a process is already listening on a port without connecting; fall back to a connection test if ss/lsof is unavailable
port_listening() {
    local port="$1"
    if command -v ss >/dev/null 2>&1; then
        ss -ltn "sport = :$port" 2>/dev/null | tail -n +2 | grep -q .
    elif command -v lsof >/dev/null 2>&1; then
        lsof -nP -iTCP:"$port" -sTCP:LISTEN >/dev/null 2>&1
    else
        (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null
    fi
}

# Start one service: start_service <svc> <log-file>
start_service() {
    local svc="$1" log="$LOG_DIR/$2.log" pid_file="$PID_DIR/$1.pid"
    local config="$CONFIG_DIR/$svc/$svc.toml"
    if [ -f "$pid_file" ] && pid_alive "$(cat "$pid_file")"; then
        klog ERROR dev.start svc="$svc" pid="$(cat "$pid_file")" msg="already running; run stop-all.sh first"
        exit 1
    fi
    if [ ! -f "$config" ]; then
        klog ERROR dev.start svc="$svc" msg="config not found" path="$config"
        exit 1
    fi
    # Retain the previous log as <svc>.prev.log
    [ -f "$log" ] && mv -f "$log" "${log%.log}.prev.log"
    # setsid detaches from the current terminal process group so Ctrl+C does not terminate the service
    local launcher=(nohup)
    command -v setsid >/dev/null 2>&1 && launcher+=(setsid)
    "${launcher[@]}" "$BIN_DIR/kunlun-$svc" --config "$config" >"$log" 2>&1 </dev/null &
    echo $! >"$pid_file"
    klog INFO dev.start svc="$svc" pid="$!" log="$log"
}

# Wait for a port to enter LISTEN; fail if the service exits first: wait_port <svc> <port>
wait_port() {
    local svc="$1" port="$2" pid
    pid="$(cat "$PID_DIR/$svc.pid")"
    local deadline=$((SECONDS + TIMEOUT_SEC))
    while ! port_listening "$port"; do
        if ! pid_alive "$pid"; then
            klog ERROR dev.wait svc="$svc" port="$port" msg="process exited before listening"
            tail -n 20 "$LOG_DIR/$svc.log" 2>/dev/null || true
            exit 1
        fi
        if [ "$SECONDS" -ge "$deadline" ]; then
            klog ERROR dev.wait svc="$svc" port="$port" tmo_s="$TIMEOUT_SEC" msg="port not listening"
            exit 1
        fi
        sleep 0.2
    done
    klog INFO dev.wait svc="$svc" port="$port" st=listening
}

# Whether dispatch listens for DMA clients ([dma] enabled = true in dispatch.toml): its port 8081
# is checked and waited for only then.
dma_enabled() {
    local file="$CONFIG_DIR/dispatch/dispatch.toml"
    [ -f "$file" ] || return 1
    awk '
        /^[[:space:]]*\[/ { in_dma = ($0 ~ /^[[:space:]]*\[dma\][[:space:]]*(#.*)?$/); next }
        in_dma && /^[[:space:]]*enabled[[:space:]]*=/ {
            v = $0
            sub(/^[^=]*=[[:space:]]*/, "", v)
            sub(/[[:space:]]*(#.*)?$/, "", v)
            found = (v == "true")
        }
        END { exit found ? 0 : 1 }
    ' "$file"
}
DMA_PORTS=()
dma_enabled && DMA_PORTS=(8081)

# ---------------------------------------------------------------- preflight checks

ALL_PORTS=(9130 9131 9999 7777 7778 7779 7780 9110 9111 9120 9121 9101 9100 9102 8080 ${DMA_PORTS[@]+"${DMA_PORTS[@]}"} 7700 4880 8888 8889 8890)
for port in "${ALL_PORTS[@]}"; do
    if port_listening "$port"; then
        klog ERROR dev.start port="$port" msg="port already in use; stop the other process or run stop-all.sh"
        exit 1
    fi
done

klog INFO dev.start bin="$BIN_DIR" config="$CONFIG_DIR" log="$LOG_DIR" separate="$SEPARATE" dma="${DMA_PORTS[*]:-off}"
echo "$BIN_DIR" >"$PID_DIR/bin-dir"

# ---------------------------------------------------------------- host C
# quote first: order subscribes to it
start_service quote quote
wait_port quote 9130
wait_port quote 9131
start_service order order
wait_port order 9999

# ---------------------------------------------------------------- host B
start_service system system
wait_port system 7777
wait_port system 7778
wait_port system 7779
wait_port system 7780
if [ "$SEPARATE" -eq 1 ]; then
    # data first: account and dispatch report their audit records to it
    start_service data data
    wait_port data 9110
    wait_port data 9111
    # position before reply: reply copies every report to it
    start_service position position
    wait_port position 9120
    wait_port position 9121
    start_service account account
    wait_port account 9101
    start_service dispatch dispatch
    for port in 9102 8080 ${DMA_PORTS[@]+"${DMA_PORTS[@]}"}; do
        wait_port dispatch "$port"
    done
    start_service reply reply
    wait_port reply 4880
else
    # The launcher starts data → position → account → dispatch → reply in order and merges their output into system.log
    for port in 9110 9111 9120 9121 9101 9102 8080 ${DMA_PORTS[@]+"${DMA_PORTS[@]}"} 4880; do
        wait_port system "$port"
    done
fi

# ---------------------------------------------------------------- host A
start_service gateway gateway
for port in 8888 8889 8890; do
    wait_port gateway "$port"
done

cat <<EOF

All kunlun services are running (logs: $LOG_DIR/; PIDs: $PID_DIR/)
  Internet (through gateway over TLS):
    $BIN_DIR/kunlun-cli --account A0010000002 --ca logs/gateway-dev-ca.pem
  Passwords are the ones you hashed into .env (see .env.example).
  Trading App from source with this gateway's CA: scripts/dev/run-client.sh --profile dev
  Manager (kunlun-system K24 on 7778, direct from this host or through the gateway; the first
  admin's password is the one hashed into KUNLUN_SYSTEM_ADMIN_PASSWORD_HASH):
    $BIN_DIR/kunlun-cli manager --direct 127.0.0.1:7778 --user admin whoami
  system admin: http://127.0.0.1:7779/ready   http://127.0.0.1:7779/admin/launcher
  trading-App releases (K29 on 7780, root updates/trading-app): http://127.0.0.1:7779/admin/client-update
  dispatch admin: http://127.0.0.1:7700/ready   account admin: http://127.0.0.1:9100/ready
  data admin: http://127.0.0.1:9111/ready   position admin: http://127.0.0.1:9121/admin/pnl?level=total
  quote admin: http://127.0.0.1:9131/admin/subscriptions   http://127.0.0.1:9131/admin/schedule
  Stop: scripts/dev/stop-all.sh
EOF
