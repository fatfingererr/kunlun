#!/usr/bin/env bash
# Package kunlun-manager-app as a portable directory and tar.gz, unsigned (Linux/macOS).
#
# Output (<target> is the rustc host triple, or universal-apple-darwin with --universal; <version> is the
# version of apps/kunlun-manager-app/src-tauri/Cargo.toml):
#   <out-dir>/kunlun-manager-app-<version>-<target>[-dev]/
#     kunlun-manager-app          the App (window and Tauri shell in one executable; Linux links the system
#                                 WebKitGTK 4.1, macOS uses WKWebView)
#     connection.env              connection settings of the profile (gateway address, backup ports, where the
#                                 CA certificate is, and KUNLUN_MANAGER_DIRECT_ADDR when the file sets one);
#                                 not with --profile none
#     certs/ca.pem                gateway CA certificate of the profile (or --ca); not with --profile none
#     connection.env.example      template of connection.env, only with --profile none
#     certs/README.md             what to do when the CA certificate is missing or cannot be used
#     .env.example, .env          settings template; personal settings, only with --user, --lang or --tz
#     README.md, README.zh-CN.md, LICENSE, NOTICE
#     licenses/LICENSE-shadcn-admin   license of the interface code the window is derived from
#     licenses/LICENSE-shadcn-ui      license of the shadcn/ui components of the window
#     licenses/THIRD_PARTY_NPM.txt    production npm packages and their licenses (pnpm licenses list --prod)
#     licenses/THIRD_PARTY_LICENSES.html  license texts of the Rust crates of the shell (cargo-about)
#     SHA256SUMS                  checksums of every file except the protected paths (.env, ca.pem,
#                                 certs/*.pem) and SHA256SUMS itself
#   <out-dir>/kunlun-manager-app-<version>-<target>[-dev].tar.gz
#   <out-dir>/SHA256SUMS          one line per archive in <out-dir>; the line of this archive is replaced
#
# Steps: check-versions.sh (the manager-app's three version numbers equal [workspace.package] version of the
# root Cargo.toml); the connection file and CA checks; pnpm install --frozen-lockfile; unless --skip-tests:
# pnpm lint, pnpm test, cargo test (in src-tauri); the third-party license lists (THIRD_PARTY_NPM.txt with
# pnpm licenses list, THIRD_PARTY_LICENSES.html with third-party-licenses.sh --scope manager-app, that is
# cargo-about, installed with cargo install --locked cargo-about and checked before anything is built); unless
# --skip-build: cargo tauri build --no-bundle (pnpm build first, then the release build of the bare executable
# without a bundle; --universal adds --target universal-apple-darwin); assemble the portable directory;
# normalize every file except the executable to LF; private-key scan; SHA256SUMS; tar.gz.
#
# The build needs pnpm, cargo and the Tauri command-line tool (cargo install --locked tauri-cli); a missing one
# stops the run before anything is built. On Linux the WebKitGTK 4.1 and GTK 3 development packages are needed
# to build and the WebKitGTK 4.1 runtime to run. The executable carries no path of this machine
# (--remap-path-prefix flags, scripts/lib/remap-paths.sh, after the caller's own). Builds use at most four
# parallel jobs (CARGO_BUILD_JOBS) unless the caller sets it.
#
# Connection: --profile release (the default) or dev takes configs/app-connection/<profile>.env, shared with the
# trading App; --connection-file takes another file (for example one with KUNLUN_MANAGER_DIRECT_ADDR). It must
# have a valid KUNLUN_GATEWAY_ADDR and a KUNLUN_TLS_CA that lists certs/ca.pem (an empty one means
# certs/ca.pem;ca.pem). A gateway address that is reachable from the internet in a file that git tracks is
# refused. --profile dev names the package ...-dev.
#
# CA certificate: --ca, else the profile's: dev takes logs/gateway-dev-ca.pem of the local cluster, release takes
# $KUNLUN_RELEASE_CA or ~/kunlun-ca/ca.pem. Checked before anything is built or written (exit code 2): the file
# exists; it holds at least one CERTIFICATE block and no PRIVATE KEY; every certificate is a CA; release only: at
# least one certificate is valid now and the latest end of validity is at least 30 days away
# (--allow-expiring-ca accepts fewer). The log names the subject, the end of validity in UTC and UTC+08:00, the
# days left and the SHA-256 fingerprint.
#
# Neutral package: --profile none builds the package that is published openly. It carries no connection and no
# CA: no connection.env, no certs/ca.pem, no ca.pem and no .env; instead connection.env.example (the keys of
# configs/app-connection/connection.env.example with a placeholder gateway address, to be replaced as a whole
# by the connection.env of the operator) and certs/README.md. The package and archive names are those of the
# release profile, without a suffix. Refused together with none (exit code 2, nothing written):
# --connection-file, --ca, --allow-expiring-ca, --user, --lang and --tz. No connection file or CA is read, so
# no CA check runs. With an archive, <out-dir> receives the archive only: the package directory is removed
# afterwards and no <out-dir>/SHA256SUMS is written or changed; --no-archive keeps the directory. Other
# files of <out-dir>, such as the archives of other packages, are left alone.
#
# Release checks: with --profile none the tag v<version> must exist and point to HEAD and the working tree
# must be clean, before anything is built (exit code 2); --allow-untagged turns these into warnings, for
# trial runs whose result must not be published.
#
# Personal settings: --user, --lang and --tz write the package's .env with exactly those keys; a password and
# the connection are never written there.
#
# Private-key scan: no file other than the executable may contain the text "PRIVATE KEY"; the executable may
# not contain a PEM private-key header ("-----BEGIN ... PRIVATE KEY"). A hit removes the output of this run.
#
# The executable is not code-signed or notarized; macOS Gatekeeper and the quarantine attribute of a
# downloaded archive are dealt with by the user, as the README describes.
#
# --universal (macOS only) builds a universal binary for Intel and Apple silicon Macs: the executable is the
# one cargo tauri build --no-bundle --target universal-apple-darwin writes; both rustup targets
# (aarch64-apple-darwin and x86_64-apple-darwin) must be installed, a missing one stops the run with the
# rustup target add command to run. At the end lipo -info shows the architectures of the App.
#
# Relative paths in options resolve against the current directory. Any failure after the output directory was
# created removes the package directory and archive of this run.
#
# Runs under bash 3.2 with the BSD tools of macOS; the CA checks need openssl. On Windows build with
# scripts/dev/pack-manager.ps1.
#
# Usage: scripts/dev/pack-manager.sh [options]
#   --out-dir <dir>         Output directory (default: dist in the repository root)
#   --skip-tests            Skip pnpm lint, pnpm test and cargo test
#   --skip-build            Use the executable of an earlier cargo tauri build
#   --no-archive            Create only the directory, without an archive
#   --universal             macOS: build and pack a universal binary (aarch64 and x86_64)
#   --profile <release|dev|none>
#                           Connection profile (default release); dev is the local cluster of start-all and
#                           names the package ...-dev; none packs without connection and CA (see Neutral
#                           package)
#   --connection-file <file>
#                           Connection file to package as connection.env instead of the profile's; the
#                           profile still decides the CA source and its checks
#   --ca <file>             Gateway CA certificate (PEM) to package as certs/ca.pem instead of the profile's
#   --allow-expiring-ca     Accept a release CA with fewer than 30 days left (a warning instead of a refusal)
#   --user <name>           KUNLUN_MANAGER_USER, prefilled in the sign-in form (3-32 letters, digits, dots,
#                           underscores or hyphens)
#   --lang <en|zh-CN>       KUNLUN_GUI_LANG, default interface language
#   --tz <zone>             KUNLUN_GUI_TZ, IANA name such as Asia/Shanghai
#   --allow-untagged        With --profile none: a missing or misplaced tag or a working tree that is not
#                           clean only warns; for trial runs, never publish the result
#   -h, --help              Show help
#
# Examples:
#   scripts/dev/pack-manager.sh --profile none
#   scripts/dev/pack-manager.sh --profile none --universal
#   scripts/dev/pack-manager.sh --ca ~/kunlun-ca/ca.pem --lang zh-CN
#
# Exit codes: 0 success; 1 build, test or packaging failure (a private key in the package included);
# 2 invalid options or inputs (nothing is written).

