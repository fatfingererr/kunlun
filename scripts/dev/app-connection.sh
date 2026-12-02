#!/usr/bin/env bash
# app-connection: connection profiles and CA certificate checks shared by run-client.sh and pack-client.sh
# (Linux/macOS, Git Bash).
#
# Source it after scripts/lib/klog.sh; it only defines functions and does nothing when it is loaded:
#   source "$SCRIPT_DIR/app-connection.sh"
# The functions return 0 or 1 and leave their results in AC_* variables; call them as conditions
# (if ! app_connection_check_ca ...; then ...), which also keeps set -e from stopping inside them.
#
# Connection profiles are the connection.env files of the Apps: configs/app-connection/<profile>.env, dev (the
# local gateway of start-all) and release. app_connection_profile_path is the only place that decides where a
# profile lives. A connection file has the dotenv syntax of the Apps and the keys KUNLUN_GATEWAY_ADDR,
# KUNLUN_GATEWAY_BACKUP_PORTS, KUNLUN_TLS_CA and, for the manager App only, KUNLUN_MANAGER_DIRECT_ADDR.
#
# CA source of a profile (app_connection_ca_source): --ca when given; else dev takes the development gateway's
# logs/gateway-dev-ca.pem, release takes $KUNLUN_RELEASE_CA or ~/kunlun-ca/ca.pem (where publish-update.ps1
# puts the release CA on the build Mac).
#
# CA checks (app_connection_check_ca), in this order:
#   1. The file exists.
#   2. It holds at least one CERTIFICATE block and no PRIVATE KEY text.
#   3. Every certificate decodes (openssl x509) and is a CA (basic constraints CA:TRUE; read with
#      openssl x509 -ext basicConstraints, or from the -text output where -ext is missing, as in the
#      LibreSSL of macOS).
#   4. release only: at least one certificate is valid now (all expired: refused; none valid yet: refused), and
#      the latest end of validity is at least 30 days away unless allowed. dev skips the validity check: the
#      development gateway makes a new CA at every start.
#   5. The result names the subject, the end of validity in UTC and in UTC+08:00, the days left and the SHA-256
#      fingerprint of the certificate that ends last (the fingerprints of all of them with several certificates).
#
# A connection file whose gateway address is reachable from the internet must never be tracked by git
# (app_connection_guard): a public address belongs in a connection file outside the repository.
#
# Runs under bash 3.2 with the BSD tools of macOS; needs openssl for the CA checks.

# Path of the connection profile $2 ('dev' or 'release') in the repository $1
app_connection_profile_path() {
    printf '%s/configs/app-connection/%s.env\n' "$1" "$2"
}

# CA certificate of the release profile when neither --ca nor $KUNLUN_RELEASE_CA names one
app_connection_default_release_ca() {
    printf '%s/kunlun-ca/ca.pem\n' "$HOME"
}

# CA certificate of the dev profile in the repository $1: written by the development gateway at every start
app_connection_dev_ca() {
    printf '%s/logs/gateway-dev-ca.pem\n' "$1"
}

# Fewer days than this before the end of validity refuse a release CA (unless allowed)
app_connection_ca_min_days() { printf '30\n'; }

# Offset in seconds of the local time shown next to UTC times
app_connection_local_offset() { printf '28800\n'; }

