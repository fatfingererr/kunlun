#!/usr/bin/env bash
# devctl: shared helpers for the per-host dev scripts in scripts/dev
# (start-gateway-host.sh, start-proxy-host.sh, start-<svc>.sh, stop-<svc>.sh, ...).
#
# Source scripts/lib/klog.sh first, then this file:
#   source "$REPO_ROOT/scripts/lib/klog.sh"
#   source "$REPO_ROOT/scripts/lib/devctl.sh"
#
# Every path is relative to the repository root, which is also the working
# directory of the services (data/ and logs/ in the configs resolve against it).
#
# Overridable through the environment or the env file:
#   KUNLUN_CONFIG_DIR      config directory           (default configs/dev)
#   KUNLUN_CARGO_FEATURES  cargo features of the server builds of prepare-host.sh
#                          (default none; e.g. kunlun-quote/cn-vendor-sources)
#   KUNLUN_LOG_DIR         log directory              (default logs)
#   KUNLUN_BIN_DIR         directory of the binaries  (default target/release)
#   KUNLUN_ENV_FILE        env file with host addresses and secrets (default .env)
#   RUST_LOG               log level for the services (default info)
#
# When sourced, the env file (KUNLUN_ENV_FILE, otherwise <repo>/.env) is loaded
# with `set -a` so every service started from here inherits its variables.
# Variables the caller already set keep their values, the same precedence the
# services apply. A missing file is skipped: the configs fall back to loopback
# addresses, and only KUNLUN_CLORDID_KEY (reported by account) and
# KUNLUN_DB_PASSWORD (reported by data) are then missing. The defaults above
# apply after the file is loaded, and KUNLUN_CONFIG_DIR is exported, so a
# configuration that names its own files as ${KUNLUN_CONFIG_DIR}/... (the
# children of kunlun-system) reads the same directory.

KUNLUN_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"

# devctl_load_env
#   Exports every assignment of the env file into the current shell. Values
#   with `$` must be single-quoted in the file (see .env.example), which keeps
#   the shell and the services reading the same value.
devctl_load_env() {
    local file="${KUNLUN_ENV_FILE:-$KUNLUN_ROOT/.env}" name preset=()
    case "$file" in
        /*) ;;
        *) file="$KUNLUN_ROOT/$file" ;;
    esac
    if [ ! -f "$file" ]; then
        klog INFO dev.env file="$file" state=not_found
        return 0
    fi
    # Remember variables that are already set so the file cannot override them.
    for name in $(sed -nE 's/^[[:space:]]*(export[[:space:]]+)?([A-Za-z_][A-Za-z0-9_]*)=.*/\2/p' "$file"); do
        if [ -n "${!name+x}" ]; then
            preset+=("$name=${!name}")
        fi
    done
    set -a
    # shellcheck disable=SC1090
    . "$file"
    set +a
    for name in ${preset[@]+"${preset[@]}"}; do
        export "$name"
    done
    klog INFO dev.env file="$file" state=loaded \
        keys="$(grep -cE '^[[:space:]]*(export[[:space:]]+)?[A-Za-z_][A-Za-z0-9_]*=' "$file" || true)" \
        kept_from_caller="${#preset[@]}"
}

devctl_load_env

KUNLUN_CONFIG_DIR="${KUNLUN_CONFIG_DIR:-configs/dev}"
KUNLUN_CARGO_FEATURES="${KUNLUN_CARGO_FEATURES:-}"
KUNLUN_LOG_DIR="${KUNLUN_LOG_DIR:-logs}"
KUNLUN_BIN_DIR="${KUNLUN_BIN_DIR:-target/release}"
export KUNLUN_CONFIG_DIR