set -euo pipefail
export LC_ALL=C

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
# shellcheck source=../lib/klog.sh
source "$REPO_ROOT/scripts/lib/klog.sh"
# shellcheck source=app-connection.sh
source "$SCRIPT_DIR/app-connection.sh"
# shellcheck source=../lib/remap-paths.sh
source "$REPO_ROOT/scripts/lib/remap-paths.sh"

OUT_DIR=""
SKIP_TESTS=0
SKIP_BUILD=0
NO_ARCHIVE=0
UNIVERSAL=0
PROFILE=release
CONNECTION_FILE=""
CA=""
ALLOW_EXPIRING_CA=0
ALLOW_UNTAGGED=0
MGR_USER=""
GUI_LANG=""
GUI_TZ=""
APP_DIR="$REPO_ROOT/apps/kunlun-manager-app"
TAURI_DIR="$APP_DIR/src-tauri"
EXE_NAME=kunlun-manager-app
UNIVERSAL_TARGET=universal-apple-darwin
UNIVERSAL_TRIPLES=(aarch64-apple-darwin x86_64-apple-darwin)
NL=$'\n'
# Package files copied from the repository: <source relative to the repository root>|<destination in the package>
PACKAGE_FILES=(
    "LICENSE|LICENSE"
    "apps/kunlun-manager-app/package/README.md|README.md"
    "apps/kunlun-manager-app/package/README.zh-CN.md|README.zh-CN.md"
    "apps/kunlun-manager-app/package/.env.example|.env.example"
    "apps/kunlun-manager-app/package/certs/README.md|certs/README.md"
    "NOTICE|NOTICE"
    "apps/kunlun-manager-app/LICENSE-shadcn-admin|licenses/LICENSE-shadcn-admin"
    "apps/kunlun-manager-app/LICENSE-shadcn-ui|licenses/LICENSE-shadcn-ui"
)

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