ac_abs_path() {
    case "$1" in
        /* | [A-Za-z]:[\\/]*) printf '%s\n' "$1" ;;
        *) printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

ac_sha256_file() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum <"$1" | awk '{ print $1 }'
    else
        shasum -a 256 <"$1" | awk '{ print $1 }'
    fi
}

# Days since 1970-01-01 of the proleptic Gregorian date $1-$2-$3
ac_days_from_civil() {
    local y="$1" m="$2" d="$3"
    if [ "$m" -le 2 ]; then y=$((y - 1)); fi
    local era=$(( (y >= 0 ? y : y - 399) / 400 ))
    local yoe=$((y - era * 400))
    local doy=$(( (153 * (m + (m > 2 ? -3 : 9)) + 2) / 5 + d - 1 ))
    local doe=$((yoe * 365 + yoe / 4 - yoe / 100 + doy))
    printf '%s\n' $((era * 146097 + doe - 719468))
}

# "Y M D" of the day $1 days after 1970-01-01
ac_civil_from_days() {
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

# Seconds since the epoch $1 as text: YYYY-MM-DDTHH:MM:SSZ, or with the offset $2 (seconds east of UTC) as
# YYYY-MM-DD HH:MM:SS +HH:MM
ac_time_text() {
    local offset="${2:-0}"
    local t=$(($1 + offset))
    local secs=$((t % 86400)) ymd
    ymd="$(ac_civil_from_days $((t / 86400)))"
    # shellcheck disable=SC2086
    set -- $ymd
    if [ "$offset" -eq 0 ]; then
        printf '%04d-%02d-%02dT%02d:%02d:%02dZ\n' "$1" "$2" "$3" $((secs / 3600)) $((secs % 3600 / 60)) $((secs % 60))
    else
        printf '%04d-%02d-%02d %02d:%02d:%02d +%02d:%02d\n' "$1" "$2" "$3" $((secs / 3600)) $((secs % 3600 / 60)) $((secs % 60)) \
            $((offset / 3600)) $((offset % 3600 / 60))
    fi
}

# Seconds since the epoch of an openssl date such as "Jan 31 15:59:59 2027 GMT"; fails for anything else
ac_openssl_time_epoch() {
    local mon m day hms y hh mi ss
    # shellcheck disable=SC2086
    set -- $1
    [ "$#" -ge 4 ] || return 1
    mon="$1" day="$2" hms="$3" y="$4"
    case "$mon" in
        Jan) m=1 ;; Feb) m=2 ;; Mar) m=3 ;; Apr) m=4 ;; May) m=5 ;; Jun) m=6 ;;
        Jul) m=7 ;; Aug) m=8 ;; Sep) m=9 ;; Oct) m=10 ;; Nov) m=11 ;; Dec) m=12 ;;
        *) return 1 ;;
    esac
    case "$day$y" in *[!0-9]*) return 1 ;; esac
    case "$hms" in [0-9][0-9]:[0-9][0-9]:[0-9][0-9]) ;; *) return 1 ;; esac
    hh=$((10#${hms%%:*}))
    mi=${hms#*:}
    mi=$((10#${mi%%:*}))
    ss=$((10#${hms##*:}))
    printf '%s\n' $(( $(ac_days_from_civil "$((10#$y))" "$m" "$((10#$day))") * 86400 + hh * 3600 + mi * 60 + ss ))
}

# host:port with a DNS name, IPv4 address, or bracketed IPv6 address, and a port of 1-65535
app_connection_valid_host_port() {
    local re='^([A-Za-z0-9._-]+|\[[0-9A-Fa-f:.]+\]):([0-9]{1,5})$'
    [[ "$1" =~ $re ]] || return 1
    local port=$((10#${BASH_REMATCH[2]}))
    [ "$port" -ge 1 ] && [ "$port" -le 65535 ]
}

# Prints the KUNLUN_GATEWAY_BACKUP_PORTS value of $1: none (any case), or 1 to 4 different ports of 1-65535
# separated by commas, without blanks and leading zeros. Fails for anything else.
app_connection_backup_ports_value() {
    local value="${1//[[:space:]]/}"
    case "$value" in
        [Nn][Oo][Nn][Ee])
            printf 'none\n'
            return 0
            ;;
    esac
    local re='^[0-9]{1,5}(,[0-9]{1,5}){0,3}$'
    [[ "$value" =~ $re ]] || return 1
    local item port out="" items
    IFS=, read -r -a items <<<"$value"
    for item in "${items[@]}"; do
        port=$((10#$item))
        { [ "$port" -ge 1 ] && [ "$port" -le 65535 ]; } || return 1
        case ",$out," in *",$port,"*) return 1 ;; esac
        out="${out:+$out,}$port"
    done
    printf '%s\n' "$out"
}

# Prints KEY<TAB>VALUE per setting of the connection file $1 with the dotenv rules of the Apps (BOM, comments,
# export, quotes, inline comments after a blank); fails with the reason on its last line when it does not parse
ac_read_dotenv() {
    awk '
        function fail(msg) { print msg; bad = 1; exit 1 }
        {
            line = $0
            sub(/\r$/, "", line)
            if (NR == 1 && substr(line, 1, 3) == "\357\273\277") line = substr(line, 4)
            sub(/^[ \t]+/, "", line)
            if (line == "" || substr(line, 1, 1) == "#") next
            if (line ~ /^export[ \t]/) sub(/^export[ \t]+/, "", line)
            eq = index(line, "=")
            if (eq == 0) fail("line " NR ": expected KEY=VALUE")
            key = substr(line, 1, eq - 1)
            sub(/[ \t]+$/, "", key)
            if (key !~ /^[A-Za-z_][A-Za-z0-9_]*$/) fail("line " NR ": invalid variable name \"" key "\"")
            raw = substr(line, eq + 1)
            rest = raw
            sub(/^[ \t]+/, "", rest)
            c = substr(rest, 1, 1)
            after = ""
            if (c == "\047") {
                body = substr(rest, 2)
                end = index(body, "\047")
                if (end == 0) fail("line " NR ": unterminated single-quoted value")
                value = substr(body, 1, end - 1)
                after = substr(body, end + 1)
            } else if (c == "\"") {
                value = ""
                n = length(rest)
                closed = 0
                i = 2
                while (i <= n) {
                    ch = substr(rest, i, 1)
                    if (ch == "\"") { closed = 1; break }
                    if (ch == "\\" && i < n) {
                        e = substr(rest, i + 1, 1)
                        if (e == "n") value = value "\n"
                        else if (e == "r") value = value "\r"
                        else if (e == "t") value = value "\t"
                        else if (e == "\"" || e == "\\" || e == "$") value = value e
                        else value = value "\\" e
                        i += 2
                        continue
                    }
                    value = value ch
                    i++
                }
                if (!closed) fail("line " NR ": unterminated double-quoted value")
                after = substr(rest, i + 1)
            } else {
                v = raw
                p = match(v, /[ \t]#/)
                if (p > 0) v = substr(v, 1, p - 1)
                sub(/^[ \t]+/, "", v)
                sub(/[ \t]+$/, "", v)
                value = v
            }
            sub(/^[ \t]+/, "", after)
            if (after != "" && substr(after, 1, 1) != "#") fail("line " NR ": unexpected text after the closing quote")
            print key "\t" value
        }
    ' "$1"
}

# Checks the connection file $1; $2 = 1 (App packages) refuses a KUNLUN_TLS_CA that does not list certs/ca.pem,
# where packages put the CA, otherwise that is a warning. Sets AC_PROBLEM, AC_WARNINGS (one per line),
# AC_ADDR, AC_HOST, AC_BACKUP_PORTS (as written, empty for the default), AC_CA_CANDIDATES (;-separated) and
# AC_FILE_SHA256.
app_connection_check_file() {
    local path="$1" require_certs="${2:-0}" lines key value addr="" backup="" ca="" direct="" listed=0 c rest
    AC_PROBLEM=""
    AC_WARNINGS=""
    AC_ADDR=""
    AC_HOST=""
    AC_BACKUP_PORTS=""
    AC_CA_CANDIDATES=""
    AC_FILE_SHA256=""
    if [ ! -f "$path" ]; then
        AC_PROBLEM="connection file not found"
        # A git-ignored profile is made from its committed template
        if [ -f "$path.example" ]; then
            AC_PROBLEM="connection file not found; copy ${path##*/}.example to ${path##*/} and set its gateway address"
        fi
        return 1
    fi
    if ! lines="$(ac_read_dotenv "$path")"; then AC_PROBLEM="${lines##*$'\n'}"; return 1; fi
    while IFS=$'\t' read -r key value; do
        [ -n "$key" ] || continue
        case "$key" in
            KUNLUN_GATEWAY_ADDR) addr="$value" ;;
            KUNLUN_GATEWAY_BACKUP_PORTS) backup="$value" ;;
            KUNLUN_TLS_CA) ca="$value" ;;
            KUNLUN_MANAGER_DIRECT_ADDR) direct="$value" ;;
            *) AC_WARNINGS="$AC_WARNINGS${AC_WARNINGS:+$'\n'}$key is not a connection setting; the Apps ignore it" ;;
        esac
    done <<EOF