# devctl_dma_enabled [dispatch.toml]
#   Succeeds when the [dma] section of the dispatch configuration (default
#   <config_dir>/dispatch/dispatch.toml) has enabled = true, that is when
#   dispatch listens for DMA clients; an absent key, section or file is off,
#   like dispatch's own default.
devctl_dma_enabled() {
    local file="${1:-$KUNLUN_CONFIG_DIR/dispatch/dispatch.toml}"
    case "$file" in
        /*) ;;
        *) file="$KUNLUN_ROOT/$file" ;;
    esac
    [ -f "$file" ] || return 1
    awk '
        /^[[:space:]]*\[/ { in_dma = ($0 ~ /^[[:space:]]*\[dma\][[:space:]]*(#.*)?$/); next }
        in_dma && /^[[:space:]]*enabled[[:space:]]*=/ {
            v = $0
            sub(/^[^=]*=[[:space:]]*/, "", v)
            sub(/[[:space:]]*(#.*)?$/, "", v)
            found = (v == "true")
        }
        END { exit found ? 0 : 1 }
    ' "$file"
}

# devctl_start <svc> [log_name]
#   Runs <bin_dir>/kunlun-<svc> --config <config_dir>/<svc>/<svc>.toml in the
#   background, detached from the terminal (nohup + setsid) so closing the
#   screen or pressing Ctrl+C in it never stops the service. stdout and stderr
#   are appended to <log_dir>/<log_name>.log (log_name defaults to <svc>).
devctl_start() {
    local svc="$1" log_name="${2:-$1}"
    local bin="$KUNLUN_BIN_DIR/kunlun-$svc"
    local cfg="$KUNLUN_CONFIG_DIR/$svc/$svc.toml"
    local log="$KUNLUN_LOG_DIR/$log_name.log"

    cd "$KUNLUN_ROOT" || return 1
    if [ ! -x "$bin" ]; then
        klog ERROR "dev.$svc.start" msg="binary not found" path="$bin" hint="run scripts/dev/prepare-host.sh first"
        return 1
    fi
    if [ ! -f "$cfg" ]; then
        klog ERROR "dev.$svc.start" msg="config not found" path="$cfg"
        return 1
    fi
    mkdir -p "$KUNLUN_LOG_DIR"

    RUST_LOG="${RUST_LOG:-info}" nohup setsid "$bin" --config "$cfg" </dev/null >>"$log" 2>&1 &
    local pid=$!
    disown 2>/dev/null || true
    klog INFO "dev.$svc.start" pid="$pid" config="$cfg" log="$log" rust.log="${RUST_LOG:-info}"
}

# devctl_stop <pattern> <name> [timeout_sec]
#   Sends SIGTERM to every process whose command line matches <pattern> (an
#   extended regex), waits for them to exit so they can shut down gracefully,
#   and sends SIGKILL to whatever is left after timeout_sec (default 30).
#   Bracket the first letter of the pattern, e.g. '[k]unlun-order --config',
#   so it never matches the shell that runs this function.
devctl_stop() {
    local pattern="$1" name="$2" timeout="${3:-30}"
    local ticks=0 limit=$(( ${3:-30} * 10 ))

    if ! pgrep -f "$pattern" >/dev/null 2>&1; then
        klog INFO "dev.$name.stop" state=not_running
        return 0
    fi
    pkill -TERM -f "$pattern" 2>/dev/null || true
    while pgrep -f "$pattern" >/dev/null 2>&1; do
        if [ "$ticks" -ge "$limit" ]; then
            klog WARN "dev.$name.stop" msg="graceful stop timed out; sending SIGKILL" timeout.s="$timeout"
            pkill -KILL -f "$pattern" 2>/dev/null || true
            break
        fi
        sleep 0.1
        ticks=$((ticks + 1))
    done
    klog INFO "dev.$name.stop" state=stopped
}

# devctl_wait_port <port> <name> [timeout_sec]
#   Waits until a local TCP listener is bound on <port> (default timeout 60s).
#   Returns non-zero and logs a warning on timeout.
devctl_wait_port() {
    local port="$1" name="$2" timeout="${3:-60}"
    local ticks=0 limit=$(( ${3:-60} * 10 ))

    while ! ss -ltn 2>/dev/null | grep -qE ":$port[[:space:]]"; do
        if [ "$ticks" -ge "$limit" ]; then
            klog WARN "dev.$name.wait" port="$port" msg="port not listening yet" timeout.s="$timeout"
            return 1
        fi
        sleep 0.1
        ticks=$((ticks + 1))
    done
    klog INFO "dev.$name.wait" port="$port" state=listening
}