# Output of this run, removed by on_exit after any failure; the license stage is removed in any case
CLEAN_PKG=""
CLEAN_ARCHIVE=""
LIC_STAGE=""
DIED=0

# Logs the error and exits with the given code; on_exit removes the output
die() {
    local code="$1" ns="$2"
    shift 2
    DIED=1
    klog ERROR "$ns" "$@"
    exit "$code"
}

on_exit() {
    local rc=$?
    if [ -n "$LIC_STAGE" ] && [ -d "$LIC_STAGE" ]; then
        rm -rf -- "$LIC_STAGE"
    fi
    if [ "$rc" -ne 0 ]; then
        if [ "$DIED" -eq 0 ]; then
            klog ERROR pack.failed exit="$rc" msg="unexpected command failure"
            rc=1
        fi
        local p
        for p in "$CLEAN_PKG" "$CLEAN_ARCHIVE"; do
            if [ -n "$p" ] && [ -e "$p" ]; then
                rm -rf -- "$p"
                klog WARN pack.cleanup removed="\"$p\""
            fi
        done
    fi
    exit "$rc"
}
trap on_exit EXIT

need_value() {
    [ "$2" -ge 2 ] || die 2 pack.args msg="\"missing value for $1\""
}

# Absolute form of a path given relative to the caller's working directory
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

SHA_TOOL=""
sha256_of() {
    if [ "$SHA_TOOL" = "sha256sum" ]; then
        sha256sum <"$1" | awk '{ print $1 }'
    else
        shasum -a 256 <"$1" | awk '{ print $1 }'
    fi
}

# Whether the package path $1 is protected: personal settings and CA certificates, which SHA256SUMS leaves out
is_protected_path() {
    local lower first
    lower="$(printf '%s' "$1" | tr 'A-Z' 'a-z')"
    first="${lower%%/*}"
    if [ "$first" = "$lower" ]; then
        case "$lower" in
            .env | ca.pem) return 0 ;;
        esac
        return 1
    fi
    if [ "$first" = certs ]; then
        case "$lower" in
            *.pem) return 0 ;;
        esac
    fi
    return 1
}

