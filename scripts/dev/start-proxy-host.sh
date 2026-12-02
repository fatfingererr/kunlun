#!/usr/bin/env bash
# Start the proxy host (role B of the two-host layout): kunlun-system, which launches data,
# position, account, dispatch and reply.
#
# Usage:
#   scripts/dev/start-proxy-host.sh [level] [--announce [minutes]] [--no-done] [--clean] [--no-update] [--no-build]
#
#   level               RUST_LOG for the services: info (default) | warn | error | fatal | debug | trace
#   --announce [min]    announce the maintenance to every client and manager before the stop
#                       (maintenance_upgrade, back in <min> minutes, 1 to 10080, default 5; ended
#                       when kunlun-system starts again), then wait for the lead
#                       (KUNLUN_ANNOUNCE_LEAD_S, default 5 s); once the ports listen, end what is
#                       left of the maintenance notices and announce maintenance_done for 10 minutes
#   --no-done           with --announce: no maintenance_done after the start
#   --clean             remove logs/ and data/ after the stop, before the start
#   --no-update         skip the git update and the rerun of the updated script
#   --no-build          skip cargo build
#
# Steps; the services keep running until step 4:
#   1. git update (prepare-host.sh proxy --no-build), then run the updated copy of this script
#      with --no-update, so the build list, start order and ports come from the revision just
#      checked out
#   2. build (prepare-host.sh proxy at nice 10). A failed build ends the script with nothing
#      announced or stopped; target/release may then hold old and new binaries side by side, so
#      fix the build and run again, never restart with --no-build after a failed build
#   3. with --announce: announce the maintenance (scripts/lib/announce.sh)
#   4. stop-proxy-host.sh
#   5. with --clean: remove logs/ and data/
#   6. start proxy and wait for its ports
#   7. with --announce, without --no-done: end the maintenance notices, announce maintenance_done
#   8. follow logs/proxy.log in color in the foreground
# The services are down from step 4 to step 6 only. The build replaces the binaries the running
# services were started from; the running processes keep their own copies, and the script warns
# when kunlun-system restarted one of its children during the build (that child then runs the
# new binary until step 4). A failed announcement only logs a warning.
# Pressing Ctrl+C only stops following the log; the services keep running.
#
# Typical use, outside trading hours:
#   screen -S proxy   then run: scripts/dev/start-proxy-host.sh --announce

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"
# shellcheck source=../lib/announce.sh
source "$REPO_ROOT/scripts/lib/announce.sh"

usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

ARGS=("$@")
LEVEL="info"
UPDATE=1
BUILD=1
CLEAN=0
ANNOUNCE=""
DONE=1
while [ $# -gt 0 ]; do
    case "$1" in
        info | warn | error | fatal | debug | trace | INFO | WARN | ERROR | FATAL | DEBUG | TRACE)
            LEVEL="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" ;;
        --announce)
            ANNOUNCE=5
            case "${2:-}" in
                '' | *[!0-9]*) ;;
                *) ANNOUNCE="$2"; shift ;;
            esac
            if ! announce_minutes_ok "$ANNOUNCE"; then
                klog ERROR dev.start msg="--announce takes 1 to 10080 minutes" value="$ANNOUNCE"
                exit 2
            fi
            ;;
        --no-done) DONE=0 ;;
        --clean) CLEAN=1 ;;
        --no-update) UPDATE=0 ;;
        --no-build) BUILD=0 ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR dev.start msg="unknown argument: $1"; usage; exit 2 ;;
    esac
    shift
done
export RUST_LOG="$LEVEL"

klog INFO dev.proxy-host.start rust.log="$RUST_LOG" announce="${ANNOUNCE:-off}" done="$DONE" clean="$CLEAN" \
    build="$BUILD" update="$UPDATE"
if [ -z "$ANNOUNCE" ] && [ "$DONE" -eq 0 ]; then
    klog WARN dev.start msg="--no-done has no effect without --announce"
fi

# 1. Update while the services keep running, then run the updated copy of this script.
if [ "$UPDATE" -eq 1 ]; then
    bash "$SCRIPT_DIR/prepare-host.sh" proxy --no-build
    exec bash "$SCRIPT_DIR/start-proxy-host.sh" ${ARGS[@]+"${ARGS[@]}"} --no-update
fi

# Process ids of kunlun-system's children (empty when it does not answer), to tell whether one
# was restarted, and so started from the new binary, while the build replaced them.
launcher_pids() {
    curl -fsS --max-time 2 "http://$ANNOUNCE_ADMIN/admin/launcher" 2>/dev/null \
        | grep -o '"pid":[0-9]*' | sed 's/.*://' | paste -sd ' ' - || true
}

# 2. Build while the services keep running.
if [ "$BUILD" -eq 1 ]; then
    PIDS_BEFORE="$(launcher_pids)"
    if ! nice -n 10 bash "$SCRIPT_DIR/prepare-host.sh" proxy --no-update; then
        klog ERROR dev.proxy-host.build msg="build failed; nothing was announced or stopped, the services run the previous build" \
            hint="fix the build and run this script again; never restart with --no-build after a failed build"
        exit 1
    fi
    PIDS_AFTER="$(launcher_pids)"
    if [ -n "$PIDS_BEFORE" ] && [ -n "$PIDS_AFTER" ] && [ "$PIDS_BEFORE" != "$PIDS_AFTER" ]; then
        klog WARN dev.proxy-host.build msg="kunlun-system restarted a child during the build; it runs the new binary until the restart below" \
            pids.before="$PIDS_BEFORE" pids.after="$PIDS_AFTER" hint="see GET http://$ANNOUNCE_ADMIN/admin/launcher"
    fi
fi

# 3. Announce, wait for the acknowledgment and the lead; 4. stop.
if [ -n "$ANNOUNCE" ]; then
    announce_before_stop "$ANNOUNCE"
fi
STOP_AT=$SECONDS
bash "$SCRIPT_DIR/stop-proxy-host.sh"

# 5. Clean only now that nothing runs.
if [ "$CLEAN" -eq 1 ]; then
    bash "$SCRIPT_DIR/prepare-host.sh" proxy --no-update --no-build --clean
fi

# 6. Start and wait for the ports; dispatch's DMA port 8081 only with [dma] enabled = true.
bash "$SCRIPT_DIR/start-proxy.sh"
PROXY_PORTS=(7777 7778 7779 7780 9110 9111 9120 9121 9101 9102 8080)
if devctl_dma_enabled; then
    PROXY_PORTS+=(8081)
fi
PROXY_PORTS+=(4880)
for port in "${PROXY_PORTS[@]}"; do
    devctl_wait_port "$port" proxy || true
done
klog INFO dev.proxy-host.start msg="services started" down.s="$((SECONDS - STOP_AT))"

# 7. End the maintenance notices and announce maintenance_done.
if [ -n "$ANNOUNCE" ] && [ "$DONE" -eq 1 ]; then
    announce_after_start
fi

cd "$REPO_ROOT"
mkdir -p "$KUNLUN_LOG_DIR"
touch "$KUNLUN_LOG_DIR/proxy.log"
exec "$REPO_ROOT/scripts/utils/tail-color.sh" "$KUNLUN_LOG_DIR/proxy.log"
