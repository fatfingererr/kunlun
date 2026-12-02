#!/usr/bin/env bash
# Write THIRD_PARTY_LICENSES.html, the license texts of the Rust crates a workspace is built from, with
# cargo-about (Linux/macOS; Git Bash on Windows).
#
# Output: <out-dir>/THIRD_PARTY_LICENSES.html (the directory is created when missing; an earlier file is
# replaced).
#
# --scope workspace (the default) covers the root workspace: the services, the command-line tools, the
# trading App and the SDKs, configured by about.toml in the repository root. --scope manager-app covers the
# manager App's Tauri shell, a Cargo workspace of its own, configured by
# apps/kunlun-manager-app/src-tauri/about.toml. Both render about.hbs of the repository root and leave
# dev-dependencies out. The licenses each about.toml accepts are the ones its deny.toml allows; a crate
# under any other license stops the run.
#
# Steps: cargo metadata --locked (downloads the crates of Cargo.lock this machine does not have yet;
# nothing when it has them all); cargo about generate --locked --offline, so the license texts come from
# the files the crates ship. --online leaves out --offline: cargo-about may then also fetch license files
# from the crates' repositories and from clearlydefined.io for crates that ship none.
#
# cargo-about is installed with: cargo install --locked cargo-about
#
# Usage: scripts/dev/third-party-licenses.sh [options]
#   --out-dir <dir>                 Directory that receives THIRD_PARTY_LICENSES.html (required unless --check)
#   --scope <workspace|manager-app> Workspace to cover (default workspace)
#   --online                        Let cargo-about read license files from the network where a crate ships none
#   --check                         Only check that cargo and cargo-about can run; write nothing
#   -h, --help                      Show help
#
# Exit codes: 0 success (or, with --check, cargo and cargo-about can run); 1 cargo metadata or cargo-about
# failed; 2 invalid options, or cargo or cargo-about not found.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"

OUTPUT_NAME=THIRD_PARTY_LICENSES.html
OUT_DIR=""
SCOPE=workspace
ONLINE=0
CHECK=0

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

need_value() {
    [ "$2" -ge 2 ] || { klog ERROR licenses.args msg="\"missing value for $1\""; exit 2; }
}

while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir) need_value "$1" $#; OUT_DIR="$2"; shift ;;
        --scope) need_value "$1" $#; SCOPE="$2"; shift ;;
        --online) ONLINE=1 ;;
        --check) CHECK=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; klog ERROR licenses.args msg="\"unknown option: $1\""; exit 2 ;;
    esac
    shift
done

# ---------------------------------------------------------------- tools
command -v cargo >/dev/null 2>&1 || { klog ERROR licenses.tools msg="\"cargo not found; install Rust\""; exit 2; }
ABOUT_VERSION="$(cargo about --version 2>/dev/null | awk 'NR == 1' | tr -d '\r')" || ABOUT_VERSION=""
if [ -z "$ABOUT_VERSION" ]; then
    klog ERROR licenses.tools msg="\"cargo-about not found; install it with: cargo install --locked cargo-about\""
    exit 2
fi
if [ "$CHECK" -eq 1 ]; then
    klog INFO licenses.tools cargo_about="\"$ABOUT_VERSION\""
    exit 0
fi

# ---------------------------------------------------------------- options
[ -n "$OUT_DIR" ] || { klog ERROR licenses.args msg="\"--out-dir is required\""; exit 2; }
case "$SCOPE" in
    workspace)
        MANIFEST="$REPO_ROOT/Cargo.toml"
        CONFIG="$REPO_ROOT/about.toml"
        SCOPE_ARGS=(--workspace)
        ;;
    manager-app)
        MANIFEST="$REPO_ROOT/apps/kunlun-manager-app/src-tauri/Cargo.toml"
        CONFIG="$REPO_ROOT/apps/kunlun-manager-app/src-tauri/about.toml"
        SCOPE_ARGS=()
        ;;
    *) klog ERROR licenses.args msg="\"--scope must be workspace or manager-app\"" value="\"$SCOPE\""; exit 2 ;;
esac
TEMPLATE="$REPO_ROOT/about.hbs"
mkdir -p -- "$OUT_DIR"
OUT_FILE="$(cd "$OUT_DIR" && pwd)/$OUTPUT_NAME"

# ---------------------------------------------------------------- generate
klog INFO licenses.fetch scope="$SCOPE" manifest="\"$MANIFEST\""
if ! cargo metadata --locked --format-version 1 --manifest-path "$MANIFEST" >/dev/null; then
    klog ERROR licenses.fetch msg="\"cargo metadata failed\""
    exit 1
fi
about_args=(about generate --locked --manifest-path "$MANIFEST" --config "$CONFIG" ${SCOPE_ARGS[@]+"${SCOPE_ARGS[@]}"})
[ "$ONLINE" -eq 1 ] || about_args+=(--offline)
about_args+=(--output-file "$OUT_FILE" "$TEMPLATE")
online=false
[ "$ONLINE" -eq 0 ] || online=true
klog INFO licenses.generate scope="$SCOPE" online="$online" cargo_about="\"$ABOUT_VERSION\""
if ! cargo "${about_args[@]}" || [ ! -f "$OUT_FILE" ]; then
    klog ERROR licenses.generate msg="\"cargo about generate failed\""
    exit 1
fi
klog INFO licenses.done scope="$SCOPE" bytes="$(($(wc -c <"$OUT_FILE")))" file="\"$OUT_FILE\""
