#!/usr/bin/env bash
# Run the manager App from source with the connection of a profile (Git Bash, MSYS or Cygwin on Windows): hands
# the options over to run-manager.ps1, which stages connection.env and the CA next to the executable and starts
# cargo tauri dev or a release build. The manager App runs on Windows only, so Linux and macOS are refused.
#
# The options map to those of run-manager.ps1 (Get-Help .\scripts\dev\run-manager.ps1 -Detailed): paths are
# converted with cygpath, and everything after -- goes to the App. The call is
# powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/dev/run-manager.ps1 <options> <App arguments>.
# App arguments that look like an option of run-manager.ps1 (-Release, -Ca, ...) cannot pass through that way.
#
# Usage: scripts/dev/run-manager.sh [options] [-- <App arguments>]
#   --profile <dev|release> Connection profile (default dev: the local cluster of start-all)
#   --release               Build the release executable without the installer and start it, instead of
#                           cargo tauri dev
#   --ca <file>             CA certificate (PEM) to stage instead of the profile's
#   --connection-file <file>
#                           Connection file to stage instead of configs/app-connection/<profile>.env
#   --allow-expiring-ca     Accept a release CA with fewer than 30 days left
#   --no-run                Stage the files only and print the command
#   -h, --help              Show help
#
# Examples:
#   scripts/dev/run-manager.sh --profile dev
#   scripts/dev/run-manager.sh --profile release --release
#
# Exit codes: those of run-manager.ps1; 2 invalid options, or not on Windows.

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

die() {
    local code="$1" ns="$2"
    shift 2
    klog ERROR "$ns" "$@"
    exit "$code"
}

need_value() {
    [ "$2" -ge 2 ] || die 2 run.args msg="\"missing value for $1\""
}

abs_path() {
    case "$1" in
        /* | [A-Za-z]:[\\/]*) printf '%s\n' "$1" ;;
        *) printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

to_windows_path() {
    if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

ps_args=()
APP_ARGS=()
while [ $# -gt 0 ]; do
    case "$1" in
        --profile)
            need_value "$1" $#
            case "$2" in
                dev | release) ;;
                *) die 2 run.args msg="\"--profile must be dev or release\"" value="\"$2\"" ;;
            esac
            ps_args+=(-Profile "$2")
            shift
            ;;
        --release) ps_args+=(-Release) ;;
        --ca) need_value "$1" $#; ps_args+=(-Ca "$(to_windows_path "$(abs_path "$2")")"); shift ;;
        --connection-file) need_value "$1" $#; ps_args+=(-ConnectionFile "$(to_windows_path "$(abs_path "$2")")"); shift ;;
        --allow-expiring-ca) ps_args+=(-AllowExpiringCa) ;;
        --no-run) ps_args+=(-NoRun) ;;
        -h | --help) usage; exit 0 ;;
        --)
            shift
            APP_ARGS=("$@")
            break
            ;;
        *) usage >&2; die 2 run.args msg="\"unknown option: $1; App arguments go after --\"" ;;
    esac
    shift
done

case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*) ;;
    *) die 2 run.args msg="\"the manager App runs on Windows only; on Windows use scripts/dev/run-manager.ps1 or this script under Git Bash\"" ;;
esac

klog INFO run.handoff script="\"scripts/dev/run-manager.ps1\"" msg="\"cargo runs from PowerShell on Windows\""
exec powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(to_windows_path "$SCRIPT_DIR/run-manager.ps1")" \
    ${ps_args[@]+"${ps_args[@]}"} ${APP_ARGS[@]+"${APP_ARGS[@]}"}
