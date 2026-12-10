#!/usr/bin/env bash
# Run the trading App, or kunlun-chan, from source with the connection of a profile: stage connection.env and
# the CA next to the executable, then cargo run (Linux/macOS; under Git Bash, MSYS or Cygwin it hands over to
# run-client.ps1).
#
# The App reads its connection from connection.env next to its executable and the CA certificate from
# certs/ca.pem there (KUNLUN_TLS_CA of connection.env). cargo puts no such file into the target directory, so
# this script stages them first:
#
#   <exe dir>/connection.env   one header line naming the profile and the file, then the connection file
#   <exe dir>/certs/ca.pem     the profile's CA certificate
#
# <exe dir> is $CARGO_TARGET_DIR (relative to the repository root), or target in the repository, followed by
# /debug, or /release with --release. Both files are replaced at every run; once staged, a plain
# cargo run -p kunlun-trading-app [--release] (or -p kunlun-chan) uses them too, until another profile is
# staged.
#
# Steps:
#   1. The connection file: configs/app-connection/<profile>.env, or --connection-file. It must have a valid
#      KUNLUN_GATEWAY_ADDR; a public gateway address in a file that git tracks is refused.
#   2. The CA certificate: --ca; else dev takes logs/gateway-dev-ca.pem of the local cluster (start-all writes
#      a new one at every gateway start, so run this script again after a restart of the cluster), release
#      takes $KUNLUN_RELEASE_CA or ~/kunlun-ca/ca.pem. It must exist, hold certificates and no private key,
#      and every certificate must be a CA; release also refuses an expired CA and one with fewer than 30 days
#      left (unless --allow-expiring-ca). Needs openssl.
#   3. Stages the two files and logs the profile, the file, the address and the CA (subject, end of validity
#      in UTC and UTC+08:00, days left, SHA-256 fingerprint).
#   4. Unless --no-run: cargo run -p kunlun-trading-app [--release] -- <App arguments>, or -p kunlun-chan
#      with --chan, from the repository root, in place of this script (its exit code is cargo's).
#
# --release with --profile dev makes target/release/connection.env point at the local gateway: an App
# started later from target/release then connects there too. The script warns about it.
#
# Under Git Bash, MSYS or Cygwin the options and the App arguments go to scripts/dev/run-client.ps1 through
# powershell.exe -NoProfile -ExecutionPolicy Bypass -File (paths converted with cygpath), because cargo runs
# from PowerShell there: Git Bash /usr/bin/link shadows MSVC link.exe. App arguments that look like an option
# of run-client.ps1 (-Release, -Ca, ...) cannot pass through that way.
#
# Runs under bash 3.2 with the BSD tools of macOS.
#
# Usage: scripts/dev/run-client.sh [options] [-- <App arguments>]
#   --profile <dev|release> Connection profile (default dev: the local cluster of start-all)
#   --release               Build and run the release build instead of the debug build
#   --chan                  Run kunlun-chan, the AI trading partner, instead of the trading App
#   --ca <file>             CA certificate (PEM) to stage instead of the profile's
#   --connection-file <file>
#                           Connection file to stage instead of configs/app-connection/<profile>.env; the
#                           profile still decides the CA source and its checks
#   --allow-expiring-ca     Accept a release CA with fewer than 30 days left (a warning instead of a refusal)
#   --no-run                Stage the files only and print the cargo command
#   -h, --help              Show help
#
# Examples:
#   scripts/dev/run-client.sh --profile dev
#   scripts/dev/run-client.sh --chan --profile dev
#   scripts/dev/run-client.sh --profile release --release --ca ~/kunlun-ca/ca.pem
#   scripts/dev/run-client.sh --profile dev -- --env-file /tmp/a.env
#
# Exit codes: 0 success (with --no-run), otherwise the exit code of cargo run; 2 invalid options or inputs
# (nothing is staged).

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=app-connection.sh
source "$SCRIPT_DIR/app-connection.sh"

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

