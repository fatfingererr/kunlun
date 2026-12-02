#!/usr/bin/env bash
# Stop kunlun-quote (SIGTERM, then SIGKILL after the timeout). On SIGTERM quote stops answering,
# finishes the fetch in flight and tells its subscribers it is shutting down; the subscriptions
# themselves are declared again by the subscribers when it is back.
#
# Usage: scripts/dev/stop-quote.sh [timeout_sec]

set -uo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

devctl_stop '[k]unlun-quote --config' quote "${1:-30}"