# Relative paths of every file in the package, in byte order
list_files() { (cd "$PKG_DIR" && find . -type f | sed 's|^\./||' | sort); }

# Runs a command in a directory; a failure stops the run with exit code 1
run_step() {
    local ns="$1" dir="$2"
    shift 2
    klog INFO "$ns" cmd="\"$*\""
    (cd "$dir" && "$@") || die 1 "$ns" msg="\"command failed\"" cmd="\"$*\""
}

while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir) need_value "$1" $#; OUT_DIR="$2"; shift ;;
        --skip-tests) SKIP_TESTS=1 ;;
        --skip-build) SKIP_BUILD=1 ;;
        --no-archive) NO_ARCHIVE=1 ;;
        --universal) UNIVERSAL=1 ;;
        --profile) need_value "$1" $#; PROFILE="$2"; shift ;;
        --connection-file) need_value "$1" $#; CONNECTION_FILE="$2"; shift ;;
        --ca) need_value "$1" $#; CA="$2"; shift ;;
        --allow-expiring-ca) ALLOW_EXPIRING_CA=1 ;;
        --allow-untagged) ALLOW_UNTAGGED=1 ;;
        --user) need_value "$1" $#; MGR_USER="$2"; shift ;;
        --lang) need_value "$1" $#; GUI_LANG="$2"; shift ;;
        --tz) need_value "$1" $#; GUI_TZ="$2"; shift ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die 2 pack.args msg="\"unknown option: $1\"" ;;
    esac
    shift
done

# ---------------------------------------------------------------- options
case "$(uname -s)" in
    MINGW* | MSYS* | CYGWIN*)
        die 2 pack.args msg="\"on Windows build with scripts/dev/pack-manager.ps1\"" ;;
esac
if [ -n "$OUT_DIR" ]; then OUT_FULL="$(abs_path "$OUT_DIR")"; else OUT_FULL="$REPO_ROOT/dist"; fi

case "$PROFILE" in
    dev | release | none) ;;
    *) die 2 pack.args msg="\"--profile must be dev, release or none\"" value="\"$PROFILE\"" ;;
esac

# A neutral package carries neither a connection nor a CA nor personal settings
if [ "$PROFILE" = none ]; then
    for refused in "--connection-file:$CONNECTION_FILE" "--ca:$CA" "--user:$MGR_USER" "--lang:$GUI_LANG" "--tz:$GUI_TZ"; do
        [ -z "${refused#*:}" ] ||
            die 2 pack.args msg="\"--profile none is refused together with ${refused%%:*}: a neutral package carries no connection, CA or personal settings\""
    done
    [ "$ALLOW_EXPIRING_CA" -eq 0 ] ||
        die 2 pack.args msg="\"--profile none is refused together with --allow-expiring-ca: a neutral package carries no CA\""
fi
if [ "$ALLOW_UNTAGGED" -eq 1 ] && [ "$PROFILE" != none ]; then
    die 2 pack.args msg="\"--allow-untagged needs --profile none\""
fi
if [ "$UNIVERSAL" -eq 1 ]; then
    [ "$(uname -s)" = Darwin ] || die 2 pack.args msg="\"--universal builds on macOS only\""
fi
if [ -n "$MGR_USER" ] && ! [[ "$MGR_USER" =~ ^[A-Za-z0-9._-]{3,32}$ ]]; then
    die 2 pack.args msg="\"--user must be 3-32 letters, digits, dots, underscores or hyphens\"" value="\"$MGR_USER\""
fi
case "$GUI_LANG" in
    "" | en | zh-CN) ;;
    *) die 2 pack.args msg="\"--lang must be en or zh-CN\"" value="\"$GUI_LANG\"" ;;
esac
if [ -n "$GUI_TZ" ] && ! [[ "$GUI_TZ" =~ ^[A-Za-z][A-Za-z0-9_+/-]*$ ]]; then
    die 2 pack.args msg="\"--tz must be an IANA time zone name such as Asia/Shanghai\"" value="\"$GUI_TZ\""
fi

