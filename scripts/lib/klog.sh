#!/usr/bin/env bash
# klog: single-line structured logging for scripts, aligned with service tracing output for unified grep searches.
#
#   YYYY-MM-DDTHH:MM:SS.ffffffZ  INFO dev.start: svc=order pid=48213 port=9999
#   |________ UTC timestamp ________| |level| |namespace| |__ key=value __|
#
# - Timestamps are always UTC, matching default service logs. GNU date emits microseconds; other platforms emit whole seconds.
# - Levels are INFO/WARN/ERROR, right-aligned to five columns.
# - Namespaces use <script>.<step>, for example dev.start, dev.stop, or release.pack.
# - Enclose values containing spaces in double quotes, for example msg="port still bound".
#
# Usage:
#   source "$(dirname "$0")/../lib/klog.sh"
#   klog INFO dev.start svc=order port=9999

klog() {
    local lvl="$1" ns="$2"
    shift 2
    local ts
    ts="$(date -u +%Y-%m-%dT%H:%M:%S.%6NZ 2>/dev/null)"
    case "$ts" in
        *N* | "") ts="$(date -u +%Y-%m-%dT%H:%M:%SZ)" ;;
    esac
    printf '%s %5s %s: %s\n' "$ts" "$lvl" "$ns" "$*"
}