$lines
EOF
    if [ -z "$addr" ]; then AC_PROBLEM="KUNLUN_GATEWAY_ADDR is missing or empty"; return 1; fi
    if ! app_connection_valid_host_port "$addr"; then
        AC_PROBLEM="KUNLUN_GATEWAY_ADDR \"$addr\" is not host:port with a port of 1-65535"
        return 1
    fi
    AC_ADDR="$addr"
    AC_HOST="${addr%:*}"
    AC_HOST="${AC_HOST#[}"
    AC_HOST="${AC_HOST%]}"
    backup="${backup//[[:space:]]/}"
    if [ -n "$backup" ]; then
        if ! app_connection_backup_ports_value "$backup" >/dev/null; then
            AC_PROBLEM="KUNLUN_GATEWAY_BACKUP_PORTS \"$backup\" is not 1 to 4 different ports of 1-65535 separated by commas, or none"
            return 1
        fi
        AC_BACKUP_PORTS="$backup"
    fi
    direct="${direct//[[:space:]]/}"
    if [ -n "$direct" ] && ! app_connection_valid_host_port "$direct"; then
        AC_PROBLEM="KUNLUN_MANAGER_DIRECT_ADDR \"$direct\" is not host:port"
        return 1
    fi
    case "$ca" in *[![:space:]]*) ;; *) ca="certs/ca.pem;ca.pem" ;; esac
    rest="$ca;"
    while [ -n "$rest" ]; do
        c="${rest%%;*}"
        rest="${rest#*;}"
        c="${c#"${c%%[![:space:]]*}"}"
        c="${c%"${c##*[![:space:]]}"}"
        [ -n "$c" ] || continue
        AC_CA_CANDIDATES="$AC_CA_CANDIDATES${AC_CA_CANDIDATES:+;}$c"
        c="${c//\\//}"
        c="${c#./}"
        case "$(printf '%s' "$c" | tr 'A-Z' 'a-z')" in certs/ca.pem) listed=1 ;; esac
    done
    if [ -z "$AC_CA_CANDIDATES" ]; then AC_PROBLEM="KUNLUN_TLS_CA \"$ca\" names no file"; return 1; fi
    if [ "$listed" -eq 0 ]; then
        if [ "$require_certs" = 1 ]; then
            AC_PROBLEM="KUNLUN_TLS_CA \"$ca\" does not list certs/ca.pem, where the CA certificate is put"
            return 1
        fi
        AC_WARNINGS="$AC_WARNINGS${AC_WARNINGS:+$'\n'}KUNLUN_TLS_CA \"$ca\" does not list certs/ca.pem, where the CA certificate is put"
    fi
    AC_FILE_SHA256="$(ac_sha256_file "$path")"
    return 0
}