# ---------------------------------------------------------------- connection and CA
CONN_FILE=""
CONN_SHA256=""
CA_FULL=""
if [ "$PROFILE" != none ]; then
    if [ -n "$CONNECTION_FILE" ]; then
        CONN_FILE="$(abs_path "$CONNECTION_FILE")"
    else
        CONN_FILE="$(app_connection_profile_path "$REPO_ROOT" "$PROFILE")"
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
    CONN_SHA256="$AC_FILE_SHA256"
    if ! app_connection_guard "$CONN_FILE" "$AC_HOST"; then
        die 2 pack.connection msg="\"$AC_PROBLEM\"" file="\"$CONN_FILE\""
    fi
    [ -z "$AC_WARNING" ] || klog WARN pack.connection msg="\"$AC_WARNING\""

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
        die 2 pack.ca msg="\"$msg\"" path="\"$CA_FULL\"" source="$CA_ORIGIN"
    fi
    [ -z "$AC_WARNINGS" ] || klog WARN pack.ca msg="\"$AC_WARNINGS\""
    CA_SUMMARY="$AC_CA_SUMMARY"
fi

for pair in "${PACKAGE_FILES[@]}"; do
    [ -f "$REPO_ROOT/${pair%%|*}" ] || die 1 pack.args msg="\"package source missing\"" path="\"$REPO_ROOT/${pair%%|*}\""
done
CONN_EXAMPLE="$REPO_ROOT/configs/app-connection/connection.env.example"
if [ "$PROFILE" = none ] && [ ! -f "$CONN_EXAMPLE" ]; then
    die 1 pack.args msg="\"package source missing\"" path="\"$CONN_EXAMPLE\""
fi

# ---------------------------------------------------------------- tools
if command -v sha256sum >/dev/null 2>&1; then
    SHA_TOOL=sha256sum
elif command -v shasum >/dev/null 2>&1; then
    SHA_TOOL=shasum
else
    die 1 pack.args msg="\"sha256sum or shasum is required\""
fi
command -v pnpm >/dev/null 2>&1 || die 1 pack.build msg="\"pnpm not found; install Node.js and pnpm\""
command -v cargo >/dev/null 2>&1 || die 1 pack.build msg="\"cargo not found; install Rust\""
if [ "$SKIP_BUILD" -eq 0 ]; then
    cargo tauri --version >/dev/null 2>&1 ||
        die 1 pack.build msg="\"the Tauri command-line tool is not installed; run: cargo install --locked tauri-cli\""
    if [ "$UNIVERSAL" -eq 1 ]; then
        command -v rustup >/dev/null 2>&1 || die 1 pack.build msg="\"--universal needs rustup to check the installed targets\""
        installed="$(rustup target list --installed | tr -d '\r')"
        for t in "${UNIVERSAL_TRIPLES[@]}"; do
            case "$NL$installed$NL" in
                *"$NL$t$NL"*) ;;
                *) die 1 pack.build msg="\"Rust target $t is not installed; run: rustup target add $t\"" ;;
            esac
        done
    fi
fi
bash "$SCRIPT_DIR/third-party-licenses.sh" --check ||
    die 1 pack.licenses msg="\"cargo-about is needed for licenses/THIRD_PARTY_LICENSES.html; install it with: cargo install --locked cargo-about\""

cd "$REPO_ROOT"

# ---------------------------------------------------------------- version and target
bash "$SCRIPT_DIR/check-versions.sh" ||
    die 1 pack.version msg="\"the version numbers of the repository differ; see scripts/dev/check-versions.sh\""
VERSION="$(awk '
    /^\[/ { in_pkg = ($0 == "[package]") }
    in_pkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }
