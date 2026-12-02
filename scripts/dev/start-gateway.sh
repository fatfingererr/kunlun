#!/usr/bin/env bash
# Start kunlun-gateway in the background; output is appended to logs/gateway.log.
#
# Usage: scripts/dev/start-gateway.sh
# View the log in color: scripts/utils/tail-color.sh logs/gateway.log

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

devctl_start gateway