# Whether the gateway host $1 is reachable from the internet (0) or not (1): everything except loopback,
# private, link-local and 100.64.0.0/10 (carrier-grade NAT, Tailscale) addresses, IPv6 loopback, unique-local
# and link-local addresses, localhost, names without a dot and *.ts.net names (Tailscale)
app_connection_is_public_host() {
    local h a b c d
    h="$(printf '%s' "$1" | tr 'A-Z' 'a-z')"
    h="${h#[}"
    h="${h%]}"
    local re='^([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})\.([0-9]{1,3})$'
    if [[ "$h" =~ $re ]]; then
        a=$((10#${BASH_REMATCH[1]}))
        b=$((10#${BASH_REMATCH[2]}))
        c=$((10#${BASH_REMATCH[3]}))
        d=$((10#${BASH_REMATCH[4]}))
        [ "$a" -le 255 ] && [ "$b" -le 255 ] && [ "$c" -le 255 ] && [ "$d" -le 255 ] || return 0
        [ "$a" -eq 127 ] || [ "$a" -eq 10 ] || [ "$a" -eq 0 ] && return 1
        [ "$a" -eq 172 ] && [ "$b" -ge 16 ] && [ "$b" -le 31 ] && return 1
        [ "$a" -eq 192 ] && [ "$b" -eq 168 ] && return 1
        [ "$a" -eq 169 ] && [ "$b" -eq 254 ] && return 1
        [ "$a" -eq 100 ] && [ "$b" -ge 64 ] && [ "$b" -le 127 ] && return 1
        return 0
    fi
    case "$h" in
        *:*)
            case "$h" in
                ::1 | 0:0:0:0:0:0:0:1 | fc* | fd* | fe8* | fe9* | fea* | feb*) return 1 ;;
            esac
            return 0
            ;;
        localhost | *.localhost | *.ts.net) return 1 ;;
        *.*) return 0 ;;
    esac
    return 1
}

# Refuses (1) the connection file $1 when its gateway host $2 is public and git tracks the file. Sets
# AC_PROBLEM, and AC_WARNING when git is missing, so the file could not be checked.
app_connection_guard() {
    local path="$1" host="$2" dir
    AC_PROBLEM=""
    AC_WARNING=""
    app_connection_is_public_host "$host" || return 0
    if ! command -v git >/dev/null 2>&1; then
        AC_WARNING="the gateway host $host is a public address and git is not found to check that git does not track the file"
        return 0
    fi
    dir="$(cd "$(dirname "$path")" && pwd)" || return 0
    if git -C "$dir" ls-files --error-unmatch -- "$(basename "$path")" >/dev/null 2>&1; then
        AC_PROBLEM="the gateway host $host is a public address and git tracks the file; a public address must never be committed: move the file out of the repository (git rm --cached) and pass it with --connection-file"
        return 1
    fi
    return 0
}

# The CA source of profile $2 in the repository $1 with the --ca value $3: sets AC_CA_PATH and AC_CA_ORIGIN
# (argument, dev_gateway, KUNLUN_RELEASE_CA or default)
app_connection_ca_source() {
    if [ -n "$3" ]; then
        AC_CA_PATH="$(ac_abs_path "$3")"
        AC_CA_ORIGIN=argument
    elif [ "$2" = dev ]; then
        AC_CA_PATH="$(app_connection_dev_ca "$1")"
        AC_CA_ORIGIN=dev_gateway
    elif [ -n "${KUNLUN_RELEASE_CA:-}" ]; then
        AC_CA_PATH="$(ac_abs_path "$KUNLUN_RELEASE_CA")"
        AC_CA_ORIGIN=KUNLUN_RELEASE_CA
    else
        AC_CA_PATH="$(app_connection_default_release_ca)"
        AC_CA_ORIGIN=default
    fi
}

# Whether the certificate in the PEM file $1 is a CA: openssl x509 -ext basicConstraints, or the Basic
# Constraints of the -text output where -ext is missing
ac_cert_is_ca() {
    local out
    if out="$(openssl x509 -in "$1" -noout -ext basicConstraints 2>/dev/null)"; then
        case "$out" in *CA:TRUE*) return 0 ;; esac
        return 1
    fi
    ac_cert_is_ca_text "$1"
}

ac_cert_is_ca_text() {
    openssl x509 -in "$1" -noout -text 2>/dev/null |
        awk '/X509v3 Basic Constraints/ { getline; if ($0 ~ /CA:TRUE/) found = 1; exit } END { exit found ? 0 : 1 }'
}

# The value after "<name>=" of an openssl x509 -noout -<option> line, leading blanks removed
ac_openssl_field() {
    local v="${1#*=}"
    printf '%s' "${v#"${v%%[![:space:]]*}"}"
}

# Checks the CA certificate file $1 with the rules in the header for the profile $2 (dev skips the validity
# check); $3 = 1 accepts a release CA with fewer than 30 days left. Sets AC_PROBLEM, AC_WARNINGS, AC_CA_COUNT,
# AC_CA_SUBJECT, AC_CA_NOT_AFTER (UTC), AC_CA_NOT_AFTER_LOCAL, AC_CA_DAYS_LEFT, AC_CA_FINGERPRINTS
# (comma-separated) and AC_CA_SUMMARY (key=value text for the log). $AC_NOW, when set, replaces the clock
# (seconds since the epoch).
app_connection_check_ca() {
    local path="$1" profile="$2" allow="${3:-0}" tmp f n=0 subject end start fp end_s start_s
    local now last_end=-1 last_subject="" expired=0 valid=0 diff min_days
    AC_PROBLEM=""
    AC_WARNINGS=""
    AC_CA_COUNT=0
    AC_CA_SUBJECT=""
    AC_CA_NOT_AFTER=""
    AC_CA_NOT_AFTER_LOCAL=""
    AC_CA_DAYS_LEFT=0
    AC_CA_FINGERPRINTS=""
    AC_CA_SUMMARY=""
    if [ ! -f "$path" ]; then AC_PROBLEM="CA certificate not found"; return 1; fi
    if grep -a -q -F -e 'PRIVATE KEY' -- "$path"; then
        AC_PROBLEM="the file contains a private key; pass the CA certificate (ca.pem) only"
        return 1
    fi
    if ! grep -a -q -F -e '-----BEGIN CERTIFICATE-----' -- "$path"; then
        AC_PROBLEM="not a PEM certificate (no -----BEGIN CERTIFICATE----- block)"
        return 1
    fi
    if ! command -v openssl >/dev/null 2>&1; then
        AC_PROBLEM="openssl is required to check the CA certificate"
        return 1
    fi
    now="${AC_NOW:-$(date -u +%s)}"
    if ! tmp="$(mktemp -d "${TMPDIR:-/tmp}/kunlun-ca-check.XXXXXX")"; then
        AC_PROBLEM="cannot create a temporary directory"
        return 1
    fi
    awk -v dir="$tmp" '
        { sub(/\r$/, "") }
        /-----BEGIN CERTIFICATE-----/ { n++; f = dir "/cert" n ".pem"; inside = 1 }
        inside { print > f }
        /-----END CERTIFICATE-----/ { if (inside) { close(f); inside = 0 } }
    ' "$path"
    for f in "$tmp"/cert*.pem; do
        [ -f "$f" ] || continue
        n=$((n + 1))
        if ! openssl x509 -in "$f" -noout >/dev/null 2>&1; then
            AC_PROBLEM="certificate $n is not a valid X.509 certificate"
            rm -rf -- "$tmp"
            return 1
        fi
        subject="$(openssl x509 -in "$f" -noout -subject -nameopt RFC2253 2>/dev/null)" ||
            subject="$(openssl x509 -in "$f" -noout -subject 2>/dev/null)" || subject="subject="
        subject="$(ac_openssl_field "$subject")"
        if ! ac_cert_is_ca "$f"; then
            AC_PROBLEM="certificate $n ($subject) is not a CA certificate"
            rm -rf -- "$tmp"
            return 1
        fi
        end="$(ac_openssl_field "$(openssl x509 -in "$f" -noout -enddate 2>/dev/null)")"
        start="$(ac_openssl_field "$(openssl x509 -in "$f" -noout -startdate 2>/dev/null)")"
        fp="$(ac_openssl_field "$(openssl x509 -in "$f" -noout -fingerprint -sha256 2>/dev/null)")"
        fp="$(printf '%s' "$fp" | tr 'a-f' 'A-F')"
        if ! end_s="$(ac_openssl_time_epoch "$end")" || ! start_s="$(ac_openssl_time_epoch "$start")"; then
            AC_PROBLEM="certificate $n: cannot read its validity (\"$start\", \"$end\")"
            rm -rf -- "$tmp"
            return 1
        fi
        AC_CA_FINGERPRINTS="$AC_CA_FINGERPRINTS${AC_CA_FINGERPRINTS:+,}$fp"
        if [ "$end_s" -lt "$now" ]; then expired=$((expired + 1)); fi
        if [ "$start_s" -le "$now" ] && [ "$end_s" -ge "$now" ]; then valid=$((valid + 1)); fi
        if [ "$end_s" -gt "$last_end" ]; then
            last_end="$end_s"
            last_subject="$subject"
        fi
    done
    rm -rf -- "$tmp"
    if [ "$n" -eq 0 ]; then AC_PROBLEM="not a PEM certificate (no complete CERTIFICATE block)"; return 1; fi
    AC_CA_COUNT="$n"
    AC_CA_SUBJECT="$last_subject"
    AC_CA_NOT_AFTER="$(ac_time_text "$last_end")"
    AC_CA_NOT_AFTER_LOCAL="$(ac_time_text "$last_end" "$(app_connection_local_offset)")"
    diff=$((last_end - now))
    if [ "$diff" -ge 0 ]; then AC_CA_DAYS_LEFT=$((diff / 86400)); else AC_CA_DAYS_LEFT=$(( -((-diff + 86399) / 86400) )); fi
    AC_CA_SUMMARY="ca=\"$path\" subject=\"$AC_CA_SUBJECT\" not_after=$AC_CA_NOT_AFTER not_after_local=\"$AC_CA_NOT_AFTER_LOCAL\" days_left=$AC_CA_DAYS_LEFT sha256=$AC_CA_FINGERPRINTS"
    if [ "$n" -gt 1 ]; then AC_CA_SUMMARY="$AC_CA_SUMMARY certificates=$n"; fi
    if [ "$profile" = release ]; then
        if [ "$expired" -eq "$n" ]; then
            AC_PROBLEM="the CA certificate expired at $AC_CA_NOT_AFTER"
            return 1
        fi
        if [ "$valid" -eq 0 ]; then
            AC_PROBLEM="no certificate of the file is valid yet; check the clock of this machine"
            return 1
        fi
        min_days="$(app_connection_ca_min_days)"
        if [ "$diff" -lt $((min_days * 86400)) ]; then
            local msg="the CA certificate ends at $AC_CA_NOT_AFTER, in $AC_CA_DAYS_LEFT days, under the $min_days days a package needs"
            if [ "$allow" != 1 ]; then
                AC_PROBLEM="$msg; prepare its successor, or pass --allow-expiring-ca"
                return 1
            fi
            AC_WARNINGS="$msg; allowed by --allow-expiring-ca"
        fi
    fi
    return 0
}

# Writes <exe dir $1>/connection.env (the header line $4, then the connection file $2 with LF line ends) and
# copies the CA certificate $3 to <exe dir>/certs/ca.pem, so that an App started from there finds both
app_connection_stage() {
    local dir="$1" conn="$2" ca="$3" header="$4"
    mkdir -p "$dir/certs" || return 1
    {
        printf '# %s\n' "$header"
        awk 'NR == 1 && substr($0, 1, 3) == "\357\273\277" { $0 = substr($0, 4) } { sub(/\r$/, ""); print }' "$conn"
    } >"$dir/connection.env.tmp" || return 1
    mv -f -- "$dir/connection.env.tmp" "$dir/connection.env" || return 1
    cp -- "$ca" "$dir/certs/ca.pem"
}
