#!/usr/bin/env bash
# Print the body of one version's section of CHANGELOG.md (Linux/macOS).
#
# The section starts after the heading "## [X.Y.Z] - YYYY-MM-DD" and ends before the next "## " heading (or at the
# end of the file). The heading itself is not printed, and blank lines at the start and at the end of the body are
# left out. The version is compared as plain text, so X.Y.Z-rc.1 and the like work too. The release workflow puts
# this text first in the release notes. Runs under bash 3.2 with the BSD tools of macOS.
#
# Usage: scripts/dev/changelog-section.sh <X.Y.Z> [--file <path>]
#
# Options:
#   --file <path>   Changelog to read (default: CHANGELOG.md in the repository root)
#   -h, --help      Show this help
#
# Exit codes: 0 the section was printed; 1 the file cannot be read, or has no section (or an empty one) for the
# version; 2 invalid arguments.

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

VERSION=""
FILE="$REPO_ROOT/CHANGELOG.md"
while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help) usage; exit 0 ;;
        --file)
            [ $# -ge 2 ] || { echo "changelog-section: --file needs a value" >&2; exit 2; }
            FILE="$2"; shift ;;
        -*) echo "changelog-section: unknown option $1" >&2; exit 2 ;;
        *)
            [ -z "$VERSION" ] || { echo "changelog-section: one version only" >&2; exit 2; }
            VERSION="$1" ;;
    esac
    shift
done
[ -n "$VERSION" ] || { echo "usage: changelog-section.sh <X.Y.Z> [--file <path>]" >&2; exit 2; }
[ -f "$FILE" ] || { echo "changelog-section: cannot read $FILE" >&2; exit 1; }

# CR is dropped so that a CRLF checkout behaves like LF
body="$(tr -d '\r' < "$FILE" | awk -v heading="## [$VERSION]" '
    found && /^## / { exit }
    found { print; next }
    index($0, heading) == 1 && (length($0) == length(heading) || substr($0, length(heading) + 1, 1) == " ") { found = 1 }
' | awk 'NF { started = 1 } started { print }')"

# Blank lines at the end of the body are removed by the command substitution; an empty body is an error
if [ -z "$body" ]; then
    echo "changelog-section: $FILE has no section for $VERSION (expected a heading '## [$VERSION] - YYYY-MM-DD')" >&2
    exit 1
fi
printf '%s\n' "$body"
