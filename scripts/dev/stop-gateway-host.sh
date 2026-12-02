#!/usr/bin/env bash
# Stop the gateway host (roles A and C of the two-host layout): kunlun-gateway first, then
# kunlun-order, then kunlun-quote.
#
# Usage: scripts/dev/stop-gateway-host.sh
#
# Clients see nothing before their connections close: the gateway host runs no kunlun-system, so
# announce the stop on the proxy host first (scripts/dev/announce.ps1 -Target <proxy-host target>
# from Windows, which also waits for the lead) and end the notice once the gateway host is back
# (announce.ps1 -Target <proxy-host target> -Done).

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

bash "$SCRIPT_DIR/stop-gateway.sh"
bash "$SCRIPT_DIR/stop-order.sh"
bash "$SCRIPT_DIR/stop-quote.sh"
klog INFO dev.gateway-host.stop msg="gateway host service group stopped"
