#!/usr/bin/env bash
# Start the proxy service group in the background: kunlun-system, whose launcher
# then starts data, position, account, dispatch and reply in that order. Output of
# all six is appended to logs/proxy.log.
#
# Usage: scripts/dev/start-proxy.sh
# View the log in color: scripts/utils/tail-color.sh logs/proxy.log

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

devctl_start system proxy
