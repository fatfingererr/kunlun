#!/usr/bin/env bash
# Stop kunlun services started by scripts/dev/start-all.sh (Linux/macOS), in A → B → C order.
#
#   gateway → (reply → dispatch → account → position → data in --separate mode) → system → order → quote
#
# Send SIGTERM first so each service can stop intake, drain, flush to disk, and shut down gracefully; send SIGKILL only after timeout.
# On SIGTERM, system terminates launcher-managed children in reply → dispatch → account → position → data order.
# data stops last so it can store the audit records the other services flush while stopping.
# Finally, check the bin directory for any remaining kunlun processes.
#
# The gateway stops first, so nothing the other services send on their way down (dispatch's
# ServiceShutdown) reaches the clients; --announce tells them before anything stops
# (kunlun-system announce on this host, scripts/lib/announce.sh).
#
# Usage: scripts/dev/stop-all.sh [options]
#   --log-dir <dir>    Log directory used by start-all.sh (default: logs; PID files are in <dir>/pids/)
#   --timeout <sec>    Maximum graceful-shutdown wait per service (default: 30; doubled for system)
#   --announce [min]   Announce the maintenance to every client and manager first (maintenance_upgrade,
#                      back in <min> minutes, 1 to 10080, default 5; ended when kunlun-system starts
#                      again), wait for the acknowledgment and the lead (KUNLUN_ANNOUNCE_LEAD_S, default
#                      5 s), then stop; no maintenance_done follows
#   -h, --help         Show help

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/announce.sh
source "$REPO_ROOT/scripts/lib/announce.sh"

LOG_DIR="logs"
TIMEOUT_SEC=30
ANNOUNCE=""

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --log-dir) LOG_DIR="$2"; shift ;;
        --timeout) TIMEOUT_SEC="$2"; shift ;;
        --announce)
            ANNOUNCE=5
            case "${2:-}" in
                '' | *[!0-9]*) ;;
                *) ANNOUNCE="$2"; shift ;;
            esac
            if ! announce_minutes_ok "$ANNOUNCE"; then
                klog ERROR dev.stop msg="--announce takes 1 to 10080 minutes" value="$ANNOUNCE"
                exit 2
            fi
            ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR dev.stop msg="unknown option: $1"; usage; exit 2 ;;
    esac
    shift
done

cd "$REPO_ROOT"
PID_DIR="$LOG_DIR/pids"

pid_alive() { kill -0 "$1" 2>/dev/null; }

# stop_service <svc> <timeout_sec>
stop_service() {
    local svc="$1" tmo="$2" pid_file="$PID_DIR/$1.pid" pid
    [ -f "$pid_file" ] || return 0
    pid="$(cat "$pid_file")"
    if ! pid_alive "$pid"; then
        rm -f "$pid_file"
        return 0
    fi
    klog INFO dev.stop svc="$svc" pid="$pid" sig=TERM
    kill -TERM "$pid" 2>/dev/null || true
    local deadline=$((SECONDS + tmo))
    while pid_alive "$pid"; do
        if [ "$SECONDS" -ge "$deadline" ]; then
            klog WARN dev.stop svc="$svc" pid="$pid" tmo_s="$tmo" sig=KILL
            kill -KILL "$pid" 2>/dev/null || true
            break
        fi
        sleep 0.2
    done
    rm -f "$pid_file"
    klog INFO dev.stop svc="$svc" st=stopped
}

BIN_DIR=""
[ -f "$PID_DIR/bin-dir" ] && BIN_DIR="$(cat "$PID_DIR/bin-dir")"

# Remaining processes: named services still running from the bin directory, such as launcher children after system is force-terminated
# stop_leftovers <msg> <svc>...
stop_leftovers() {
    local msg="$1"
    shift
    [ -n "$BIN_DIR" ] && command -v pgrep >/dev/null 2>&1 || return 0
    local svc pid
    for svc in "$@"; do
        for pid in $(pgrep -f "^$BIN_DIR/kunlun-$svc( |$)" || true); do
            klog WARN dev.stop svc="$svc" pid="$pid" msg="$msg" sig=TERM
            kill -TERM "$pid" 2>/dev/null || true
        done
    done
}

# Announce while the gateway still relays to the clients; the CLI comes from the bin directory
# start-all.sh used
if [ -n "$ANNOUNCE" ]; then
    KUNLUN_BIN_DIR="${BIN_DIR:-${KUNLUN_BIN_DIR:-target/release}}" announce_before_stop "$ANNOUNCE"
fi

# Host A
stop_service gateway "$TIMEOUT_SEC"
# Host B (each service has a PID file in --separate mode; system terminates children in launcher mode)
stop_service reply "$TIMEOUT_SEC"
stop_service dispatch "$TIMEOUT_SEC"
stop_service account "$TIMEOUT_SEC"
stop_service position "$TIMEOUT_SEC"
stop_service data "$TIMEOUT_SEC"
stop_service system "$((TIMEOUT_SEC * 2))"
stop_leftovers "launcher child still running" reply dispatch account position data
# Host C
stop_service order "$TIMEOUT_SEC"
stop_service quote "$TIMEOUT_SEC"
stop_leftovers "leftover process" gateway reply dispatch account position data system order quote
rm -f "$PID_DIR/bin-dir"

klog INFO dev.stop st=done