# A path relative to the repository root when it lies inside it
shown_path() {
    case "$1" in
        "$REPO_ROOT"/*) printf '%s\n' "${1#"$REPO_ROOT"/}" ;;
        *) printf '%s\n' "$1" ;;
    esac
}

# A path for Windows programs: cygpath -w when it exists
to_windows_path() {
    if command -v cygpath >/dev/null 2>&1; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}

PROFILE=dev
RELEASE=0
CHAN=0
CA=""
CONNECTION_FILE=""
ALLOW_EXPIRING_CA=0
NO_RUN=0
APP_ARGS=()

while [ $# -gt 0 ]; do
    case "$1" in
        --profile) need_value "$1" $#; PROFILE="$2"; shift ;;
        --release) RELEASE=1 ;;
        --chan) CHAN=1 ;;
        --ca) need_value "$1" $#; CA="$2"; shift ;;
        --connection-file) need_value "$1" $#; CONNECTION_FILE="$2"; shift ;;
        --allow-expiring-ca) ALLOW_EXPIRING_CA=1 ;;
        --no-run) NO_RUN=1 ;;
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

case "$PROFILE" in
    dev | release) ;;
    *) die 2 run.args msg="\"--profile must be dev or release\"" value="\"$PROFILE\"" ;;
esac

# ---------------------------------------------------------------- Windows: hand over to the PowerShell script
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*)
        ps_args=(-Profile "$PROFILE")
        [ "$RELEASE" -eq 0 ] || ps_args+=(-Release)
        [ "$CHAN" -eq 0 ] || ps_args+=(-Chan)
        [ -z "$CA" ] || ps_args+=(-Ca "$(to_windows_path "$(abs_path "$CA")")")
        [ -z "$CONNECTION_FILE" ] || ps_args+=(-ConnectionFile "$(to_windows_path "$(abs_path "$CONNECTION_FILE")")")
        [ "$ALLOW_EXPIRING_CA" -eq 0 ] || ps_args+=(-AllowExpiringCa)
        [ "$NO_RUN" -eq 0 ] || ps_args+=(-NoRun)
        klog INFO run.handoff script="\"scripts/dev/run-client.ps1\"" msg="\"cargo runs from PowerShell on Windows\""
        exec powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(to_windows_path "$SCRIPT_DIR/run-client.ps1")" \
            "${ps_args[@]}" ${APP_ARGS[@]+"${APP_ARGS[@]}"}
        ;;
esac

# ---------------------------------------------------------------- connection file
if [ -n "$CONNECTION_FILE" ]; then
    CONN_FILE="$(abs_path "$CONNECTION_FILE")"
else
    CONN_FILE="$(app_connection_profile_path "$REPO_ROOT" "$PROFILE")"
fi
if ! app_connection_check_file "$CONN_FILE" 0; then
    die 2 run.connection msg="\"$AC_PROBLEM\"" file="\"$CONN_FILE\""
fi
if [ -n "$AC_WARNINGS" ]; then
    while IFS= read -r w; do klog WARN run.connection msg="\"$w\"" file="\"$CONN_FILE\""; done <<EOF
$AC_WARNINGS
EOF
fi
CONN_ADDR="$AC_ADDR"
CONN_BACKUP="${AC_BACKUP_PORTS:-default}"
CONN_SHA256="$AC_FILE_SHA256"
if ! app_connection_guard "$CONN_FILE" "$AC_HOST"; then
    die 2 run.connection msg="\"$AC_PROBLEM\"" file="\"$CONN_FILE\""
fi
[ -z "$AC_WARNING" ] || klog WARN run.connection msg="\"$AC_WARNING\""

# ---------------------------------------------------------------- CA
app_connection_ca_source "$REPO_ROOT" "$PROFILE" "$CA"
CA_FULL="$AC_CA_PATH"
CA_ORIGIN="$AC_CA_ORIGIN"
if ! app_connection_check_ca "$CA_FULL" "$PROFILE" "$ALLOW_EXPIRING_CA"; then
    msg="$AC_PROBLEM"
    if [ ! -e "$CA_FULL" ] && [ "$CA_ORIGIN" = dev_gateway ]; then
        msg="$msg; start the local cluster with start-all first (its gateway writes this file at every start)"
    elif [ ! -e "$CA_FULL" ] && [ "$CA_ORIGIN" != argument ]; then
        msg="$msg; pass --ca <ca.pem>"
    fi
    die 2 run.ca msg="\"$msg\"" path="\"$CA_FULL\"" source="$CA_ORIGIN"
fi
[ -z "$AC_WARNINGS" ] || klog WARN run.ca msg="\"$AC_WARNINGS\""

# ---------------------------------------------------------------- stage
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
case "$TARGET_DIR" in /*) ;; *) TARGET_DIR="$REPO_ROOT/$TARGET_DIR" ;; esac
BUILD_PROFILE=debug
[ "$RELEASE" -eq 0 ] || BUILD_PROFILE=release
EXE_DIR="$TARGET_DIR/$BUILD_PROFILE"
STAMP="$(date +%Y-%m-%dT%H:%M:%S%z)"
HEADER="staged by run-client --profile $PROFILE from $(shown_path "$CONN_FILE") at $STAMP; replaced at every run"
app_connection_stage "$EXE_DIR" "$CONN_FILE" "$CA_FULL" "$HEADER" ||
    die 2 run.stage msg="\"cannot write the staged files\"" exe_dir="\"$EXE_DIR\""

klog INFO run.connection profile="$PROFILE" file="\"$(shown_path "$CONN_FILE")\"" sha256="$CONN_SHA256" addr="$CONN_ADDR" backup_ports="$CONN_BACKUP"
klog INFO run.ca "$AC_CA_SUMMARY" source="$CA_ORIGIN"
klog INFO run.stage exe_dir="\"$EXE_DIR\"" files="\"connection.env,certs/ca.pem\""
if [ "$RELEASE" -eq 1 ] && [ "$PROFILE" = dev ]; then
    klog WARN run.stage msg="\"$EXE_DIR/connection.env now points at the local gateway: an App started from there connects to it until the release profile is staged again\""
fi

# ---------------------------------------------------------------- run
PACKAGE=kunlun-trading-app
[ "$CHAN" -eq 0 ] || PACKAGE=kunlun-chan
cargo_args=(run -p "$PACKAGE")
[ "$RELEASE" -eq 0 ] || cargo_args+=(--release)
if [ "${#APP_ARGS[@]}" -gt 0 ]; then cargo_args+=(-- "${APP_ARGS[@]}"); fi
if [ "$NO_RUN" -eq 1 ]; then
    klog INFO run.next msg="\"staged; run the App with\"" cmd="\"cargo ${cargo_args[*]}\""
    exit 0
fi
command -v cargo >/dev/null 2>&1 || die 2 run.cargo msg="\"cargo not found; install Rust\""
klog INFO run.cargo cmd="\"cargo ${cargo_args[*]}\""
cd "$REPO_ROOT"
exec cargo "${cargo_args[@]}"
