#!/usr/bin/env bash
# Check that every version number of the repository equals [workspace.package] version (Linux/macOS).
#
# The repository has one version: [workspace.package] version in the root Cargo.toml. Every crate
# listed in [workspace] members must inherit it (version.workspace = true) or repeat it. The
# manager-app's Tauri shell is a workspace of its own and repeats it in three places, which must be
# equal to it:
#   apps/kunlun-manager-app/src-tauri/Cargo.toml       [package] version
#   apps/kunlun-manager-app/src-tauri/tauri.conf.json  top-level "version"
#   apps/kunlun-manager-app/package.json               top-level "version"
# Protocol and format versions (protocol_version and the like) are not software versions and are not
# checked.
#
# pack-client.sh, pack-client.ps1 and pack-manager.ps1 run this check (or check-versions.ps1) before
# they build. Runs under bash 3.2 with the BSD tools of macOS.
#
# Usage: scripts/dev/check-versions.sh [-h | --help]
#
# Exit codes: 0 every version is equal; 1 a version differs or cannot be read; 2 invalid arguments.

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        -h | --help) usage; exit 0 ;;
        *) usage >&2; klog ERROR check.args msg="\"unknown option: $1\""; exit 2 ;;
    esac
done

# Version in table $2 of the TOML file $1: the value of `version = "x"`, the word workspace for
# `version.workspace = true`, nothing when the table has no version
toml_version() {
    awk -v table="$2" '
        { sub(/\r$/, "") }
        /^[[:space:]]*\[/ {
            name = $0
            sub(/^[[:space:]]*\[/, "", name)
            sub(/\][[:space:]]*(#.*)?$/, "", name)
            in_table = (name == table)
            next
        }
        in_table && /^[[:space:]]*version\.workspace[[:space:]]*=[[:space:]]*true/ { print "workspace"; exit }
        in_table && /^[[:space:]]*version[[:space:]]*=[[:space:]]*"/ {
            v = $0
            sub(/^[^"]*"/, "", v)
            sub(/".*$/, "", v)
            print v
            exit
        }
    ' "$1"
}

# String value of the top-level "version" key of the JSON file $1; nothing when there is none
json_version() {
    awk '
        {
            sub(/\r$/, "")
            n = length($0)
            for (i = 1; i <= n; i++) {
                c = substr($0, i, 1)
                if (in_str) {
                    if (c == "\\") { s = s substr($0, i, 2); i++; continue }
                    if (c == "\"") {
                        in_str = 0
                        if (want) { print s; exit }
                        last = s
                        continue
                    }
                    s = s c
                    continue
                }
                if (c == "\"") { in_str = 1; s = ""; continue }
                if (c == "{" || c == "[") { depth++; last = ""; want = 0; continue }
                if (c == "}" || c == "]") { depth--; last = ""; want = 0; continue }
                if (c == ":") { want = (depth == 1 && last == "version"); last = ""; continue }
                if (c == ",") { last = ""; want = 0; continue }
            }
        }
    ' "$1"
}

# Paths in the members array of the root Cargo.toml, one per line
workspace_members() {
    awk '
        { sub(/\r$/, "") }
        /^[[:space:]]*members[[:space:]]*=[[:space:]]*\[/ { on = 1 }
        on {
            line = $0
            sub(/#.*$/, "", line)
            while (match(line, /"[^"]*"/)) {
                print substr(line, RSTART + 1, RLENGTH - 2)
                line = substr(line, RSTART + RLENGTH)
            }
            if (index($0, "]") > 0) { exit }
        }
    ' Cargo.toml
}

cd "$REPO_ROOT"

WS_VERSION="$(toml_version Cargo.toml workspace.package)"
case "$WS_VERSION" in
    "" | workspace)
        klog ERROR check.versions msg="\"cannot read [workspace.package] version from Cargo.toml\""
        exit 1
        ;;
esac

BAD=0
CHECKED=0

# Compares the version $2 found in file $1 with the workspace version
expect_version() {
    CHECKED=$((CHECKED + 1))
    if [ "$2" != "$WS_VERSION" ]; then
        klog ERROR check.versions msg="\"version differs from [workspace.package] version\"" file="\"$1\"" found="\"$2\"" expected="$WS_VERSION"
        BAD=1
    fi
}

MEMBERS=()
while IFS= read -r member; do
    [ -z "$member" ] || MEMBERS+=("$member")
done < <(workspace_members)
if [ "${#MEMBERS[@]}" -eq 0 ]; then
    klog ERROR check.versions msg="\"cannot read [workspace] members from Cargo.toml\""
    exit 1
fi
for member in "${MEMBERS[@]}"; do
    manifest="$member/Cargo.toml"
    if [ ! -f "$manifest" ]; then
        expect_version "$manifest" "missing file"
        continue
    fi
    found="$(toml_version "$manifest" package)"
    [ "$found" != workspace ] || found="$WS_VERSION"
    expect_version "$manifest" "$found"
done

MANAGER_APP=apps/kunlun-manager-app
for file in "$MANAGER_APP/src-tauri/Cargo.toml" "$MANAGER_APP/src-tauri/tauri.conf.json" "$MANAGER_APP/package.json"; do
    if [ ! -f "$file" ]; then
        expect_version "$file" "missing file"
        continue
    fi
    case "$file" in
        *.toml) expect_version "$file" "$(toml_version "$file" package)" ;;
        *) expect_version "$file" "$(json_version "$file")" ;;
    esac
done

if [ "$BAD" -ne 0 ]; then
    klog ERROR check.versions msg="\"set every version to the [workspace.package] version of Cargo.toml\"" expected="$WS_VERSION"
    exit 1
fi
klog INFO check.versions version="$WS_VERSION" files="$CHECKED"
