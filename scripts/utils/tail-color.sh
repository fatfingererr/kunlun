#!/usr/bin/env bash
# Follow a kunlun log file with colors, optionally filtered by log level.
#
# Usage:
#   scripts/utils/tail-color.sh <log_path> [level]
#
#   level (optional, case-insensitive, default all):
#     trace  TRACE + DEBUG + INFO + WARN + ERROR + FATAL
#     debug  DEBUG + INFO + WARN + ERROR + FATAL
#     info   INFO + WARN + ERROR + FATAL
#     warn   WARN + ERROR + FATAL
#     error  ERROR + FATAL
#     fatal  FATAL only
#     all    every line (default)
#
# Equivalent to (where <abs_path> is resolved against the current directory):
#   tail -n +1 -F <abs_path> | awk -v min=<n> '<filter + color rules>'
#
# Filtering follows the line format written by common/src/logging.rs:
#   `<timestamp>  <LEVEL> <module>: <event> ...`
#   The level is always the second whitespace-separated field ($2). Only that
#   field is compared, so words such as "error" or "warn" inside a message never
#   cause a false match. When a level filter is active, lines without a
#   recognizable level are dropped.
#
# Output is line-buffered: awk calls fflush() after every line so matching lines
# show up immediately instead of waiting in the pipe buffer.
#
# Colors (first match wins):
#   FATAL  bright magenta (1;35)
#   ERROR  bright red     (1;31)
#   WARN   bright yellow  (1;33)
#   INFO   bright green   (1;32)
#   DEBUG  gray           (0;90)
#   TRACE  blue           (0;34)
#   other  unchanged
#
# `tail -F` follows the file by name and retries, so a missing, rotated or
# recreated log file is picked up again without restarting this script.

set -euo pipefail

usage() {
    echo "usage: $(basename "$0") <log_path> [trace|debug|info|warn|error|fatal|all]" >&2
    exit 1
}

if [[ $# -lt 1 || $# -gt 2 ]]; then
    usage
fi

input="$1"
if [[ "$input" = /* ]]; then
    target="$input"
else
    target="$(pwd)/$input"
fi

# Map the level threshold to the minimum sev() value (min < 0 disables filtering)
level="${2:-all}"
level="$(printf '%s' "$level" | tr '[:upper:]' '[:lower:]')"
case "$level" in
    trace)  min=0 ;;
    debug)  min=1 ;;
    info)   min=2 ;;
    warn)   min=3 ;;
    error)  min=4 ;;
    fatal)  min=5 ;;
    all|"") min=-1 ;;
    *)      echo "[tail-color] invalid level: $level" >&2; usage ;;
esac

if [[ "$min" -lt 0 ]]; then
    echo "[tail-color] following: $target (level=all)" >&2
else
    echo "[tail-color] following: $target (level>=$level)" >&2
fi

exec tail -n +1 -F "$target" \
    | awk -v min="$min" '
        function sev(l) {
            if (l == "TRACE") return 0
            if (l == "DEBUG") return 1
            if (l == "INFO")  return 2
            if (l == "WARN")  return 3
            if (l == "ERROR") return 4
            if (l == "FATAL") return 5
            return -1
        }
        { if (min >= 0 && sev($2) < min) next }
        /FATAL/ { print "\033[1;35m" $0 "\033[0m"; fflush(); next }
        /ERROR/ { print "\033[1;31m" $0 "\033[0m"; fflush(); next }
        /WARN/  { print "\033[1;33m" $0 "\033[0m"; fflush(); next }
        /INFO/  { print "\033[1;32m" $0 "\033[0m"; fflush(); next }
        /DEBUG/ { print "\033[0;90m" $0 "\033[0m"; fflush(); next }
        /TRACE/ { print "\033[0;34m" $0 "\033[0m"; fflush(); next }
                { print; fflush() }
    '
