#!/usr/bin/env bash
# Prepare a host of the two-host layout: update the git checkout and build the binaries its role needs.
#
# Usage:
#   scripts/dev/prepare-host.sh <gateway|proxy|all> [--clean] [--no-update] [--no-build]
#
#   gateway  gateway host (roles A and C): builds kunlun-gateway, kunlun-order and kunlun-quote
#   proxy    proxy host (role B): builds kunlun-system, kunlun-data, kunlun-position, kunlun-account,
#            kunlun-dispatch, kunlun-reply
#   all      builds every server binary in the workspace (all but the desktop Apps)
#
#   --clean      remove logs/ and data/ before building (fresh journals, WALs and ranges; also
#                kunlun-data's SQLite file, spool, and dead letters under data/data, and
#                kunlun-position's WAL, snapshots, and end-of-day exports under data/position)
#   --no-update  skip the git update
#   --no-build   skip cargo build
#
# Git update:
#   Fetches every remote and rebases the current branch onto $KUNLUN_UPSTREAM
#   (default origin/master) with --autostash. Host-specific values (peer IPs,
#   client secrets) belong in the git-ignored .env (template: .env.example), so
#   the checkout needs no local config edits; any local edits, committed or not,
#   are still carried on top of the latest upstream. If the rebase conflicts it
#   is aborted and the script stops so the checkout is never left half-rebased.
#   After the update the script runs again from the updated checkout with
#   --no-update, so the clean and build steps always come from the new revision
#   rather than from the copy bash had already loaded.
#
# Builds use the release profile and land in target/release.
#
# Cargo features: KUNLUN_CARGO_FEATURES (process environment, else the env file KUNLUN_ENV_FILE or
# <repo>/.env; default none) is a comma- or space-separated list of features passed to
# cargo build --features, e.g. kunlun-quote/cn-vendor-sources for the vendor market-data sources.
# A feature written <package>/<feature> is passed only when the role builds that package, so one
# value can serve every role.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/devctl.sh
source "$REPO_ROOT/scripts/lib/devctl.sh"

usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

ROLE="${1:-}"
case "$ROLE" in
    gateway | proxy) shift; NS="dev.$ROLE-host" ;;
    all) shift; NS="dev.all-hosts" ;;
    -h | --help) usage; exit 0 ;;
    *) usage; exit 2 ;;
esac

OPTIONS=("$@")
DO_CLEAN=0
DO_UPDATE=1
DO_BUILD=1
while [ $# -gt 0 ]; do
    case "$1" in
        --clean) DO_CLEAN=1 ;;
        --no-update) DO_UPDATE=0 ;;
        --no-build) DO_BUILD=0 ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR "$NS.prepare" msg="unknown option: $1"; usage; exit 2 ;;
    esac
    shift
done

cd "$REPO_ROOT"

if [ "$DO_UPDATE" -eq 1 ]; then
    UPSTREAM="${KUNLUN_UPSTREAM:-origin/master}"
    BRANCH="$(git branch --show-current)"
    klog INFO "$NS.git" branch="$BRANCH" upstream="$UPSTREAM" step=fetch
    git fetch --all --prune
    if ! git rebase --autostash "$UPSTREAM"; then
        git rebase --abort 2>/dev/null || true
        klog ERROR "$NS.git" branch="$BRANCH" upstream="$UPSTREAM" \
            msg="rebase failed and was aborted; resolve it manually or rerun with --no-update"
        exit 1
    fi
    klog INFO "$NS.git" branch="$BRANCH" head="$(git rev-parse --short HEAD)" \
        msg="\"$(git log -1 --format=%s)\""
    exec bash "$SCRIPT_DIR/prepare-host.sh" "$ROLE" --no-update ${OPTIONS[@]+"${OPTIONS[@]}"}
fi

if [ "$DO_CLEAN" -eq 1 ]; then
    rm -rf logs data
    klog INFO "$NS.clean" removed="logs data"
fi

if [ "$DO_BUILD" -eq 1 ]; then
    case "$ROLE" in
        gateway) packages=(kunlun-gateway kunlun-order kunlun-quote) ;;
        proxy) packages=(kunlun-system kunlun-data kunlun-position kunlun-account kunlun-dispatch kunlun-reply) ;;
        all) packages=() ;;
    esac
    if [ "${#packages[@]}" -eq 0 ]; then
        build_args=(--workspace --bins --exclude kunlun-trading-app --exclude kunlun-chan)
    else
        build_args=()
        for p in "${packages[@]}"; do build_args+=(-p "$p"); done
    fi
    # The features of KUNLUN_CARGO_FEATURES that belong to the packages built here.
    features=()
    for f in ${KUNLUN_CARGO_FEATURES//,/ }; do
        case "$f" in
            */*)
                if [ "${#packages[@]}" -gt 0 ] && [[ " ${packages[*]} " != *" ${f%%/*} "* ]]; then
                    klog INFO "$NS.build" feature="$f" state=skipped msg="\"its package is not built for this role\""
                    continue
                fi
                ;;
        esac
        features+=("$f")
    done
    if [ "${#features[@]}" -gt 0 ]; then
        feature_list="$(IFS=,; printf '%s' "${features[*]}")"
        build_args+=(--features "$feature_list")
    fi
    klog INFO "$NS.build" profile=release args="\"${build_args[*]}\""
    cargo build --release "${build_args[@]}"
    klog INFO "$NS.build" state=done
fi