' "$TAURI_DIR/Cargo.toml" | tr -d '\r')"
[ -n "$VERSION" ] || die 1 pack.version msg="\"cannot read [package] version from src-tauri/Cargo.toml\""
HOST="$(rustc -vV | awk '/^host:/ { print $2 }' | tr -d '\r')"
[ -n "$HOST" ] || die 1 pack.version msg="\"cannot read the host triple from rustc -vV\""
if [ "$UNIVERSAL" -eq 1 ]; then TARGET="$UNIVERSAL_TARGET"; else TARGET="$HOST"; fi
# ---------------------------------------------------------------- release checks
if [ "$PROFILE" = none ]; then
    problems=()
    if ! command -v git >/dev/null 2>&1; then
        problems+=("git not found, so the tag and the working tree cannot be checked")
    elif ! head_hash="$(git rev-parse --verify -q HEAD 2>/dev/null)" || [ -z "$head_hash" ]; then
        problems+=("the repository has no HEAD commit")
    else
        if ! status="$(git status --porcelain 2>/dev/null)" || [ -n "$status" ]; then
            entries="$(printf '%s\n' "$status" | awk 'NF { n++ } END { print n + 0 }')"
            problems+=("the working tree is not clean ($entries entries in git status --porcelain)")
        fi
        tag_hash="$(git rev-parse --verify -q "refs/tags/v$VERSION^{commit}" 2>/dev/null || true)"
        if [ -z "$tag_hash" ]; then
            problems+=("tag v$VERSION does not exist")
        elif [ "$tag_hash" != "$head_hash" ]; then
            problems+=("tag v$VERSION does not point to HEAD")
        fi
    fi
    for p in ${problems[@]+"${problems[@]}"}; do
        if [ "$ALLOW_UNTAGGED" -eq 1 ]; then
            klog WARN pack.release msg="\"$p; allowed by --allow-untagged, never publish this package\""
        else
            klog ERROR pack.release msg="\"$p\""
        fi
    done
    if [ "${#problems[@]}" -gt 0 ] && [ "$ALLOW_UNTAGGED" -eq 0 ]; then
        die 2 pack.release msg="\"release checks failed; commit, tag v<version> on HEAD, or pass --allow-untagged for a trial run\""
    fi
    klog INFO pack.release problems="${#problems[@]}"
fi

klog INFO pack.build rustc="\"$(rustc -V | awk 'NR == 1' | tr -cd '[:print:]')\"" host="$HOST" target="$TARGET"

# ---------------------------------------------------------------- test and build
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-4}"
export CARGO_INCREMENTAL=0
run_step pack.install "$APP_DIR" pnpm install --frozen-lockfile
if [ "$SKIP_TESTS" -eq 0 ]; then
    run_step pack.lint "$APP_DIR" pnpm lint
    run_step pack.test "$APP_DIR" pnpm test
    run_step pack.test "$TAURI_DIR" cargo test --locked -j 4
fi

# Third-party licenses: the production npm packages compiled into the window, and the license texts of the
# shell's crates
LIC_STAGE="$(mktemp -d "${TMPDIR:-/tmp}/kunlun-pack-manager-licenses.XXXXXX")"
NPM_LIST="$(cd "$APP_DIR" && pnpm licenses list --prod --long)" ||
    die 1 pack.licenses msg="\"pnpm licenses list failed\""
{
    printf '%s\n\n' 'npm packages compiled into the kunlun-manager-app window (pnpm licenses list --prod --long).'
    printf '%s\n' "$NPM_LIST" | tr -d '\r'
} >"$LIC_STAGE/THIRD_PARTY_NPM.txt"
bash "$SCRIPT_DIR/third-party-licenses.sh" --out-dir "$LIC_STAGE" --scope manager-app ||
    die 1 pack.licenses msg="\"THIRD_PARTY_LICENSES.html could not be generated\""
[ -f "$LIC_STAGE/THIRD_PARTY_LICENSES.html" ] ||
    die 1 pack.licenses msg="\"THIRD_PARTY_LICENSES.html could not be generated\""

