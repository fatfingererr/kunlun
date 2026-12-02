#!/usr/bin/env bash
# Stop the proxy host (role B of the two-host layout): kunlun-system and the services it launched.
#
# Usage: scripts/dev/stop-proxy-host.sh [--announce [minutes]]
#
#   --announce [min]  announce the maintenance to every client and manager first
#                     (maintenance_upgrade, back in <min> minutes, 1 to 10080, default 5; ended
#                     when kunlun-system starts again), wait for the acknowledgment and the lead
#                     (KUNLUN_ANNOUNCE_LEAD_S, default 5 s), then stop. No maintenance_done
#                     follows; start-proxy-host.sh --announce sends one after its own start.

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"
# shellcheck source=../lib/announce.sh
source "$REPO_ROOT/scripts/lib/announce.sh"

usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

ANNOUNCE=""
while [ $# -gt 0 ]; do
    case "$1" in
        --announce)
            ANNOUNCE=5
            case "${2:-}" in
                '' | *[!0-9]*) ;;
                *) ANNOUNCE="$2"; shift ;;
            esac
            if ! announce_minutes_ok "$ANNOUNCE"; then
                klog ERROR dev.proxy-host.stop msg="--announce takes 1 to 10080 minutes" value="$ANNOUNCE"
                exit 2
            fi
            ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR dev.proxy-host.stop msg="unknown argument: $1"; usage; exit 2 ;;
    esac
    shift
done

if [ -n "$ANNOUNCE" ]; then
    announce_before_stop "$ANNOUNCE"
fi
bash "$SCRIPT_DIR/stop-proxy.sh"
klog INFO dev.proxy-host.stop msg="proxy host service group stopped"
