#!/usr/bin/env bash
# Build a release and package it as a deployment directory and archive (Linux/macOS).
#
# Output:
#   dist/kunlun-<version>-<target>/
#     bin/       kunlun-gateway, kunlun-dispatch, kunlun-account, kunlun-order, kunlun-quote,
#                kunlun-reply, kunlun-system, kunlun-data, kunlun-position, kunlun-cli, kunlun-secret, risk-wal
#     configs/   repository configs (templates and shared data; adjust for production per docs/deployment.md)
#     deploy/    systemd units, Compose overrides, and deployment documentation
#     scripts/utils/  operator helpers (tail-color.sh for colored log viewing)
#     licenses/THIRD_PARTY_LICENSES.html  license texts of the Rust crates the binaries are built from
#     .env.example  template of the per-host .env (host addresses and client secrets)
#     README.md, LICENSE, NOTICE, DISCLAIMER.md, DISCLAIMER.zh-CN.md, DISCLAIMER.zh-TW.md
#   dist/kunlun-<version>-<target>.tar.gz (a Windows --target also produces .zip and requires zip)
#
# <version> comes from [workspace.package] in the root Cargo.toml; <target> is the rustc target triple.
# The cargo build gets --remap-path-prefix flags after the caller's own (scripts/lib/remap-paths.sh), so
# the binaries carry no path of this machine.
#
# THIRD_PARTY_LICENSES.html comes from scripts/dev/third-party-licenses.sh (cargo-about, which must be
# installed: cargo install --locked cargo-about; checked before the build); with --docker it is the one
# the builder stage of the Dockerfile generated.
#
# Usage: scripts/dev/build-release.sh [options]
#   --target <triple>    Cross-compilation target (defaults to host, e.g. x86_64-unknown-linux-gnu)
#   --docker             Build Linux binaries in the root Dockerfile's builder stage
#   --out-dir <dir>      Output directory (default: dist)
#   --skip-build         Package existing binaries without rebuilding
#   --no-archive         Create only the directory, without an archive
#   -h, --help           Show help

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=../lib/remap-paths.sh
source "$REPO_ROOT/scripts/lib/remap-paths.sh"

TARGET=""
USE_DOCKER=0
OUT_DIR="dist"
SKIP_BUILD=0
NO_ARCHIVE=0
BINARIES=(kunlun-gateway kunlun-dispatch kunlun-account kunlun-order kunlun-quote kunlun-reply kunlun-system kunlun-data kunlun-position kunlun-cli kunlun-secret risk-wal)

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

while [ $# -gt 0 ]; do
    case "$1" in
        --target) TARGET="$2"; shift ;;
        --docker) USE_DOCKER=1 ;;
        --out-dir) OUT_DIR="$2"; shift ;;
        --skip-build) SKIP_BUILD=1 ;;
        --no-archive) NO_ARCHIVE=1 ;;
        -h | --help) usage; exit 0 ;;
        *) klog ERROR release.args msg="unknown option: $1"; usage; exit 2 ;;
    esac
    shift
done

cd "$REPO_ROOT"

# version in the [workspace.package] section
VERSION="$(awk '
    /^\[/ { in_pkg = ($0 == "[workspace.package]") }
    in_pkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }
' Cargo.toml)"
if [ -z "$VERSION" ]; then
    klog ERROR release.version msg="cannot read [workspace.package] version from Cargo.toml"
    exit 1
fi

STAGE_BIN=""
# Directory holding THIRD_PARTY_LICENSES.html of the Docker builder stage; empty for a cargo build
STAGE_LICENSES=""
if [ "$USE_DOCKER" -eq 1 ]; then
    command -v docker >/dev/null 2>&1 || { klog ERROR release.docker msg="docker not found"; exit 1; }
    IMAGE="kunlun-builder:$VERSION"
    if [ "$SKIP_BUILD" -eq 0 ]; then
        klog INFO release.build mode=docker image="$IMAGE"
        docker build --target builder -t "$IMAGE" .
    fi
    TARGET="$(docker run --rm "$IMAGE" rustc -vV | awk '/^host:/ { print $2 }')"
    STAGE_BIN="$(mktemp -d)"
    STAGE_LICENSES="$(mktemp -d)"
    trap 'rm -rf "$STAGE_BIN" "$STAGE_LICENSES"' EXIT
    CID="$(docker create "$IMAGE" true)"
    docker cp "$CID:/out/bin/." "$STAGE_BIN/"
    # A builder image without /out/licenses is reported once the package is assembled
    docker cp "$CID:/out/licenses/." "$STAGE_LICENSES/" 2>/dev/null || true
    docker rm "$CID" >/dev/null
