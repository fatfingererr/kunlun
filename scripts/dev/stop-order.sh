#!/usr/bin/env bash
# Stop kunlun-order (SIGTERM, then SIGKILL after the timeout). On SIGTERM order
# stops accepting requests and flushes its journal before exiting.
#
# Usage: scripts/dev/stop-order.sh [timeout_sec]

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

devctl_stop '[k]unlun-order --config' order "${1:-30}"