TARGET_DIR="${CARGO_TARGET_DIR:-$TAURI_DIR/target}"
case "$TARGET_DIR" in
    /*) ;;
    *) TARGET_DIR="$TAURI_DIR/$TARGET_DIR" ;;
esac
if [ "$UNIVERSAL" -eq 1 ]; then
    EXE_SRC="$TARGET_DIR/$UNIVERSAL_TARGET/release/$EXE_NAME"
else
    EXE_SRC="$TARGET_DIR/release/$EXE_NAME"
fi
if [ "$SKIP_BUILD" -eq 0 ]; then
    build_args=(tauri build --no-bundle)
    [ "$UNIVERSAL" -eq 0 ] || build_args+=(--target "$UNIVERSAL_TARGET")
    klog INFO pack.build mode=cargo-tauri target="$TARGET"
    # The executable carries no path of this machine; the tests above run without
    CARGO_ENCODED_RUSTFLAGS="$(kunlun_remap_rustflags "$REPO_ROOT" "$TARGET")" \
        run_step pack.build "$APP_DIR" cargo "${build_args[@]}"
else
    klog WARN pack.build msg="\"--skip-build: the executable is the one of an earlier cargo tauri build\""
fi
[ -f "$EXE_SRC" ] || die 1 pack.assemble msg="\"build output not found; run without --skip-build\"" path="\"$EXE_SRC\""

# ---------------------------------------------------------------- assemble
PKG_NAME="kunlun-manager-app-$VERSION-$TARGET"
[ "$PROFILE" != dev ] || PKG_NAME="$PKG_NAME-dev"
ARCHIVE_NAME="$PKG_NAME.tar.gz"
PKG_DIR="$OUT_FULL/$PKG_NAME"
ARCHIVE="$OUT_FULL/$ARCHIVE_NAME"
mkdir -p "$OUT_FULL"
CLEAN_PKG="$PKG_DIR"
CLEAN_ARCHIVE="$ARCHIVE"

klog INFO pack.assemble profile="$PROFILE" pkg="\"$PKG_DIR\""
rm -rf -- "$PKG_DIR" "$ARCHIVE"
mkdir -p "$PKG_DIR"
cp "$EXE_SRC" "$PKG_DIR/$EXE_NAME"
chmod 0755 "$PKG_DIR/$EXE_NAME"
for pair in "${PACKAGE_FILES[@]}"; do
    dst="$PKG_DIR/${pair#*|}"
    mkdir -p "$(dirname "$dst")"
    cp "$REPO_ROOT/${pair%%|*}" "$dst"
done
mkdir -p "$PKG_DIR/licenses" "$PKG_DIR/certs"
cp "$LIC_STAGE/THIRD_PARTY_NPM.txt" "$PKG_DIR/licenses/THIRD_PARTY_NPM.txt"
cp "$LIC_STAGE/THIRD_PARTY_LICENSES.html" "$PKG_DIR/licenses/THIRD_PARTY_LICENSES.html"

if [ "$PROFILE" = none ]; then
    # The user replaces this template as a whole by the connection.env of the operator
    cp "$CONN_EXAMPLE" "$PKG_DIR/connection.env.example"
else
    # The connection and the CA sit next to the executable
    cp "$CONN_FILE" "$PKG_DIR/connection.env"
    tr -d '\r' <"$CA_FULL" >"$PKG_DIR/certs/ca.pem"
fi

# Personal settings: only the keys whose option was given
env_lines=()
[ -z "$MGR_USER" ] || env_lines+=("KUNLUN_MANAGER_USER=$MGR_USER")
[ -z "$GUI_LANG" ] || env_lines+=("KUNLUN_GUI_LANG=$GUI_LANG")
[ -z "$GUI_TZ" ] || env_lines+=("KUNLUN_GUI_TZ=$GUI_TZ")
if [ "${#env_lines[@]}" -gt 0 ]; then
    {
        printf '%s\n' '# kunlun-manager-app settings prepared by pack-manager; README.md explains every key.'
        printf '%s\n' '# The connection to the server comes from connection.env, not from this file.'
        printf '%s\n' '# A password is never stored here: the App asks for it at sign-in.'
        printf '%s\n' "${env_lines[@]}"
    } >"$PKG_DIR/.env"
    keys="$(printf '%s\n' "${env_lines[@]}" | cut -d= -f1 | paste -sd, -)"
    klog INFO pack.assemble prefill="\"$keys\""
fi

FILES=()
while IFS= read -r rel; do FILES+=("$rel"); done < <(list_files)

# Every file except the executable is text; normalize it to LF
converted=0
for rel in "${FILES[@]}"; do
    [ "$rel" != "$EXE_NAME" ] || continue
    f="$PKG_DIR/$rel"
    tr -d '\r' <"$f" >"$f.lf"
    if cmp -s "$f" "$f.lf"; then
        rm -f -- "$f.lf"
    else
        mv -f -- "$f.lf" "$f"
        converted=$((converted + 1))
    fi
done
klog INFO pack.assemble lf_converted="$converted"

# ---------------------------------------------------------------- private-key scan
hits=""
for rel in "${FILES[@]}"; do
    f="$PKG_DIR/$rel"
    if [ "$rel" = "$EXE_NAME" ]; then
        if grep -a -q -E -e '-----BEGIN [A-Z0-9 ]*PRIVATE KEY' -- "$f"; then hits="$hits${hits:+,}$rel"; fi
    else
        if grep -a -q -F -e 'PRIVATE KEY' -- "$f"; then hits="$hits${hits:+,}$rel"; fi
    fi
done
if [ -n "$hits" ]; then
    die 1 pack.scan msg="\"private key material found; output removed\"" files="\"$hits\""
fi
klog INFO pack.scan private_key=none

# ---------------------------------------------------------------- checksums
# The protected paths (.env, ca.pem, certs/*.pem) are left out
for rel in "${FILES[@]}"; do
    [ "$rel" != SHA256SUMS ] || continue
    if is_protected_path "$rel"; then continue; fi
    printf '%s  %s\n' "$(sha256_of "$PKG_DIR/$rel")" "$rel"
done >"$PKG_DIR/SHA256SUMS.tmp"
mv -f -- "$PKG_DIR/SHA256SUMS.tmp" "$PKG_DIR/SHA256SUMS"

# ---------------------------------------------------------------- archive
if [ "$NO_ARCHIVE" -eq 0 ]; then
    (cd "$OUT_FULL" && tar -czf "$ARCHIVE_NAME" "$PKG_NAME") || die 1 pack.archive msg="\"tar failed\""
    klog INFO pack.archive archive="\"$ARCHIVE\""
fi

# A neutral package leaves only its archive in <out-dir>: the package directory is removed, and no
# <out-dir>/SHA256SUMS is written (the publisher checksums all archives together)
if [ "$PROFILE" = none ] && [ "$NO_ARCHIVE" -eq 0 ]; then
    rm -rf -- "$PKG_DIR"
fi

# <out-dir>/SHA256SUMS keeps one line per archive; this run replaces or removes its own line
SUMS="$OUT_FULL/SHA256SUMS"
if [ "$PROFILE" != none ]; then
{
    if [ -f "$SUMS" ]; then
        awk -v name="$ARCHIVE_NAME" '
            /^[0-9A-Fa-f]+ [ *]/ { f = $0; sub(/^[0-9A-Fa-f]+ [ *]/, "", f); sub(/\r$/, "", f); if (f != name) print }
        ' "$SUMS"
    fi
    if [ "$NO_ARCHIVE" -eq 0 ]; then
        printf '%s  %s\n' "$(sha256_of "$ARCHIVE")" "$ARCHIVE_NAME"
    fi
} | sort -k2 >"$SUMS.tmp"
if [ -s "$SUMS.tmp" ]; then
    mv -f -- "$SUMS.tmp" "$SUMS"
else
    rm -f -- "$SUMS.tmp" "$SUMS"
fi
fi

CLEAN_PKG=""
CLEAN_ARCHIVE=""
if [ "$PROFILE" = none ]; then
    klog INFO pack.connection profile=none connection=none ca=none template=connection.env.example
else
    klog INFO pack.connection profile="$PROFILE" file="\"$(shown_path "$CONN_FILE")\"" sha256="$CONN_SHA256" addr="$CONN_ADDR" backup_ports="$CONN_BACKUP"
    klog INFO pack.ca "$CA_SUMMARY" source="$CA_ORIGIN" packaged=certs/ca.pem
fi
klog INFO pack.done version="$VERSION" target="$TARGET" profile="$PROFILE" dir="\"$PKG_DIR\""
if [ "$UNIVERSAL" -eq 1 ] && command -v lipo >/dev/null 2>&1; then
    klog INFO pack.universal lipo="\"$(lipo -info "$PKG_DIR/$EXE_NAME")\""
fi
