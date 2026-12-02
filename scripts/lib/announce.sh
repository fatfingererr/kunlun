#!/usr/bin/env bash
# announce: system announcements from the dev scripts in scripts/dev, sent to the
# kunlun-system of this host with `kunlun-system announce` over its loopback administration
# interface (127.0.0.1:7779). Announcements are created on the kunlun-system host only, so a
# host without kunlun-system (the gateway host) announces through the proxy host
# (scripts/dev/announce.ps1).
#
# Source scripts/lib/klog.sh first, then devctl.sh when the script uses it, then this file:
#   source "$REPO_ROOT/scripts/lib/klog.sh"
#   source "$REPO_ROOT/scripts/lib/devctl.sh"
#   source "$REPO_ROOT/scripts/lib/announce.sh"
#
# The CLI is <KUNLUN_BIN_DIR>/kunlun-system (default target/release, relative to the repository
# root unless absolute). A script that builds before it stops runs the freshly built CLI against
# the kunlun-system still running: one without announcements answers 404, which the CLI reports
# as refused (exit 1).
#
# Nothing here ever holds up a stop or a start: a kunlun-system that does not answer, a missing
# binary, or a send that fails only logs a warning, and every function returns 0.
#
# Overridable through the environment:
#   KUNLUN_ANNOUNCE_LEAD_S  seconds between the announcement and the stop (default 5)
#   KUNLUN_OPERATOR         name kept in the announcement's audit trail (default $USER)
#
# Exit codes of `kunlun-system announce`: 0 done (a kunlun-dispatch acknowledged it, or the
# audience has no clients); 1 refused (the printed answer says why); 2 usage or connection error;
# 3 created, but no kunlun-dispatch acknowledged it within --wait.

ANNOUNCE_LIB_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
ANNOUNCE_ADMIN="127.0.0.1:7779"

# announce_bin
#   Prints the path of the kunlun-system binary.
announce_bin() {
    local dir="${KUNLUN_BIN_DIR:-target/release}"
    case "$dir" in
        /*) printf '%s/kunlun-system' "$dir" ;;
        *) printf '%s/%s/kunlun-system' "${KUNLUN_ROOT:-$ANNOUNCE_LIB_ROOT}" "$dir" ;;
    esac
}

# announce_operator
#   Prints KUNLUN_OPERATOR, otherwise the login name; nothing when neither is known.
announce_operator() {
    local op="${KUNLUN_OPERATOR:-${USER:-}}"
    if [ -z "$op" ]; then
        op="$(id -un 2>/dev/null || true)"
    fi
    printf '%s' "$op"
}

# announce_minutes_ok <value>
#   Whether <value> is a whole number of minutes from 1 to 10080 (seven days, the longest
#   one-off announcement kunlun-system accepts), written without leading zeros.
announce_minutes_ok() {
    case "$1" in
        '' | *[!0-9]* | 0*) return 1 ;;
    esac
    [ "${#1}" -le 5 ] && [ "$1" -ge 1 ] && [ "$1" -le 10080 ]
}

# announce_ready <step>
#   Whether kunlun-system answers on this host and its CLI exists; logs a warning when not.
announce_ready() {
    local step="$1" bin
    bin="$(announce_bin)"
    if ! command -v curl >/dev/null 2>&1; then
        klog WARN dev.announce step="$step" msg="curl not found, kunlun-system cannot be checked; skipped"
        return 1
    fi
    if ! curl -fsS --max-time 2 "http://$ANNOUNCE_ADMIN/health" >/dev/null 2>&1; then
        klog WARN dev.announce step="$step" msg="kunlun-system does not answer; skipped" admin="$ANNOUNCE_ADMIN"
        return 1
    fi
    if [ ! -x "$bin" ]; then
        klog WARN dev.announce step="$step" msg="kunlun-system binary not found; skipped" path="$bin"
        return 1
    fi
    return 0
}

# announce_result <step> <exit_code> [note]
#   Logs the outcome of one `kunlun-system announce` command; [note] follows a failure.
announce_result() {
    local step="$1" rc="$2" note="${3:-}" msg
    case "$rc" in
        0) klog INFO dev.announce step="$step" result=done; return 0 ;;
        1) msg="refused by kunlun-system (its answer is above; 404: it has no announcements)" ;;
        2) msg="usage or connection error" ;;
        3) msg="created, but no kunlun-dispatch acknowledged it in time; a dispatch that subscribes later still gets it while it lasts" ;;
        *) msg="kunlun-system announce failed" ;;
    esac
    if [ -n "$note" ]; then
        klog WARN dev.announce step="$step" exit="$rc" msg="$msg" next="$note"
    else
        klog WARN dev.announce step="$step" exit="$rc" msg="$msg"
    fi
}

# announce_before_stop <minutes> [code]
#   Announces a maintenance to every client and manager before the services stop: [code]
#   (default maintenance_upgrade, a maintenance code whose only parameter is minutes) with the
#   expected minutes as its parameter, shown for <minutes>, and ended by kunlun-system's next
#   start (--until-restart). Waits up to 3 s for kunlun-dispatch to acknowledge it, then for the
#   lead, so the clients see it before their connections close. Skipped without a wait when
#   kunlun-system does not answer or its binary is missing.
announce_before_stop() {
    local minutes="$1" code="${2:-maintenance_upgrade}" lead="${KUNLUN_ANNOUNCE_LEAD_S:-5}"
    local bin op request_id rc=0
    local args=()

    case "$lead" in
        '' | *[!0-9]*)
            klog WARN dev.announce msg="KUNLUN_ANNOUNCE_LEAD_S is not a whole number of seconds; using 5" value="$lead"
            lead=5
            ;;
    esac
    announce_ready before_stop || return 0
    bin="$(announce_bin)"
    op="$(announce_operator)"
    request_id="maint-$(date -u +%Y%m%dT%H%M%SZ)-$$"
    args=(announce send --code "$code" --param "minutes=$minutes" --minutes "$minutes" --until-restart --audience all)
    if [ -n "$op" ]; then
        args+=(--operator "$op")
    fi
    args+=(--request-id "$request_id" --wait 3)

    klog INFO dev.announce step=before_stop code="$code" minutes="$minutes" operator="$op" request_id="$request_id"
    "$bin" "${args[@]}" || rc=$?
    announce_result before_stop "$rc" "stopping anyway"
    klog INFO dev.announce step=lead wait.s="$lead"
    sleep "$lead"
    return 0
}

# announce_after_start
#   Once the services are back: ends every maintenance notice still in force (one sent by hand
#   without --until-restart; the one of announce_before_stop already ended when kunlun-system
#   started), then announces maintenance_done to every client and manager for 10 minutes.
announce_after_start() {
    local bin op rc=0
    local who=()

    announce_ready after_start || return 0
    bin="$(announce_bin)"
    op="$(announce_operator)"
    if [ -n "$op" ]; then
        who=(--operator "$op")
    fi

    klog INFO dev.announce step=end_maintenance category=maintenance operator="$op"
    "$bin" announce end --category maintenance --reason "maintenance finished" ${who[@]+"${who[@]}"} || rc=$?
    announce_result end_maintenance "$rc"

    rc=0
    klog INFO dev.announce step=done code=maintenance_done minutes=10 operator="$op"
    "$bin" announce send --code maintenance_done --minutes 10 --audience all ${who[@]+"${who[@]}"} || rc=$?
    announce_result done "$rc"
    return 0
}
