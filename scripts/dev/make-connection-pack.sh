#!/usr/bin/env bash
# Build the connection pack: the two files that connect the Apps of a public download to one operator's
# gateway (Linux/macOS; Git Bash on Windows).
#
# Output:
#   <out-dir>/kunlun-connection-pack-<yyyymmdd>.zip (.tar.gz when zip is not installed); <yyyymmdd> is the UTC date
#     connection.env           the connection file (gateway address, backup ports, where the CA is); the same
#                              bytes as the connection.env of every update directory of the release profile
#     certs/ca.pem             the gateway CA certificate (with --additional-ca: both files, in this order)
#     README-first-steps.txt   where the two files go for each App and system, how to check the CA file
#                              by phone, and that account and password come separately (English and Simplified
#                              Chinese; from configs/app-connection/README-first-steps.txt)
#     CONNECTION-SHA256.txt    SHA-256 of connection.env and certs/ca.pem, in the format of sha256sum
# The pack does not depend on an App version: it is made again only when the address or the CA changes. An
# earlier pack of the same date is replaced. The files sit at the root of the archive, so unpacking it into
# the folder of an App puts them in place.
#
# Inputs: the connection file is --connection-file, else configs/app-connection/release.env (git-ignored; its
# template is release.env.example). The CA is --ca, else $KUNLUN_RELEASE_CA or ~/kunlun-ca/ca.pem. Both go
# through the checks of app-connection.sh before anything is written (exit code 2): the connection file has a
# valid KUNLUN_GATEWAY_ADDR and a KUNLUN_TLS_CA that lists certs/ca.pem, and its public gateway address is not
# in a file git tracks; the CA file exists, holds only CA certificates and no private key, has at least one
# certificate valid now and ends at least 30 days from now (--allow-expiring-ca accepts fewer). With
# --additional-ca the second file is appended to the first (for the time a new CA replaces an old one) and the
# checks run on the merged file. The log names the subject, the end of validity, the days left and the SHA-256
# fingerprints of the certificates, and the last line prints the SHA-256 of the CA file as the pack holds it:
# read its first and last 8 characters to the user by phone.
#
# The pack carries the real gateway address, so it is written outside the repository tree only by choice:
# the default --out-dir dist/connection-pack lies in dist/, which git ignores. Hand it to the user through a
# private channel, never through GitHub.
#
# Runs under bash 3.2 with the BSD tools of macOS; needs openssl for the CA checks.
#
# Usage: scripts/dev/make-connection-pack.sh [options]
#   --out-dir <dir>          Output directory (default: dist/connection-pack in the repository root)
#   --connection-file <file> Connection file to pack (default: configs/app-connection/release.env)
#   --ca <file>              Gateway CA certificate (PEM) (default: $KUNLUN_RELEASE_CA, else ~/kunlun-ca/ca.pem)
#   --additional-ca <file>   A second CA certificate (PEM) to append to the first one
#   --allow-expiring-ca      Accept a CA with fewer than 30 days left (a warning instead of a refusal)
#   -h, --help               Show help
#
# Example:
#   scripts/dev/make-connection-pack.sh --ca ~/kunlun-ca/ca.pem --additional-ca ~/kunlun-ca/ca-old.pem
#
# Exit codes: 0 success; 1 packaging failure; 2 invalid options or inputs (nothing is written).

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=app-connection.sh
source "$SCRIPT_DIR/app-connection.sh"

OUT_DIR=""
CONNECTION_FILE=""
CA=""
ADDITIONAL_CA=""
ALLOW_EXPIRING_CA=0
README_SRC="$REPO_ROOT/configs/app-connection/README-first-steps.txt"

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

STAGE=""
OUT_ARCHIVE=""
DIED=0

die() {
    local code="$1" ns="$2"
    shift 2
    DIED=1
    klog ERROR "$ns" "$@"
    exit "$code"
}

on_exit() {
    local rc=$?
    if [ -n "$STAGE" ] && [ -d "$STAGE" ]; then
        rm -rf -- "$STAGE"
    fi
    if [ "$rc" -ne 0 ]; then
        if [ "$DIED" -eq 0 ]; then
            klog ERROR pack.failed exit="$rc" msg="unexpected command failure"
            rc=1
        fi
        if [ -n "$OUT_ARCHIVE" ] && [ -e "$OUT_ARCHIVE" ]; then
            rm -f -- "$OUT_ARCHIVE"
            klog WARN pack.cleanup removed="\"$OUT_ARCHIVE\""
        fi
    fi
    exit "$rc"
}
trap on_exit EXIT

need_value() {
    [ "$2" -ge 2 ] || die 2 pack.args msg="\"missing value for $1\""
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

while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir) need_value "$1" $#; OUT_DIR="$2"; shift ;;
        --connection-file) need_value "$1" $#; CONNECTION_FILE="$2"; shift ;;
        --ca) need_value "$1" $#; CA="$2"; shift ;;
        --additional-ca) need_value "$1" $#; ADDITIONAL_CA="$2"; shift ;;
        --allow-expiring-ca) ALLOW_EXPIRING_CA=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die 2 pack.args msg="\"unknown option: $1\"" ;;
    esac
    shift
done

# ---------------------------------------------------------------- inputs
if [ -n "$OUT_DIR" ]; then OUT_FULL="$(abs_path "$OUT_DIR")"; else OUT_FULL="$REPO_ROOT/dist/connection-pack"; fi
[ -f "$README_SRC" ] || die 1 pack.args msg="\"package source missing\"" path="\"$README_SRC\""

if [ -n "$CONNECTION_FILE" ]; then
    CONN_FILE="$(abs_path "$CONNECTION_FILE")"
else
    CONN_FILE="$(app_connection_profile_path "$REPO_ROOT" release)"
