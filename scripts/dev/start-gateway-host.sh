#!/usr/bin/env bash
# Start the gateway host (roles A and C of the two-host layout): kunlun-quote, kunlun-order and
# kunlun-gateway.
#
# Usage:
#   scripts/dev/start-gateway-host.sh [level] [--clean] [--no-update] [--no-build]
#
#   level        RUST_LOG for the services: info (default) | warn | error | fatal | debug | trace
#   --clean      remove logs/ and data/ after the stop, before the start
#   --no-update  skip the git update and the rerun of the updated script
#   --no-build   skip cargo build
#
# Steps; the services keep running until step 3:
#   1. git update (prepare-host.sh gateway --no-build), then run the updated copy of this script
#      with --no-update, so the build list, start order and ports come from the revision just
#      checked out
#   2. build (prepare-host.sh gateway at nice 10). A failed build ends the script with nothing
#      stopped; target/release may then hold old and new binaries side by side, so fix the build
#      and run again, never restart with --no-build after a failed build
#   3. stop-gateway-host.sh
#   4. with --clean: remove logs/ and data/
#   5. start quote -> start order -> start gateway, waiting for their ports
#   6. follow logs/gateway.log in color in the foreground
# The services are down from step 3 to step 5 only.
# Pressing Ctrl+C only stops following the log; the services keep running.
#
# The gateway host runs no kunlun-system, so it cannot announce its own restart: announce it on
# the proxy host before step 3 and end it once the gateway host's ports listen
# (scripts/dev/announce.ps1 -Target <proxy-host target> from Windows; the steps are in
# docs/operations/release-trading-app.md).
#
# Typical use, one screen per service:
#   screen -S gateway   then run: scripts/dev/start-gateway-host.sh
#   screen -S order     then run: scripts/utils/tail-color.sh logs/order.log
#   screen -S quote     then run: scripts/utils/tail-color.sh logs/quote.log

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

ARGS=("$@")
LEVEL="info"
UPDATE=1
BUILD=1
CLEAN=0
while [ $# -gt 0 ]; do
    case "$1" in
        info | warn | error | fatal | debug | trace | INFO | WARN | ERROR | FATAL | DEBUG | TRACE)
            LEVEL="$(printf '%s' "$1" | tr '[:upper:]' '[:lower:]')" ;;
        --clean) CLEAN=1 ;;
        --no-update) UPDATE=0 ;;
        --no-build) BUILD=0 ;;
        --announce | --no-done)
            klog ERROR dev.start msg="the gateway host runs no kunlun-system: announce on the proxy host (scripts/dev/announce.ps1 -Target <proxy-host target>)" arg="$1"
            exit 2 ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR dev.start msg="unknown argument: $1"; usage; exit 2 ;;
    esac
    shift
done
export RUST_LOG="$LEVEL"

klog INFO dev.gateway-host.start rust.log="$RUST_LOG" clean="$CLEAN" build="$BUILD" update="$UPDATE"

# 1. Update while the services keep running, then run the updated copy of this script.
if [ "$UPDATE" -eq 1 ]; then
    bash "$SCRIPT_DIR/prepare-host.sh" gateway --no-build
    exec bash "$SCRIPT_DIR/start-gateway-host.sh" ${ARGS[@]+"${ARGS[@]}"} --no-update
fi

# 2. Build while the services keep running.
if [ "$BUILD" -eq 1 ]; then
    if ! nice -n 10 bash "$SCRIPT_DIR/prepare-host.sh" gateway --no-update; then
        klog ERROR dev.gateway-host.build msg="build failed; nothing was stopped, the services run the previous build" \
            hint="fix the build and run this script again; never restart with --no-build after a failed build"
        exit 1
    fi
fi

# 3. Stop.
STOP_AT=$SECONDS
bash "$SCRIPT_DIR/stop-gateway-host.sh"

# 4. Clean only now that nothing runs.
if [ "$CLEAN" -eq 1 ]; then
    bash "$SCRIPT_DIR/prepare-host.sh" gateway --no-update --no-build --clean
fi

# 5. Start; quote first: order and the gateway subscribe to it.
bash "$SCRIPT_DIR/start-quote.sh"
devctl_wait_port 9130 quote || true
bash "$SCRIPT_DIR/start-order.sh"
devctl_wait_port 9999 order || true
bash "$SCRIPT_DIR/start-gateway.sh"
for port in 8888 8889 8890; do
    devctl_wait_port "$port" gateway || true
done
klog INFO dev.gateway-host.start msg="services started" down.s="$((SECONDS - STOP_AT))"

cd "$REPO_ROOT"
mkdir -p "$KUNLUN_LOG_DIR"
touch "$KUNLUN_LOG_DIR/gateway.log"
exec "$REPO_ROOT/scripts/utils/tail-color.sh" "$KUNLUN_LOG_DIR/gateway.log"