else
    # cargo-about writes THIRD_PARTY_LICENSES.html once the package is assembled; checked before the build
    if ! bash "$SCRIPT_DIR/third-party-licenses.sh" --check; then
        klog ERROR release.licenses msg="\"cargo-about is needed for licenses/THIRD_PARTY_LICENSES.html\""
        exit 1
    fi
    HOST="$(rustc -vV | awk '/^host:/ { print $2 }')"
    TARGET="${TARGET:-$HOST}"
    TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
    build_args=(build --release --locked --workspace --bins --exclude kunlun-trading-app --exclude kunlun-chan)
    if [ "$TARGET" != "$HOST" ]; then
        build_args+=(--target "$TARGET")
        STAGE_BIN="$TARGET_DIR/$TARGET/release"
    else
        STAGE_BIN="$TARGET_DIR/release"
    fi
    if [ "$SKIP_BUILD" -eq 0 ]; then
        klog INFO release.build mode=cargo target="$TARGET"
        CARGO_ENCODED_RUSTFLAGS="$(kunlun_remap_rustflags "$REPO_ROOT" "$TARGET")" cargo "${build_args[@]}"
    fi
fi

EXE=""
case "$TARGET" in *windows*) EXE=".exe" ;; esac

PKG_NAME="kunlun-$VERSION-$TARGET"
PKG_DIR="$OUT_DIR/$PKG_NAME"
klog INFO release.pack pkg="$PKG_DIR"
rm -rf "$PKG_DIR"
mkdir -p "$PKG_DIR/bin"

for b in "${BINARIES[@]}"; do
    src="$STAGE_BIN/$b$EXE"
    if [ ! -f "$src" ]; then
        klog ERROR release.pack msg="binary not found" path="$src"
        exit 1
    fi
    cp "$src" "$PKG_DIR/bin/"
    chmod +x "$PKG_DIR/bin/$b$EXE"
done

cp -R configs "$PKG_DIR/configs"
cp -R deploy "$PKG_DIR/deploy"
mkdir -p "$PKG_DIR/scripts"
cp -R scripts/utils "$PKG_DIR/scripts/utils"
chmod +x "$PKG_DIR"/scripts/utils/*.sh
cp README.md LICENSE NOTICE DISCLAIMER.md DISCLAIMER.zh-CN.md DISCLAIMER.zh-TW.md .env.example "$PKG_DIR/"

# License texts of the crates in the binaries
mkdir -p "$PKG_DIR/licenses"
if [ -n "$STAGE_LICENSES" ]; then
    if [ ! -f "$STAGE_LICENSES/THIRD_PARTY_LICENSES.html" ]; then
        klog ERROR release.licenses msg="\"the builder image has no /out/licenses/THIRD_PARTY_LICENSES.html; rebuild it without --skip-build\""
        exit 1
    fi
    cp "$STAGE_LICENSES/THIRD_PARTY_LICENSES.html" "$PKG_DIR/licenses/"
elif ! bash "$SCRIPT_DIR/third-party-licenses.sh" --out-dir "$PKG_DIR/licenses"; then
    klog ERROR release.licenses msg="\"THIRD_PARTY_LICENSES.html could not be generated\""
    exit 1
fi

# Normalize scripts, unit files, and configuration files to LF (a Windows worktree may use CRLF)
find "$PKG_DIR" -type f \( -name '*.sh' -o -name '*.service' -o -name '*.toml' \) -print0 |
    while IFS= read -r -d '' f; do
        if grep -q $'\r' "$f"; then
            tr -d '\r' <"$f" >"$f.tmp" && mv "$f.tmp" "$f"
        fi
    done

if [ "$NO_ARCHIVE" -eq 0 ]; then
    (cd "$OUT_DIR" && tar -czf "$PKG_NAME.tar.gz" "$PKG_NAME")
    klog INFO release.pack archive="$OUT_DIR/$PKG_NAME.tar.gz"
    if [ -n "$EXE" ] && command -v zip >/dev/null 2>&1; then
        (cd "$OUT_DIR" && rm -f "$PKG_NAME.zip" && zip -qr "$PKG_NAME.zip" "$PKG_NAME")
        klog INFO release.pack archive="$OUT_DIR/$PKG_NAME.zip"
    fi
fi

klog INFO release.done version="$VERSION" target="$TARGET" dir="$PKG_DIR"