fi
if ! app_connection_check_file "$CONN_FILE" 1; then
    die 2 pack.connection msg="\"$AC_PROBLEM\"" file="\"$CONN_FILE\""
fi
if [ -n "$AC_WARNINGS" ]; then
    while IFS= read -r w; do klog WARN pack.connection msg="\"$w\"" file="\"$CONN_FILE\""; done <<EOF
$AC_WARNINGS
EOF
fi
CONN_ADDR="$AC_ADDR"
CONN_BACKUP="${AC_BACKUP_PORTS:-default}"
if ! app_connection_guard "$CONN_FILE" "$AC_HOST"; then
    die 2 pack.connection msg="\"$AC_PROBLEM\"" file="\"$CONN_FILE\""
fi
[ -z "$AC_WARNING" ] || klog WARN pack.connection msg="\"$AC_WARNING\""

app_connection_ca_source "$REPO_ROOT" release "$CA"
CA_FULL="$AC_CA_PATH"
CA_ORIGIN="$AC_CA_ORIGIN"
STAGE="$(mktemp -d "${TMPDIR:-/tmp}/kunlun-connection-pack.XXXXXX")"
CA_CHECK="$CA_FULL"
if [ -n "$ADDITIONAL_CA" ]; then
    ADD_FULL="$(abs_path "$ADDITIONAL_CA")"
    for f in "$CA_FULL" "$ADD_FULL"; do
        [ -f "$f" ] || die 2 pack.ca msg="\"CA certificate not found\"" path="\"$f\""
    done
    {
        tr -d '\r' <"$CA_FULL" | awk 'NF'
        tr -d '\r' <"$ADD_FULL" | awk 'NF'
    } >"$STAGE/merged-ca.pem"
    CA_CHECK="$STAGE/merged-ca.pem"
fi
if ! app_connection_check_ca "$CA_CHECK" release "$ALLOW_EXPIRING_CA"; then
    msg="$AC_PROBLEM"
    if [ ! -e "$CA_FULL" ] && [ "$CA_ORIGIN" != argument ]; then
        msg="$msg; pass --ca <ca.pem>"
    fi
    die 2 pack.ca msg="\"$msg\"" path="\"$CA_FULL\"" source="$CA_ORIGIN"
fi
[ -z "$AC_WARNINGS" ] || klog WARN pack.ca msg="\"$AC_WARNINGS\""
CA_SUMMARY="${AC_CA_SUMMARY/"$CA_CHECK"/$CA_FULL}"

if command -v sha256sum >/dev/null 2>&1; then
    sha256_of() { sha256sum <"$1" | awk '{ print $1 }'; }
elif command -v shasum >/dev/null 2>&1; then
    sha256_of() { shasum -a 256 <"$1" | awk '{ print $1 }'; }
else
    die 1 pack.args msg="\"sha256sum or shasum is required\""
fi

# ---------------------------------------------------------------- assemble
PACK_DATE="$(date -u +%Y%m%d)"
PACK_BASE="kunlun-connection-pack-$PACK_DATE"
if command -v zip >/dev/null 2>&1; then PACK_NAME="$PACK_BASE.zip"; else PACK_NAME="$PACK_BASE.tar.gz"; fi

mkdir -p "$STAGE/pack/certs"
# LF line ends, as the connection.env of an update directory has them
tr -d '\r' <"$CONN_FILE" >"$STAGE/pack/connection.env"
if [ -n "$ADDITIONAL_CA" ]; then
    cp "$STAGE/merged-ca.pem" "$STAGE/pack/certs/ca.pem"
else
    tr -d '\r' <"$CA_FULL" >"$STAGE/pack/certs/ca.pem"
fi
tr -d '\r' <"$README_SRC" >"$STAGE/pack/README-first-steps.txt"
CONN_SHA="$(sha256_of "$STAGE/pack/connection.env")"
CA_SHA="$(sha256_of "$STAGE/pack/certs/ca.pem")"
printf '%s  %s\n%s  %s\n' "$CONN_SHA" connection.env "$CA_SHA" certs/ca.pem >"$STAGE/pack/CONNECTION-SHA256.txt"

# ---------------------------------------------------------------- archive
mkdir -p "$OUT_FULL"
OUT_ARCHIVE="$OUT_FULL/$PACK_NAME"
rm -f -- "$OUT_FULL/$PACK_BASE.zip" "$OUT_FULL/$PACK_BASE.tar.gz"
case "$PACK_NAME" in
    *.zip)
        (cd "$STAGE/pack" && zip -qrX "$OUT_ARCHIVE" connection.env certs README-first-steps.txt CONNECTION-SHA256.txt) ||
            die 1 pack.archive msg="\"zip failed\""
        ;;
    *)
        (cd "$STAGE/pack" && tar -czf "$OUT_ARCHIVE" connection.env certs README-first-steps.txt CONNECTION-SHA256.txt) ||
            die 1 pack.archive msg="\"tar failed\""
        ;;
esac
klog INFO pack.archive archive="\"$OUT_ARCHIVE\""

OUT_ARCHIVE_DONE="$OUT_ARCHIVE"
OUT_ARCHIVE=""
klog INFO pack.connection file="\"$(shown_path "$CONN_FILE")\"" sha256="$CONN_SHA" addr="$CONN_ADDR" backup_ports="$CONN_BACKUP"
klog INFO pack.ca "$CA_SUMMARY" source="$CA_ORIGIN" file_sha256="$CA_SHA"
klog INFO pack.done pack="\"$OUT_ARCHIVE_DONE\""
printf '\nSHA-256 of certs/ca.pem (confirm it with the user by phone, first 8 and last 8 characters):\n%s\n' "$CA_SHA"
