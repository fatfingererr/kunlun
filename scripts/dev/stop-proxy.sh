#!/usr/bin/env bash
# Stop the proxy service group. kunlun-system receives SIGTERM and shuts down
# the children it launched in reverse order (reply, dispatch, account, position,
# data); any child still running afterwards is stopped directly, position after
# the others and data last.
#
# Usage: scripts/dev/stop-proxy.sh [timeout_sec]

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

TIMEOUT="${1:-30}"
devctl_stop '[k]unlun-system --config' system "$((TIMEOUT * 2))"
devctl_stop '[k]unlun-(account|dispatch|reply) --config' proxy-children "$TIMEOUT"
devctl_stop '[k]unlun-position --config' position "$TIMEOUT"
devctl_stop '[k]unlun-data --config' data "$TIMEOUT"
