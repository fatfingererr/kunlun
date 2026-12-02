#!/usr/bin/env bash
# Create a gateway CA that ends at a fixed time together with its server certificate, or re-issue only
# the server certificate of an existing CA (Linux/macOS; Git Bash on Windows with --secret-exe).
#
# Output:
#   <out-dir>/ca.pem          CA certificate (public): what clients trust (App packages, kunlun-cli --ca)
#   <out-dir>/ca.key          CA private key: keep it offline, with an encrypted backup on another
#                             offline medium; never on a server, a build machine or a synced folder
#   <server-dir>/server.pem   server certificate followed by the CA certificate (gateway KUNLUN_TLS_CERT)
#   <server-dir>/server.key   server private key (gateway KUNLUN_TLS_KEY)
#
# Steps:
#   1. Check the options before anything is written: --out-dir holds neither ca.pem nor ca.key (with
#      --server-only: holds both); --server-dir holds neither server.pem nor server.key; --san has at
#      least one name and no name twice; --not-after is a date or an RFC 3339 time in the future.
#   2. Build kunlun-secret with cargo build --release --locked -p kunlun-secret, unless --secret-exe
#      names a built one. On Windows (Git Bash, MSYS, Cygwin) --secret-exe is required: builds run
#      from PowerShell (new-gateway-ca.ps1) because Git Bash /usr/bin/link shadows MSVC link.exe.
#   3. kunlun-secret tls-cert init-ca --name <name> --not-after <time> --out-dir <out-dir> (left out
#      with --server-only).
#   4. kunlun-secret tls-cert issue-server --ca-dir <out-dir> --san <each name> --not-after ca
#      --out-dir <server-dir>: the server certificate ends in the same second as the CA.
#   5. Check the results with kunlun-secret tls-cert show --json: ca.pem holds one CA certificate that
#      ends at --not-after (with --server-only: that has not expired); server.pem holds a certificate
#      that is no CA, is issued by the CA, ends in the same second as the CA and names exactly the
#      --san names in their order, followed by the CA certificate itself.
#   6. Print a summary and the next steps. No private key is ever read or printed.
#
# --not-after takes the forms of kunlun-secret --not-after: a date YYYY-MM-DD, meaning 23:59:59
# UTC+08:00 of that day (2027-01-31 is 2027-01-31T15:59:59Z), or an RFC 3339 time with an offset,
# such as 2027-01-31T23:59:59+08:00 or 2027-01-31T15:59:59Z (a fraction of a second is dropped).
#
# Clients that verify with rustls (the trading App, the manager App, kunlun-cli, the SDK) never check
# the validity of the CA certificate itself; they stop connecting when the server certificate expires.
# A server certificate cannot end after its CA, so ending both in the same second makes --not-after
# the moment clients stop connecting.
#
# --server-only re-issues only the server certificate with the CA already in --out-dir, for example
# when the gateway's names or addresses change. Clients keep their ca.pem; only the gateway's
# server.pem and server.key change.
#
# --san takes every DNS name and IP address clients put in the gateway address; the script has no
# default names. Give DNS names in lowercase and IP addresses in their usual short form (kunlun-secret
# writes them so, and step 5 compares the names as written).
#
# A failure after kunlun-secret started writing removes every file and directory this run created, so
# the run can be repeated; the CA used by --server-only is never touched.
#
# Runs under bash 3.2 with the BSD tools of macOS.
#
# Usage: scripts/dev/new-gateway-ca.sh [options]
#   --not-after <time>      End of validity of the new CA and of its server certificate: YYYY-MM-DD
#                           (23:59:59 UTC+08:00 that day) or an RFC 3339 time with an offset; not used
#                           with --server-only
#   --name <cn>             Common name of the new CA, e.g. 'kunlun gateway CA 2027-01-31'; not used
#                           with --server-only
#   --out-dir <dir>         Directory of ca.pem and ca.key: created for a new CA (it must not hold
#                           either file yet), read with --server-only (it must hold both)
#   --san <host[,host...]>  DNS names and IP addresses of the gateway, repeatable or comma-separated,
#                           at least one; the first one is also the subject name
#   --server-dir <dir>      Directory of server.pem and server.key (created when missing; it must not
#                           hold either file yet)
#   --secret-exe <file>     A built kunlun-secret executable; skips cargo build
#   --server-only           Re-issue only the server certificate with the existing CA in --out-dir
#   -h, --help              Show help
#
# Examples:
#   scripts/dev/new-gateway-ca.sh --not-after 2027-01-31 --name 'kunlun gateway CA 2027-01-31' \
#     --out-dir ~/kunlun-ca/ca-2027-01-31 --server-dir ~/kunlun-ca/ca-2027-01-31/gateway \
#     --san gateway-host,<gateway-private-ip>,192.0.2.10,localhost,127.0.0.1,<public IP>
#   scripts/dev/new-gateway-ca.sh --server-only --out-dir ~/kunlun-ca/ca-2027-01-31 \
#     --server-dir ~/kunlun-ca/ca-2027-01-31/gateway-2 --san gateway-host,<gateway-private-ip>,localhost
#
# Exit codes: 0 success; 1 build failure, kunlun-secret failure, or a check of step 5 that fails;
# 2 invalid options or inputs (nothing is written).

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"

NOT_AFTER=""
CA_NAME=""
OUT_DIR=""
SERVER_DIR=""
SECRET_EXE=""
SERVER_ONLY=0
SANS=()
# A bare date ends at 23:59:59 of that day at UTC+08:00
DATE_OFFSET_SECS=28800
NL=$'\n'

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

# Files and directories created by this run, in creation order; removed by on_exit after a failure
CREATED=()
# Output of show --json, removed by on_exit in any case
TMP_JSON=""
DIED=0

# Logs the error and exits with the given code; on_exit removes what this run created
die() {
    local code="$1" ns="$2"
    shift 2
    DIED=1
    klog ERROR "$ns" "$@"
    exit "$code"
}

on_exit() {
    local rc=$?
    if [ -n "$TMP_JSON" ] && [ -f "$TMP_JSON" ]; then
        rm -f -- "$TMP_JSON"
    fi
    if [ "$rc" -ne 0 ]; then
        if [ "$DIED" -eq 0 ]; then
            klog ERROR ca.failed exit="$rc" msg="\"unexpected command failure\""
            rc=1
        fi
        local i=$((${#CREATED[@]} - 1)) p
        while [ "$i" -ge 0 ]; do
            p="${CREATED[$i]}"
            i=$((i - 1))
            if [ -d "$p" ]; then
                # A directory is removed only when it is empty, so nothing else written there is lost
                if rmdir -- "$p" 2>/dev/null; then
                    klog WARN ca.cleanup removed="\"$p\""
                else
                    klog WARN ca.cleanup msg="\"not removed: not empty\"" path="\"$p\""
                fi
            elif [ -e "$p" ]; then
                rm -f -- "$p"
                klog WARN ca.cleanup removed="\"$p\""
            fi
        done
    fi
    exit "$rc"
}
trap on_exit EXIT

need_value() {
    [ "$2" -ge 2 ] || die 2 ca.args msg="\"missing value for $1\""
}

# Absolute form of a path given relative to the caller's working directory
abs_path() {
    case "$1" in
        /* | [A-Za-z]:[\\/]*) printf '%s\n' "$1" ;;
        *) printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

trim() {
    local s="$1"
    s="${s#"${s%%[![:space:]]*}"}"
    s="${s%"${s##*[![:space:]]}"}"
    printf '%s' "$s"
}

# Appends the comma-separated names of $1 to SANS
add_sans() {
    local rest="$1" part
    while :; do
        part="$(trim "${rest%%,*}")"
        if [ -n "$part" ]; then SANS+=("$part"); fi
        case "$rest" in
            *,*) rest="${rest#*,}" ;;
            *) break ;;
        esac
    done
}

lower() { printf '%s' "$1" | tr '[:upper:]' '[:lower:]'; }

# Days since 1970-01-01 of the proleptic Gregorian date $1-$2-$3
days_from_civil() {
    local y="$1" m="$2" d="$3"
    if [ "$m" -le 2 ]; then y=$((y - 1)); fi
    local era=$(( (y >= 0 ? y : y - 399) / 400 ))
    local yoe=$((y - era * 400))
    local doy=$(( (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1 ))
    local doe=$((yoe * 365 + yoe / 4 - yoe / 100 + doy))
    printf '%s\n' $((era * 146097 + doe - 719468))
}

# "Y M D" of the day $1 days after 1970-01-01
civil_from_days() {
    local z=$(($1 + 719468))
    local era=$(( (z >= 0 ? z : z - 146096) / 146097 ))
    local doe=$((z - era * 146097))
    local yoe=$(( (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365 ))
    local y=$((yoe + era * 400))
    local doy=$((doe - (365 * yoe + yoe / 4 - yoe / 100)))
    local mp=$(( (5 * doy + 2) / 153 ))
    local d=$((doy - (153 * mp + 2) / 5 + 1))
    local m=$((mp < 10 ? mp + 3 : mp - 9))
    if [ "$m" -le 2 ]; then y=$((y + 1)); fi
    printf '%s %s %s\n' "$y" "$m" "$d"
}

# Seconds since the epoch $1 as text: YYYY-MM-DDTHH:MM:SSZ, or with the offset $2 (seconds east of
# UTC, default 0) as YYYY-MM-DD HH:MM:SS +HH:MM
time_text() {
    local offset="${2:-0}"
    local t=$(($1 + offset))
    local secs=$((t % 86400)) ymd
    ymd="$(civil_from_days $((t / 86400)))"
    # shellcheck disable=SC2086
    set -- $ymd
    if [ "$offset" -eq 0 ]; then
        printf '%04d-%02d-%02dT%02d:%02d:%02dZ\n' "$1" "$2" "$3" $((secs / 3600)) $((secs % 3600 / 60)) $((secs % 60))
    else
        printf '%04d-%02d-%02d %02d:%02d:%02d +%02d:%02d\n' "$1" "$2" "$3" $((secs / 3600)) $((secs % 3600 / 60)) $((secs % 60)) \
            $((offset / 3600)) $((offset % 3600 / 60))
    fi
}

DATE_RE='^([0-9]{4})-([0-9]{2})-([0-9]{2})$'
TIME_RE='^([0-9]{4})-([0-9]{2})-([0-9]{2})[Tt]([0-9]{2}):([0-9]{2}):([0-9]{2})(\.[0-9]+)?([Zz]|[+-][0-9]{2}:[0-9]{2})$'

# Seconds since the epoch of a --not-after value; fails when it is neither YYYY-MM-DD nor an RFC 3339
# time with an offset
not_after_epoch() {
    local v="$1" y m d hh=23 mi=59 ss=59 off="$DATE_OFFSET_SECS" zone days
    if [[ "$v" =~ $DATE_RE ]]; then
        y=$((10#${BASH_REMATCH[1]}))
        m=$((10#${BASH_REMATCH[2]}))
        d=$((10#${BASH_REMATCH[3]}))
    elif [[ "$v" =~ $TIME_RE ]]; then
        y=$((10#${BASH_REMATCH[1]}))
        m=$((10#${BASH_REMATCH[2]}))
        d=$((10#${BASH_REMATCH[3]}))
        hh=$((10#${BASH_REMATCH[4]}))
        mi=$((10#${BASH_REMATCH[5]}))
        ss=$((10#${BASH_REMATCH[6]}))
        zone="${BASH_REMATCH[8]}"
        case "$zone" in
            Z | z) off=0 ;;
            *)
                [ $((10#${zone:1:2})) -le 23 ] && [ $((10#${zone:4:2})) -le 59 ] || return 1
                off=$((10#${zone:1:2} * 3600 + 10#${zone:4:2} * 60))
                if [ "${zone:0:1}" = "-" ]; then off=$((-off)); fi
                ;;
        esac
        [ "$hh" -le 23 ] && [ "$mi" -le 59 ] && [ "$ss" -le 59 ] || return 1
    else
        return 1
    fi
    [ "$m" -ge 1 ] && [ "$m" -le 12 ] && [ "$d" -ge 1 ] || return 1
    days="$(days_from_civil "$y" "$m" "$d")"
    # The day exists when converting back gives the same date
    [ "$(civil_from_days "$days")" = "$y $m $d" ] || return 1
    printf '%s\n' $((days * 86400 + hh * 3600 + mi * 60 + ss - off))
}

# Number of certificates in the show --json output in file $1
json_count() {
    awk '{ sub(/\r$/, "") } /^  \{/ { n++ } END { print n + 0 }' "$1"
}

# Value of "$3" in certificate $2 (1-based) of the show --json output in file $1: a string without its
# quotes, a number or boolean as written, or the elements of an array, one per line
json_field() {
    awk -v want="$2" -v key="$3" '
        function unquote(s) { sub(/^"/, "", s); sub(/"$/, "", s); gsub(/\\"/, "\"", s); gsub(/\\\\/, "\\", s); return s }
        { sub(/\r$/, "") }
        /^  \{/ { obj++; next }
        obj != want { next }
        in_array {
            if ($0 ~ /^    \]/) { in_array = 0; next }
            v = $0; sub(/^ +/, "", v); sub(/,$/, "", v); print unquote(v); next
        }
        index($0, "    \"" key "\": ") == 1 {
            v = substr($0, length(key) + 9)
            sub(/,$/, "", v)
            if (v == "[") { in_array = 1; next }
            if (v == "[]") { next }
            print unquote(v)
        }
    ' "$1"
}

# Writes the show --json output of the PEM file $1 to TMP_JSON
show_json() {
    "$SECRET" tls-cert show "$1" --json >"$TMP_JSON" || die 1 ca.check msg="\"kunlun-secret tls-cert show failed\"" path="\"$1\""
}

while [ $# -gt 0 ]; do
    case "$1" in
        --not-after) need_value "$1" $#; NOT_AFTER="$2"; shift ;;
        --name) need_value "$1" $#; CA_NAME="$2"; shift ;;
        --out-dir) need_value "$1" $#; OUT_DIR="$2"; shift ;;
        --san) need_value "$1" $#; add_sans "$2"; shift ;;
        --server-dir) need_value "$1" $#; SERVER_DIR="$2"; shift ;;
        --secret-exe) need_value "$1" $#; SECRET_EXE="$2"; shift ;;
        --server-only) SERVER_ONLY=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die 2 ca.args msg="\"unknown option: $1\"" ;;
    esac
    shift
done

# ---------------------------------------------------------------- options
MODE=new-ca
[ "$SERVER_ONLY" -eq 0 ] || MODE=server-only

[ -n "$(trim "$OUT_DIR")" ] || die 2 ca.args msg="\"--out-dir is required\""
[ -n "$(trim "$SERVER_DIR")" ] || die 2 ca.args msg="\"--server-dir is required\""
OUT_FULL="$(abs_path "$OUT_DIR")"
SERVER_FULL="$(abs_path "$SERVER_DIR")"
for dir in "$OUT_FULL" "$SERVER_FULL"; do
    if [ -e "$dir" ] && [ ! -d "$dir" ]; then
        die 2 ca.args msg="\"not a directory\"" path="\"$dir\""
    fi
done
CA_PEM="$OUT_FULL/ca.pem"
CA_KEY="$OUT_FULL/ca.key"
SERVER_PEM="$SERVER_FULL/server.pem"
SERVER_KEY="$SERVER_FULL/server.key"

EXPECTED_NOT_AFTER=""
CA_NAME="$(trim "$CA_NAME")"
if [ "$SERVER_ONLY" -eq 1 ]; then
    if [ -n "$NOT_AFTER" ] || [ -n "$CA_NAME" ]; then
        die 2 ca.args msg="\"--server-only re-issues the server certificate of an existing CA, ending with it; leave out --not-after and --name\""
    fi
    for f in "$CA_PEM" "$CA_KEY"; do
        [ -f "$f" ] || die 2 ca.args msg="\"--server-only needs the existing CA in --out-dir\"" missing="\"$f\""
    done
else
    [ -n "$CA_NAME" ] || die 2 ca.args msg="\"--name is required: the common name of the new CA\""
    if [[ "$CA_NAME" =~ [[:cntrl:]] ]]; then
        die 2 ca.args msg="\"--name must not contain control characters\""
    fi
    [ -n "$(trim "$NOT_AFTER")" ] ||
        die 2 ca.args msg="\"--not-after is required: YYYY-MM-DD (23:59:59 UTC+08:00 that day) or an RFC 3339 time\""
    NOT_AFTER="$(trim "$NOT_AFTER")"
    NOT_AFTER_EPOCH="$(not_after_epoch "$NOT_AFTER")" ||
        die 2 ca.args msg="\"--not-after must be YYYY-MM-DD (23:59:59 UTC+08:00 that day) or an RFC 3339 time with an offset such as 2027-01-31T23:59:59+08:00\"" value="\"$NOT_AFTER\""
    EXPECTED_NOT_AFTER="$(time_text "$NOT_AFTER_EPOCH")"
    if [ "$NOT_AFTER_EPOCH" -le "$(date -u +%s)" ]; then
        die 2 ca.args msg="\"--not-after is not in the future\"" not_after="$EXPECTED_NOT_AFTER"
    fi
    for f in "$CA_PEM" "$CA_KEY"; do
        if [ -e "$f" ]; then
            die 2 ca.args msg="\"--out-dir already holds a CA; refusing to replace it (choose a new directory, or use --server-only to re-issue only the server certificate)\"" path="\"$f\""
        fi
    done
fi
for f in "$SERVER_PEM" "$SERVER_KEY"; do
    if [ -e "$f" ]; then
        die 2 ca.args msg="\"--server-dir already holds a server certificate; choose a new directory\"" path="\"$f\""
    fi
done

[ "${#SANS[@]}" -gt 0 ] || die 2 ca.args msg="\"--san needs at least one DNS name or IP address of the gateway\""
SAN_RE='^[A-Za-z0-9.:*_-]+$'
seen="$NL"
for s in "${SANS[@]}"; do
    [[ "$s" =~ $SAN_RE ]] || die 2 ca.args msg="\"--san takes DNS names and IP addresses only\"" value="\"$s\""
    key="$(lower "$s")"
    case "$seen" in
        *"$NL$key$NL"*) die 2 ca.args msg="\"--san lists a name twice\"" value="\"$s\"" ;;
    esac
    seen="$seen$key$NL"
done

# ---------------------------------------------------------------- kunlun-secret
if [ -n "$SECRET_EXE" ]; then
    SECRET="$(abs_path "$SECRET_EXE")"
    [ -f "$SECRET" ] || die 2 ca.args msg="\"--secret-exe not found\"" path="\"$SECRET\""
else
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*)
            die 2 ca.args msg="\"on Windows run scripts/dev/new-gateway-ca.ps1, or pass --secret-exe\"" ;;
    esac
    command -v cargo >/dev/null 2>&1 || die 1 ca.build msg="\"cargo not found; install Rust or pass --secret-exe\""
    klog INFO ca.build cmd="\"cargo build --release --locked -p kunlun-secret\""
    (cd "$REPO_ROOT" && cargo build --release --locked -p kunlun-secret) || die 1 ca.build msg="\"cargo build failed\""
    SECRET="${CARGO_TARGET_DIR:-$REPO_ROOT/target}/release/kunlun-secret"
    [ -f "$SECRET" ] || die 1 ca.build msg="\"kunlun-secret not found after the build\"" path="\"$SECRET\""
fi
TMP_JSON="$(mktemp "${TMPDIR:-/tmp}/kunlun-ca-show.XXXXXX")"
SANS_TEXT="$(printf '%s,' "${SANS[@]}")"
SANS_TEXT="${SANS_TEXT%,}"
klog INFO ca.start mode="$MODE" out_dir="\"$OUT_FULL\"" server_dir="\"$SERVER_FULL\"" sans="\"$SANS_TEXT\"" secret="\"$SECRET\""

# ---------------------------------------------------------------- CA
if [ "$SERVER_ONLY" -eq 0 ]; then
    if [ ! -e "$OUT_FULL" ]; then CREATED+=("$OUT_FULL"); fi
    CREATED+=("$CA_KEY" "$CA_PEM")
    klog INFO ca.init name="\"$CA_NAME\"" not_after="$EXPECTED_NOT_AFTER"
    "$SECRET" tls-cert init-ca --name "$CA_NAME" --not-after "$NOT_AFTER" --out-dir "$OUT_FULL" ||
        die 1 ca.init msg="\"kunlun-secret tls-cert init-ca failed\""
fi

# ---------------------------------------------------------------- server certificate
if [ ! -e "$SERVER_FULL" ]; then CREATED+=("$SERVER_FULL"); fi
CREATED+=("$SERVER_KEY" "$SERVER_PEM")
issue_args=(tls-cert issue-server --ca-dir "$OUT_FULL")
for s in "${SANS[@]}"; do issue_args+=(--san "$s"); done
issue_args+=(--not-after ca --out-dir "$SERVER_FULL")
klog INFO ca.issue sans="\"$SANS_TEXT\"" not_after=ca
"$SECRET" "${issue_args[@]}" || die 1 ca.issue msg="\"kunlun-secret tls-cert issue-server failed\""

# ---------------------------------------------------------------- checks
show_json "$CA_PEM"
[ "$(json_count "$TMP_JSON")" -eq 1 ] || die 1 ca.check msg="\"ca.pem must hold exactly one certificate\"" path="\"$CA_PEM\""
CA_SUBJECT="$(json_field "$TMP_JSON" 1 subject)"
CA_NOT_AFTER="$(json_field "$TMP_JSON" 1 not_after)"
CA_SHA256="$(json_field "$TMP_JSON" 1 sha256_fingerprint)"
[ "$(json_field "$TMP_JSON" 1 is_ca)" = true ] || die 1 ca.check msg="\"ca.pem is not a CA certificate\"" path="\"$CA_PEM\""
if [ "$SERVER_ONLY" -eq 1 ]; then
    [ "$(json_field "$TMP_JSON" 1 valid_now)" = true ] || die 1 ca.check msg="\"the CA is not valid now\"" not_after="$CA_NOT_AFTER"
else
    [ "$CA_NOT_AFTER" = "$EXPECTED_NOT_AFTER" ] ||
        die 1 ca.check msg="\"the CA does not end at --not-after\"" not_after="$CA_NOT_AFTER" expected="$EXPECTED_NOT_AFTER"
    [ "$CA_SUBJECT" = "CN=$CA_NAME" ] ||
        die 1 ca.check msg="\"unexpected CA subject\"" subject="\"$CA_SUBJECT\"" expected="\"CN=$CA_NAME\""
fi

show_json "$SERVER_PEM"
[ "$(json_count "$TMP_JSON")" -eq 2 ] ||
    die 1 ca.check msg="\"server.pem must hold the server certificate followed by the CA certificate\"" path="\"$SERVER_PEM\""
LEAF_SUBJECT="$(json_field "$TMP_JSON" 1 subject)"
LEAF_ISSUER="$(json_field "$TMP_JSON" 1 issuer)"
LEAF_NOT_AFTER="$(json_field "$TMP_JSON" 1 not_after)"
LEAF_SHA256="$(json_field "$TMP_JSON" 1 sha256_fingerprint)"
LEAF_SANS="$(json_field "$TMP_JSON" 1 subject_alt_names | tr '[:upper:]' '[:lower:]' | paste -s -d , -)"
WANT_SANS="$(lower "$SANS_TEXT")"
[ "$(json_field "$TMP_JSON" 1 is_ca)" = false ] || die 1 ca.check msg="\"the server certificate is marked as a CA\""
[ "$LEAF_ISSUER" = "$CA_SUBJECT" ] ||
    die 1 ca.check msg="\"the server certificate is not issued by the CA\"" issuer="\"$LEAF_ISSUER\"" ca="\"$CA_SUBJECT\""
[ "$LEAF_NOT_AFTER" = "$CA_NOT_AFTER" ] ||
    die 1 ca.check msg="\"the server certificate does not end with the CA\"" not_after="$LEAF_NOT_AFTER" ca_not_after="$CA_NOT_AFTER"
[ "$LEAF_SANS" = "$WANT_SANS" ] ||
    die 1 ca.check msg="\"the server certificate names differ from --san\"" sans="\"$LEAF_SANS\"" expected="\"$WANT_SANS\""
[ "$(json_field "$TMP_JSON" 2 sha256_fingerprint)" = "$CA_SHA256" ] ||
    die 1 ca.check msg="\"server.pem does not end with the CA certificate of --out-dir\""

# ---------------------------------------------------------------- summary
if [[ "$CA_NOT_AFTER" =~ ^([0-9]{4})-([0-9]{2})-([0-9]{2})T([0-9]{2}):([0-9]{2}):([0-9]{2})Z$ ]]; then
    end_epoch=$(($(days_from_civil $((10#${BASH_REMATCH[1]})) $((10#${BASH_REMATCH[2]})) $((10#${BASH_REMATCH[3]}))) * 86400 +
        10#${BASH_REMATCH[4]} * 3600 + 10#${BASH_REMATCH[5]} * 60 + 10#${BASH_REMATCH[6]}))
    LOCAL_NOT_AFTER="$(time_text "$end_epoch" "$DATE_OFFSET_SECS")"
else
    LOCAL_NOT_AFTER="$CA_NOT_AFTER"
fi
klog INFO ca.check ca="\"$CA_SUBJECT\"" ca_sha256="$CA_SHA256" not_after="$CA_NOT_AFTER" local="\"$LOCAL_NOT_AFTER\""
klog INFO ca.check server="\"$LEAF_SUBJECT\"" server_sha256="$LEAF_SHA256" sans="\"$LEAF_SANS\"" not_after="$LEAF_NOT_AFTER"
klog INFO ca.done mode="$MODE" ca_pem="\"$CA_PEM\"" server_pem="\"$SERVER_PEM\"" server_key="\"$SERVER_KEY\""

printf '\nNext steps:\n'
printf '  1. Copy server.pem and server.key of %s to the gateway host (KUNLUN_TLS_CERT and\n' "$SERVER_FULL"
printf '     KUNLUN_TLS_KEY in its .env; server.key mode 0640 or 0600), keeping the old files until the new ones work.\n'
printf '  2. Restart the gateway outside trading hours and check that its startup log shows\n'
printf '     not_after=%s.\n' "$CA_NOT_AFTER"
if [ "$SERVER_ONLY" -eq 1 ]; then
    printf '  3. Clients keep their ca.pem; nothing has to be rebuilt or resent.\n'
else
    printf '  3. Hand out %s to clients (App packages, kunlun-cli --ca) when the gateway switches to\n' "$CA_PEM"
    printf '     this CA; clients with another CA stop connecting at that moment.\n'
    printf '  4. Back up %s: encrypt it (for example 7-Zip, AES-256, password in a password manager)\n' "$CA_KEY"
    printf '     and store it on a second offline medium. Never put ca.key on a server, a build machine,\n'
    printf '     a package or a synced folder.\n'
fi
printf '  Clients stop connecting at %s (%s), when the server certificate expires.\n' "$CA_NOT_AFTER" "$LOCAL_NOT_AFTER"
