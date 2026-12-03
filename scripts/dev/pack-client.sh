#!/usr/bin/env bash
# Package the trading App and kunlun-cli with a connection profile and its CA certificate (Linux/macOS).
#
# Output:
#   <out-dir>/kunlun-trading-app-<version>-<target>[-<account>][-dev]/
#     kunlun-trading-app[.exe]  trading App (fonts embedded)
#     kunlun-cli[.exe]          command-line client for troubleshooting and scripts
#     connection.env            connection settings of the profile (gateway address, backup ports, where the
#                               CA certificate is); part of the App, replaced by every update
#     certs/ca.pem              gateway CA certificate of the profile (or --ca); never part of an update
#                               (not with --profile none)
#     connection.env.example    template of connection.env, only with --profile none
#     certs/README.md           what to do when the CA certificate is missing or cannot be used
#     docs/                     error-codes.md, protocols/client-v1.md, protocols/fix-dialect.md
#     licenses/OFL.txt          license of the embedded fonts
#     licenses/THIRD_PARTY_LICENSES.html  license texts of the Rust crates of the root workspace (cargo-about)
#     .env.example              template of the client settings (no password)
#     .env                      personal settings, only with --account, --password, --lang or --tz (the
#                               password only with --password)
#     README.md, LICENSE, NOTICE
#     SHA256SUMS                checksums of every file except the protected paths (.env, ca.pem,
#                               certs/*.pem) and SHA256SUMS itself
#     update-manifest.json      update manifest, only with --update-layout
#   <out-dir>/kunlun-trading-app-<version>-<target>[-<account>][-dev].tar.gz, or .zip for a Windows
#     --target (requires zip or bsdtar)
#   <out-dir>/SHA256SUMS        one line per archive in <out-dir>; the line of this archive is replaced
#   <update-layout>/<platform>/<version>/  the package without certs/ca.pem and .env, only with --update-layout
#
# <version> comes from [workspace.package] in the root Cargo.toml; <target> is the rustc target triple,
# or universal-apple-darwin with --universal.
# README.md, .env.example and certs/README.md come from apps/kunlun-trading-app/package/.
#
# Steps: check-versions.sh (every version number equals <version>); cargo test --locked -p kunlun-client
# -p kunlun-trading-app (host target); cargo build --release --locked -p kunlun-trading-app -p kunlun-cli
# (with --remap-path-prefix flags after the caller's own, scripts/lib/remap-paths.sh, so the executables
# carry no path of this machine); assemble the directory without the CA and .env, licenses/THIRD_PARTY_LICENSES.html
# included; normalize every file except the executables to LF; private-key scan; SHA256SUMS (sha256sum, else
# shasum -a 256); update-manifest.json and the copy into --update-layout; then certs/ca.pem and .env; archive.
# The output of rustc -V is logged.
#
# Third-party licenses: licenses/THIRD_PARTY_LICENSES.html is --third-party-licenses when given, else the one
# of the version directory --bin-dir names, else written by third-party-licenses.sh (cargo-about, installed
# with cargo install --locked cargo-about; whether it can run is checked before the build).
#
# Connection: --profile release (the default) or dev takes configs/app-connection/<profile>.env as
# connection.env; --connection-file takes another file. It must have a valid KUNLUN_GATEWAY_ADDR and a
# KUNLUN_TLS_CA that lists certs/ca.pem (an empty one means certs/ca.pem;ca.pem). A gateway address that is
# reachable from the internet in a file that git tracks is refused: such an address is never committed.
# --profile dev names the package ...-dev; it connects to the local gateway of start-all.
#
# CA certificate: --ca, else the profile's: dev takes logs/gateway-dev-ca.pem of the local cluster (new at
# every gateway start), release takes $KUNLUN_RELEASE_CA or ~/kunlun-ca/ca.pem (where publish-update.ps1
# puts the release CA on the build Mac). It is copied to certs/ca.pem after these checks, any of which stops
# the run with exit code 2 before anything is written: the file exists; it holds at least one CERTIFICATE
# block and no PRIVATE KEY; every certificate is a CA (basic constraints CA:TRUE, read with openssl, from
# the -text output where openssl x509 -ext is missing); release only: at least one certificate is valid
# now and the latest end of validity is at least 30 days away (--allow-expiring-ca accepts fewer). The log
# names the subject, the end of validity in UTC and UTC+08:00, the days left and the SHA-256 fingerprint.
#
# Neutral package: --profile none builds the package that is published openly. It carries no connection
# and no CA: no connection.env, no certs/ca.pem, no ca.pem and no .env; instead connection.env.example
# (the keys of configs/app-connection/connection.env.example with a placeholder gateway address, to be
# replaced as a whole by the connection.env of the operator) and certs/README.md. The package and archive
# names are those of the release profile, without a suffix. Refused together with none (exit code 2,
# nothing written): --ca, --connection-file, --allow-expiring-ca, --account, --password, --lang, --tz,
# --update-layout and --notes-file (an update directory always carries the release connection.env). The
# release checks of --update-layout (tag v<version> on HEAD, clean working tree, App version, update public
# keys) apply to it too, and --allow-untagged turns them into warnings. SHA256SUMS covers every file of the
# package; the connection.env and certs/ca.pem a user adds later are protected paths and not part of it.
# With an archive, <out-dir> receives the archive only: the package directory is removed afterwards and
# no <out-dir>/SHA256SUMS is written or changed; --no-archive keeps the directory. Other files of
# <out-dir>, such as the archives of other packages, are left alone.
#
# Personal settings: --account, --password, --lang and --tz write .env with exactly those keys; without them
# the package carries only .env.example. The connection never goes into .env. --account makes a package
# for one client: the directory and archive names end in -<account>.
# --password (requires --account) stores the login password in .env in plain text (file mode 0600), so
# the App logs in without typing it; anyone holding the package can then log in as that account. Leave
# it out for packages handed to clients.
#
# Private-key scan: no file other than the two executables may contain the text "PRIVATE KEY"; the
# executables may not contain a PEM private-key header ("-----BEGIN ... PRIVATE KEY"), because their
# TLS code carries the bare PEM label names. A hit removes the output of this run.
#
# --bin-dir skips both cargo steps; it needs no Rust toolchain when the license texts come from
# --third-party-licenses or from the version directory it names. Without --target it assumes the host
# platform, derived from uname without rustc (<arch>-unknown-linux-gnu, <arch>-apple-darwin, or
# <arch>-pc-windows-msvc under MSYS/Cygwin); pass --target when the executables were built for another
# target (universal-apple-darwin for executables that lipo combined). The .exe suffix follows the
# target. --bin-dir may be a version directory of an update layout, signed or not (for example
# ~/dist/updates/macos/0.0.5): its update-manifest.json must name <version>, and both executables must have
# the size and SHA-256 it lists, so the package holds exactly the executables of that release; without
# --target the target comes from the manifest. A connection.env there that differs from the profile's is
# reported as a warning. On Windows, builds run through pack-client.ps1 because Git Bash /usr/bin/link
# shadows MSVC link.exe; this script accepts only --bin-dir there.
#
# --universal (macOS only) builds a universal binary for Intel and Apple silicon Macs: after the tests
# on the host target, cargo build --release --locked --target <triple> for aarch64-apple-darwin and for
# x86_64-apple-darwin, lipo -create into a temporary directory, then the --bin-dir steps with the
# target universal-apple-darwin; at the end lipo -info shows the architectures of the App. Both rustup
# targets must be installed; a missing one stops the run with the rustup target add command to run.
#
# Update layout: --update-layout <dir> prepares the package as a release for the App's online update. It
# takes the release profile only: --profile dev and --connection-file are refused (exit code 2, nothing
# written). The target decides the platform, windows (*-windows-*) or macos (*-apple-darwin,
# universal-apple-darwin included); other targets are refused. The script writes update-manifest.json
# (UTF-8, LF) into the package directory before the CA and .env are added: format, app, version, platform,
# targets (aarch64-apple-darwin and x86_64-apple-darwin for universal-apple-darwin), published_at (UTC
# packing time), commit, entry (the App executable), env_template (.env.example), notes (--notes-file),
# every file of the package except the manifest and its signature, sorted by path, with size, SHA-256 and
# exec (the two executables only), and build (rustc -V and the build host; left out with --bin-dir, whose
# compiler is unknown). connection.env is one of those files, so every update replaces it. Every path must
# follow the manifest path rules (segments of A-Z a-z 0-9 . _ - separated by /, no . or .. segment, no
# segment ending in a dot, no Windows device name, no two paths differing only in letter case, no file
# that is also a directory of another), and no protected path (.env, ca.pem, certs and certs/*.pem, logs/,
# .update/, update-manifest.json and its .minisig) may be listed; at most 1000 files and 256 MiB. Then the
# package directory is copied to <dir>/<platform>/<version>/, through a temporary .incoming-<version>
# directory; an earlier copy of the same version is replaced, other versions are left alone. The copy must
# hold no *.pem and no .env file; only after it, certs/ca.pem and .env go into the package directory, so
# the archive to hand out is the version directory plus the CA (and .env). The copy is unsigned:
# kunlun-secret sign-update signs it on Windows, where the update signing key is kept, and kunlun-system
# serves only signed versions.
#
# Release checks of --update-layout, before anything is written: the tag v<version> exists and points
# to HEAD, and git status --porcelain is empty. After the build: kunlun-trading-app --version prints
# <version>, and kunlun-trading-app --update-keys prints at least one update public key. An executable
# of another operating system than the machine's (--bin-dir with a --target of another OS, such as the macOS
# executables on Windows) is not run: its version comes from the update-manifest.json of --bin-dir (checked
# against <version>; without one the version is not checked and a warning says so), and every update public
# key line of apps/kunlun-trading-app/update-keys must occur in the executable's bytes.
# --allow-untagged turns the tag, clean-tree and key checks into warnings, for trial runs; such a
# package must not be published. The manifest's commit is the short HEAD, followed by -dirty when git
# status --porcelain lists anything; the build receives the same value as KUNLUN_APP_COMMIT, so the
# About window and the manifest agree. With --bin-dir the executables keep the commit they were built
# from.
#
# Relative paths in options resolve against the current directory. Any failure after the output
# directory was created removes the package directory, archive and update-layout copy of this run.
#
# Runs under bash 3.2 with the BSD tools of macOS; --notes-file needs iconv, the CA checks need openssl.
#
# Usage: scripts/dev/pack-client.sh [options]
#   --out-dir <dir>         Output directory (default: dist in the repository root)
#   --target <triple>       Target triple (default: host); another target is built with cargo --target
#   --universal             macOS: build and pack a universal binary (aarch64 and x86_64 combined by lipo)
#   --skip-tests            Skip cargo test
#   --no-archive            Create only the directory, without an archive
#   --bin-dir <dir>         Use built kunlun-trading-app and kunlun-cli from <dir>, or a version directory of
#                           an update layout; skip cargo test and build
#   --profile <release|dev|none>
#                           Connection profile (default release); dev is the local cluster of start-all,
#                           names the package ...-dev and is refused with --update-layout; none packs
#                           without connection and CA (see Neutral package)
#   --connection-file <file>
#                           Connection file to package as connection.env instead of the profile's; the
#                           profile still decides the CA source and its checks. Refused with --update-layout
#   --ca <file>             Gateway CA certificate (PEM) to package as certs/ca.pem instead of the profile's
#   --allow-expiring-ca     Accept a release CA with fewer than 30 days left (a warning instead of a refusal)
#   --account <account>     KUNLUN_ACCOUNT, 11 characters (4 ASCII letters or digits, then 7 digits);
#                           makes a package for one client
#   --password <password>   KUNLUN_PASSWORD of --account, in plain text (1-256 bytes, no control
#                           characters); personal and test packages only, it also stays in the history
#   --lang <en|zh-CN>       KUNLUN_GUI_LANG, default interface language (zh-CN: Simplified Chinese)
#   --tz <zone>             KUNLUN_GUI_TZ, IANA name such as Asia/Shanghai (the App checks it at startup)
#   --update-layout <dir>   Write update-manifest.json and copy the package directory without the CA and
#                           .env, unsigned, to <dir>/<platform>/<version>/; release profile only (see
#                           Update layout)
#   --allow-untagged        With --update-layout or --profile none: a missing or misplaced tag, a working
#                           tree that is not clean, and an App without update public keys only warn; for
#                           trial runs, never publish the result
#   --notes-file <json>     With --update-layout: release notes for the manifest's notes, shown when the
#                           update is offered (none without it). A UTF-8 JSON object (at most 64 KiB)
#                           with the optional string fields en and zh-CN, at least one, neither empty;
#                           other fields, other value types, raw control characters in a string and
#                           \u escapes of non-ASCII characters (write the characters themselves) are
#                           refused; the zh-CN text must be encodable in GB2312, the character set of
#                           the App's Chinese font. The notes of each release are kept in
#                           apps/kunlun-trading-app/package/release-notes/<version>.json
#   --third-party-licenses <file>
#                           THIRD_PARTY_LICENSES.html to package as licenses/THIRD_PARTY_LICENSES.html
#                           instead of generating one with cargo-about
#   -h, --help              Show help
#
# Examples:
#   scripts/dev/pack-client.sh --universal --update-layout ~/dist/updates --ca ~/kunlun-ca/ca.pem
#   scripts/dev/pack-client.sh --bin-dir ~/dist/updates/macos/0.0.5 --ca ~/kunlun-ca/ca.pem
#   scripts/dev/pack-client.sh --profile dev --skip-tests
#   scripts/dev/pack-client.sh --profile none --universal
#
# Exit codes: 0 success; 1 build, test or packaging failure (a private key in the package included);
# 2 invalid options or inputs, or a release check that fails before the build (nothing is written).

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
TARGET=""
SKIP_TESTS=0
NO_ARCHIVE=0
BIN_DIR=""
PROFILE=release
CONNECTION_FILE=""
CA=""
ALLOW_EXPIRING_CA=0
ACCOUNT=""
PASSWORD=""
GUI_LANG=""
GUI_TZ=""
UPDATE_LAYOUT=""
ALLOW_UNTAGGED=0
NOTES_FILE=""
THIRD_PARTY_LICENSES=""
UNIVERSAL=0
EXECUTABLES=(kunlun-trading-app kunlun-cli)
# Package files copied from the repository: <source relative to the repository root>|<destination in the package>
PACKAGE_FILES=(
    "LICENSE|LICENSE"
    "NOTICE|NOTICE"
    "apps/kunlun-trading-app/package/README.md|README.md"
    "apps/kunlun-trading-app/package/.env.example|.env.example"
    "apps/kunlun-trading-app/package/certs/README.md|certs/README.md"
    "apps/kunlun-trading-app/assets/fonts/OFL.txt|licenses/OFL.txt"
    "docs/error-codes.md|docs/error-codes.md"
    "docs/protocols/client-v1.md|docs/protocols/client-v1.md"
    "docs/protocols/fix-dialect.md|docs/protocols/fix-dialect.md"
)

# Update layout: the manifest and its signature, the limits a manifest must stay within, the target of a
# macOS universal binary and its two triples (the rules of kunlun_common::client_update)
MANIFEST_NAME=update-manifest.json
SIGNATURE_NAME=update-manifest.json.minisig
MAX_MANIFEST_FILES=1000
MAX_MANIFEST_SIZE=268435456
MAX_NOTES_BYTES=65536
UNIVERSAL_TARGET=universal-apple-darwin
UNIVERSAL_TRIPLES=(aarch64-apple-darwin x86_64-apple-darwin)
# Windows device names, compared with the part of a path segment before its first dot
DEVICE_NAMES=" con prn aux nul com0 com1 com2 com3 com4 com5 com6 com7 com8 com9 lpt0 lpt1 lpt2 lpt3 lpt4 lpt5 lpt6 lpt7 lpt8 lpt9 "
NL=$'\n'

# Help text comes from the header comments, from line 2 through the first non-comment line
usage() { awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"; }

# Output of this run, removed by on_exit after any failure
CLEAN_PKG=""
CLEAN_ARCHIVE=""
CLEAN_LAYOUT=""
# Executables combined by lipo for --universal, removed by on_exit in any case
TMP_BIN=""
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
    if [ -n "$TMP_BIN" ] && [ -d "$TMP_BIN" ]; then
        rm -rf -- "$TMP_BIN"
    fi
    if [ "$rc" -ne 0 ]; then
        if [ "$DIED" -eq 0 ]; then
            klog ERROR pack.failed exit="$rc" msg="unexpected command failure"
            rc=1
        fi
        local p
        for p in "$CLEAN_PKG" "$CLEAN_ARCHIVE" "$CLEAN_LAYOUT"; do
            if [ -n "$p" ] && [ -e "$p" ]; then
                rm -rf -- "$p"
                klog WARN pack.cleanup removed="\"$p\""
            fi
        done
    fi
    exit "$rc"
}
trap on_exit EXIT

# Double-quoted .env value: common's loader takes it verbatim apart from the \\ \" \$ escapes
env_quote() {
    local v="$1"
    v="${v//\\/\\\\}"
    v="${v//\"/\\\"}"
    v="${v//\$/\\\$}"
    printf '"%s"' "$v"
}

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

# Host target derived from uname, for --bin-dir on machines without a Rust toolchain
host_triple_without_rustc() {
    local machine kernel
    machine="$(uname -m)"
    kernel="$(uname -s)"
    case "$machine" in
        arm64) machine=aarch64 ;;
        amd64) machine=x86_64 ;;
    esac
    case "$kernel" in
        Darwin) printf '%s-apple-darwin\n' "$machine" ;;
        MINGW* | MSYS* | CYGWIN*) printf '%s-pc-windows-msvc\n' "$machine" ;;
        *) printf '%s-unknown-linux-gnu\n' "$machine" ;;
    esac
}

# A path relative to the repository root when it lies inside it
shown_path() {
    case "$1" in
        "$REPO_ROOT"/*) printf '%s\n' "${1#"$REPO_ROOT"/}" ;;
        *) printf '%s\n' "$1" ;;
    esac
}

# The value of the first line of the manifest $1 that starts with two blanks and "$2": (a string field)
manifest_string() {
    awk -F'"' -v key="$2" '$1 == "  " && $2 == key { print $4; exit }' "$1"
}

SHA_TOOL=""
sha256_of() {
    if [ "$SHA_TOOL" = "sha256sum" ]; then
        sha256sum <"$1" | awk '{ print $1 }'
    else
        shasum -a 256 <"$1" | awk '{ print $1 }'
    fi
}

# JSON string literal of $1 with quotes and backslashes escaped (callers pass no control characters)
json_str() {
    local v="$1"
    v="${v//\\/\\\\}"
    v="${v//\"/\\\"}"
    printf '"%s"' "$v"
}

# Runs iconv with the given arguments only to learn whether its input converts. The output goes
# through a pipe instead of straight to /dev/null: the iconv of macOS reports some valid input as an
# error ("Inappropriate ioctl for device") when it writes to /dev/null itself.
iconv_converts() {
    iconv "$@" 2>/dev/null | cat >/dev/null
    return "${PIPESTATUS[0]}"
}

# Checks the release notes file $1 against the rules of --notes-file, byte by byte. Prints one line per
# field, en before zh-CN: <field> TAB <the JSON string literal as the file writes it> TAB <its
# characters without the escape sequences, which stand only for ASCII characters>. When a rule is
# broken it prints the reason instead and fails.
parse_notes() {
    awk '
        function fail(msg) { print msg; exit 1 }
        function skip_ws() { while (i <= n && index(" \t\r\n", substr(text, i, 1)) > 0) i++ }
        function read_string(   c, start, h) {
            start = i
            i++
            plain = ""
            while (1) {
                if (i > n) fail("a string is not terminated")
                c = substr(text, i, 1)
                if (c == "\"") break
                if (c == "\\") {
                    c = substr(text, i + 1, 1)
                    if (c == "") fail("a string is not terminated")
                    if (index("\"\\/bfnrt", c) > 0) { i += 2; continue }
                    if (c == "u") {
                        h = substr(text, i + 2, 4)
                        if (h !~ /^[0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f][0-9A-Fa-f]$/) fail("invalid \\u escape")
                        if (h !~ /^00[0-7]/) fail("\\u" h " stands for a non-ASCII character; write the character itself (UTF-8)")
                        i += 6
                        continue
                    }
                    fail("invalid escape \\" c)
                }
                if (c ~ /[[:cntrl:]]/) fail("a control character inside a string; write line breaks and tabs as \\n and \\t")
                plain = plain c
                i++
            }
            i++
            lit = substr(text, start, i - start)
        }
        { text = (NR == 1 ? $0 : text "\n" $0) }
        END {
            n = length(text)
            i = 1
            if (substr(text, 1, 3) == "\357\273\277") i = 4
            skip_ws()
            if (substr(text, i, 1) != "{") fail("expected a JSON object")
            i++
            skip_ws()
            if (substr(text, i, 1) == "}") fail("the object is empty; give en, zh-CN or both")
            while (1) {
                if (substr(text, i, 1) != "\"") fail("expected a field name")
                read_string()
                name = substr(lit, 2, length(lit) - 2)
                if (lit != "\"en\"" && lit != "\"zh-CN\"") fail("unknown field " name "; only en and zh-CN")
                if (name in values) fail("field " name " appears twice")
                skip_ws()
                if (substr(text, i, 1) != ":") fail("expected : after " name)
                i++
                skip_ws()
                if (substr(text, i, 1) != "\"") fail("the value of " name " is not a string")
                read_string()
                rest = plain
                gsub(/ /, "", rest)
                if (rest == "") fail("the value of " name " is empty")
                values[name] = lit
                plains[name] = plain
                skip_ws()
                c = substr(text, i, 1)
                i++
                if (c == "}") break
                if (c != ",") fail("expected , or } after the value of " name)
                skip_ws()
            }
            skip_ws()
            if (i <= n) fail("text after the JSON object")
            if ("en" in values) printf "en\t%s\t%s\n", values["en"], plains["en"]
            if ("zh-CN" in values) printf "zh-CN\t%s\t%s\n", values["zh-CN"], plains["zh-CN"]
        }
    ' "$1"
}

# A failed release check: a warning with --allow-untagged, otherwise the end of the run with exit code $1
release_check_failed() {
    if [ "$ALLOW_UNTAGGED" -eq 1 ]; then
        klog WARN pack.release msg="\"$2; allowed by --allow-untagged, never publish this package\""
    else
        die "$1" pack.release msg="\"$2\""
    fi
}

# Why the manifest path $1 breaks the manifest path rules; prints nothing when it follows them
manifest_path_problem() {
    local rest="$1/" segment stem
    if [ -z "$1" ]; then
        printf 'empty path'
        return
    fi
    while [ -n "$rest" ]; do
        segment="${rest%%/*}"
        rest="${rest#*/}"
        case "$segment" in
            "") printf 'empty segment'; return ;;
            . | ..) printf 'dot segment'; return ;;
            *[!A-Za-z0-9._-]*) printf 'character outside A-Z a-z 0-9 . _ -'; return ;;
            *.) printf 'segment ends with a dot'; return ;;
        esac
        stem="$(printf '%s' "${segment%%.*}" | tr 'A-Z' 'a-z')"
        case "$DEVICE_NAMES" in
            *" $stem "*) printf 'Windows device name'; return ;;
        esac
    done
}

# Whether the manifest path $1, which follows the path rules, is protected (never part of an update)
is_protected_path() {
    local lower first
    lower="$(printf '%s' "$1" | tr 'A-Z' 'a-z')"
    first="${lower%%/*}"
    case "$first" in
        logs | .update) return 0 ;;
    esac
    if [ "$first" = "$lower" ]; then
        case "$lower" in
            .env | ca.pem | certs | "$MANIFEST_NAME" | "$SIGNATURE_NAME") return 0 ;;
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

while [ $# -gt 0 ]; do
    case "$1" in
        --out-dir) need_value "$1" $#; OUT_DIR="$2"; shift ;;
        --target) need_value "$1" $#; TARGET="$2"; shift ;;
        --skip-tests) SKIP_TESTS=1 ;;
        --no-archive) NO_ARCHIVE=1 ;;
        --bin-dir) need_value "$1" $#; BIN_DIR="$2"; shift ;;
        --profile) need_value "$1" $#; PROFILE="$2"; shift ;;
        --connection-file) need_value "$1" $#; CONNECTION_FILE="$2"; shift ;;
        --ca) need_value "$1" $#; CA="$2"; shift ;;
        --allow-expiring-ca) ALLOW_EXPIRING_CA=1 ;;
        --account) need_value "$1" $#; ACCOUNT="$2"; shift ;;
        --password) need_value "$1" $#; PASSWORD="$2"; shift ;;
        --lang) need_value "$1" $#; GUI_LANG="$2"; shift ;;
        --tz) need_value "$1" $#; GUI_TZ="$2"; shift ;;
        --update-layout) need_value "$1" $#; UPDATE_LAYOUT="$2"; shift ;;
        --allow-untagged) ALLOW_UNTAGGED=1 ;;
        --notes-file) need_value "$1" $#; NOTES_FILE="$2"; shift ;;
        --third-party-licenses) need_value "$1" $#; THIRD_PARTY_LICENSES="$2"; shift ;;
        --universal) UNIVERSAL=1 ;;
        -h | --help) usage; exit 0 ;;
        *) usage >&2; die 2 pack.args msg="\"unknown option: $1\"" ;;
    esac
    shift
done

# ---------------------------------------------------------------- options
if [ -n "$OUT_DIR" ]; then OUT_FULL="$(abs_path "$OUT_DIR")"; else OUT_FULL="$REPO_ROOT/dist"; fi

case "$PROFILE" in
    dev | release | none) ;;
    *) die 2 pack.args msg="\"--profile must be dev, release or none\"" value="\"$PROFILE\"" ;;
esac

# A neutral package carries neither a connection nor a CA nor personal settings
if [ "$PROFILE" = none ]; then
    for refused in "--ca:$CA" "--connection-file:$CONNECTION_FILE" "--account:$ACCOUNT" "--password:$PASSWORD"         "--lang:$GUI_LANG" "--tz:$GUI_TZ" "--update-layout:$UPDATE_LAYOUT" "--notes-file:$NOTES_FILE"; do
        [ -z "${refused#*:}" ] ||
            die 2 pack.args msg="\"--profile none is refused together with ${refused%%:*}: a neutral package carries no connection, CA or personal settings\""
    done
    [ "$ALLOW_EXPIRING_CA" -eq 0 ] ||
        die 2 pack.args msg="\"--profile none is refused together with --allow-expiring-ca: a neutral package carries no CA\""
fi

# An update root serves every client: only the release profile goes there, and never a CA or a .env
LAYOUT_FULL=""
NOTES_EN=""
NOTES_ZH=""
if [ -n "$UPDATE_LAYOUT" ]; then
    [ "$PROFILE" = release ] ||
        die 2 pack.args msg="\"--update-layout takes the release profile only; a --profile dev package is for local tests and never reaches an update root\""
    [ -z "$CONNECTION_FILE" ] ||
        die 2 pack.args msg="\"--update-layout takes the release profile only; leave out --connection-file\""
    LAYOUT_FULL="$(abs_path "$UPDATE_LAYOUT")"
    [ ! -f "$LAYOUT_FULL" ] || die 2 pack.args msg="\"--update-layout is a file\"" path="\"$LAYOUT_FULL\""
    if [ -n "$NOTES_FILE" ]; then
        notes_full="$(abs_path "$NOTES_FILE")"
        [ -f "$notes_full" ] || die 2 pack.notes msg="\"release notes file not found\"" path="\"$notes_full\""
        command -v iconv >/dev/null 2>&1 || die 2 pack.notes msg="\"--notes-file needs iconv\""
        [ "$(($(wc -c <"$notes_full")))" -le "$MAX_NOTES_BYTES" ] ||
            die 2 pack.notes msg="\"release notes file is larger than $MAX_NOTES_BYTES bytes\"" path="\"$notes_full\""
        iconv_converts -f UTF-8 -t UTF-8 <"$notes_full" ||
            die 2 pack.notes msg="\"release notes file is not UTF-8\"" path="\"$notes_full\""
        notes_lines="$(parse_notes "$notes_full")" || die 2 pack.notes msg="\"$notes_lines\"" path="\"$notes_full\""
        while IFS=$'\t' read -r field literal plain; do
            case "$field" in
                en) NOTES_EN="$literal" ;;
                zh-CN)
                    printf '%s' "$plain" | iconv_converts -f UTF-8 -t GB2312 ||
                        die 2 pack.notes msg="\"the zh-CN text has a character outside GB2312, which the App's Chinese font may lack\"" path="\"$notes_full\""
                    NOTES_ZH="$literal"
                    ;;
            esac
        done <<EOF
$notes_lines
EOF
    fi
elif [ -n "$NOTES_FILE" ]; then
    die 2 pack.args msg="\"--notes-file needs --update-layout\""
elif [ "$ALLOW_UNTAGGED" -eq 1 ] && [ "$PROFILE" != none ]; then
    die 2 pack.args msg="\"--allow-untagged needs --update-layout or --profile none\""
fi
if [ "$UNIVERSAL" -eq 1 ]; then
    [ "$(uname -s)" = Darwin ] || die 2 pack.args msg="\"--universal builds on macOS only\""
    [ -z "$TARGET" ] || die 2 pack.args msg="\"--universal builds both macOS targets; leave out --target\""
    [ -z "$BIN_DIR" ] ||
        die 2 pack.args msg="\"--universal builds the executables; for executables lipo already combined pass --bin-dir with --target $UNIVERSAL_TARGET\""
fi

if [ -n "$TARGET" ] && ! [[ "$TARGET" =~ ^[A-Za-z0-9._-]+$ ]]; then
    die 2 pack.args msg="\"invalid --target\"" value="\"$TARGET\""
fi
if [ -n "$ACCOUNT" ] && ! [[ "$ACCOUNT" =~ ^[A-Za-z0-9]{4}[0-9]{7}$ ]]; then
    die 2 pack.args msg="\"--account must be 4 ASCII letters or digits followed by 7 digits\"" value="\"$ACCOUNT\""
fi
case "$GUI_LANG" in
    "" | en | zh-CN) ;;
    *) die 2 pack.args msg="\"--lang must be en or zh-CN\"" value="\"$GUI_LANG\"" ;;
esac
if [ -n "$GUI_TZ" ] && ! [[ "$GUI_TZ" =~ ^[A-Za-z][A-Za-z0-9_+/-]*$ ]]; then
    die 2 pack.args msg="\"--tz must be an IANA time zone name such as Asia/Shanghai\"" value="\"$GUI_TZ\""
fi
if [ -n "$PASSWORD" ]; then
    [ -n "$ACCOUNT" ] || die 2 pack.args msg="\"--password needs --account (the password belongs to one account)\""
    if [[ "$PASSWORD" =~ [[:cntrl:]] ]]; then
        die 2 pack.args msg="\"--password must not contain control characters\""
    fi
    # LC_ALL=C makes the length a byte count
    [ "${#PASSWORD}" -le 256 ] || die 2 pack.args msg="\"--password is longer than 256 bytes\""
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

BIN_FULL=""
BIN_MANIFEST=""
if [ -n "$BIN_DIR" ]; then
    BIN_FULL="$(abs_path "$BIN_DIR")"
    [ -d "$BIN_FULL" ] || die 2 pack.args msg="\"--bin-dir is not a directory\"" path="\"$BIN_FULL\""
    # A version directory of an update layout: its manifest pins the executables
    [ ! -f "$BIN_FULL/$MANIFEST_NAME" ] || BIN_MANIFEST="$BIN_FULL/$MANIFEST_NAME"
else
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*)
            die 2 pack.args msg="\"on Windows build with scripts/dev/pack-client.ps1, or pass --bin-dir\"" ;;
    esac
fi

for pair in "${PACKAGE_FILES[@]}"; do
    [ -f "$REPO_ROOT/${pair%%|*}" ] || die 1 pack.args msg="\"package source missing\"" path="\"$REPO_ROOT/${pair%%|*}\""
done

# ---------------------------------------------------------------- third-party licenses
# licenses/THIRD_PARTY_LICENSES.html: --third-party-licenses, else the one of the version directory --bin-dir
# names, else written by cargo-about while the package is assembled
LICENSES_FILE=""
if [ -n "$THIRD_PARTY_LICENSES" ]; then
    LICENSES_FILE="$(abs_path "$THIRD_PARTY_LICENSES")"
    [ -f "$LICENSES_FILE" ] || die 2 pack.args msg="\"--third-party-licenses is not a file\"" path="\"$LICENSES_FILE\""
elif [ -n "$BIN_MANIFEST" ] && [ -f "$BIN_FULL/licenses/THIRD_PARTY_LICENSES.html" ]; then
    LICENSES_FILE="$BIN_FULL/licenses/THIRD_PARTY_LICENSES.html"
elif ! bash "$SCRIPT_DIR/third-party-licenses.sh" --check; then
    die 1 pack.licenses msg="\"cargo-about is needed for licenses/THIRD_PARTY_LICENSES.html; install it, or pass --third-party-licenses <file>\""
fi

if command -v sha256sum >/dev/null 2>&1; then
    SHA_TOOL=sha256sum
elif command -v shasum >/dev/null 2>&1; then
    SHA_TOOL=shasum
else
    die 1 pack.args msg="\"sha256sum or shasum is required\""
fi

cd "$REPO_ROOT"

# ---------------------------------------------------------------- version
bash "$SCRIPT_DIR/check-versions.sh" ||
    die 1 pack.version msg="\"the version numbers of the repository differ; see scripts/dev/check-versions.sh\""
VERSION="$(awk '
    /^\[/ { in_pkg = ($0 == "[workspace.package]") }
    in_pkg && /^version[[:space:]]*=/ { gsub(/.*=[[:space:]]*"|".*/, ""); print; exit }
' Cargo.toml | tr -d '\r')"
if [ -z "$VERSION" ]; then
    die 1 pack.version msg="\"cannot read [workspace.package] version from Cargo.toml\""
fi

# ---------------------------------------------------------------- target
RUSTC_VERSION=""
BUILD_HOST=""
if [ -n "$BIN_FULL" ]; then
    if [ -z "$TARGET" ] && [ -n "$BIN_MANIFEST" ]; then
        m_targets="$(awk -F'"' '$1 == "  " && $2 == "targets" { for (i = 4; i <= NF; i += 2) print $i; exit }' "$BIN_MANIFEST")"
        m_count="$(printf '%s\n' "$m_targets" | awk 'NF { n++ } END { print n + 0 }')"
        if [ "$(manifest_string "$BIN_MANIFEST" platform)" = macos ] && [ "$m_count" -gt 1 ]; then
            TARGET="$UNIVERSAL_TARGET"
        elif [ "$m_count" -eq 1 ]; then
            TARGET="$m_targets"
        fi
    fi
    TARGET="${TARGET:-$(host_triple_without_rustc)}"
    STAGE_BIN="$BIN_FULL"
else
    command -v cargo >/dev/null 2>&1 || die 1 pack.build msg="\"cargo not found; install Rust or pass --bin-dir\""
    # The compiler cargo uses: $RUSTC when set, else rustc with the toolchain selected in the repository
    rustc_cmd="${RUSTC:-rustc}"
    HOST="$("$rustc_cmd" -vV | awk '/^host:/ { print $2 }' | tr -d '\r')"
    RUSTC_VERSION="$("$rustc_cmd" -V | awk 'NR == 1' | tr -cd '[:print:]')"
    BUILD_HOST="$HOST"
    klog INFO pack.build rustc="\"$RUSTC_VERSION\"" host="$HOST"
    TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
    if [ "$UNIVERSAL" -eq 1 ]; then
        TARGET="$UNIVERSAL_TARGET"
        command -v lipo >/dev/null 2>&1 ||
            die 1 pack.build msg="\"lipo not found; install the Xcode Command Line Tools (xcode-select --install)\""
        command -v rustup >/dev/null 2>&1 || die 1 pack.build msg="\"--universal needs rustup to check the installed targets\""
        installed="$(rustup target list --installed | tr -d '\r')"
        for t in "${UNIVERSAL_TRIPLES[@]}"; do
            case "$NL$installed$NL" in
                *"$NL$t$NL"*) ;;
                *) die 1 pack.build msg="\"Rust target $t is not installed; run: rustup target add $t\"" ;;
            esac
        done
    else
        TARGET="${TARGET:-$HOST}"
        build_args=(build --release --locked -p kunlun-trading-app -p kunlun-cli)
        if [ "$TARGET" != "$HOST" ]; then
            build_args+=(--target "$TARGET")
            STAGE_BIN="$TARGET_DIR/$TARGET/release"
        else
            STAGE_BIN="$TARGET_DIR/release"
        fi
    fi
fi

# ---------------------------------------------------------------- release checks
PLATFORM=""
MANIFEST_TARGETS=""
GIT_COMMIT=""
# The release checks run for an update layout and for a neutral package, both of which are published
RELEASE_CHECKS=0
if [ -n "$UPDATE_LAYOUT" ] || [ "$PROFILE" = none ]; then RELEASE_CHECKS=1; fi
if [ -n "$UPDATE_LAYOUT" ]; then
    case "$TARGET" in
        *-windows-*) PLATFORM=windows ;;
        *-apple-darwin) PLATFORM=macos ;;
        *) die 2 pack.args msg="\"--update-layout serves only Windows (*-windows-*) and macOS (*-apple-darwin) targets\"" target="$TARGET" ;;
    esac
    if [ "$TARGET" = "$UNIVERSAL_TARGET" ]; then MANIFEST_TARGETS="${UNIVERSAL_TRIPLES[*]}"; else MANIFEST_TARGETS="$TARGET"; fi
fi
if [ "$RELEASE_CHECKS" -eq 1 ]; then
    GIT_COMMIT=unknown
    problems=()
    if ! command -v git >/dev/null 2>&1; then
        problems+=("git not found, so the tag and the working tree cannot be checked")
    elif ! head_hash="$(git rev-parse --verify -q HEAD 2>/dev/null)" || [ -z "$head_hash" ]; then
        problems+=("the repository has no HEAD commit")
    else
        GIT_COMMIT="$(git rev-parse --short=7 HEAD)"
        if ! status="$(git status --porcelain 2>/dev/null)" || [ -n "$status" ]; then
            GIT_COMMIT="$GIT_COMMIT-dirty"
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
    if [ "${#problems[@]}" -gt 0 ]; then
        for p in "${problems[@]}"; do
            if [ "$ALLOW_UNTAGGED" -eq 1 ]; then
                klog WARN pack.release msg="\"$p; allowed by --allow-untagged, never publish this package\""
            else
                klog ERROR pack.release msg="\"$p\""
            fi
        done
        [ "$ALLOW_UNTAGGED" -eq 1 ] ||
            die 2 pack.release msg="\"release checks failed; commit, tag v<version> on HEAD, or pass --allow-untagged for a trial run\""
    fi
    klog INFO pack.release platform="${PLATFORM:-none}" commit="$GIT_COMMIT" problems="${#problems[@]}"
fi

# ---------------------------------------------------------------- test and build
if [ -n "$BIN_FULL" ]; then
    klog INFO pack.build mode=bin-dir target="$TARGET" bin_dir="\"$BIN_FULL\""
    if [ -n "$UPDATE_LAYOUT" ]; then
        klog WARN pack.build msg="\"the executables keep the commit they were built from; the manifest records the working tree\"" commit="$GIT_COMMIT"
    fi
else
    if [ "$SKIP_TESTS" -eq 0 ]; then
        klog INFO pack.test packages="\"kunlun-client kunlun-trading-app\""
        cargo test --locked -p kunlun-client -p kunlun-trading-app || die 1 pack.test exit=$?
    fi
    # The About window shows the commit the build receives; the manifest records the same
    if [ -n "$UPDATE_LAYOUT" ]; then
        export KUNLUN_APP_COMMIT="$GIT_COMMIT"
    fi
    if [ "$UNIVERSAL" -eq 1 ]; then
        for t in "${UNIVERSAL_TRIPLES[@]}"; do
            klog INFO pack.build mode=cargo target="$t"
            CARGO_ENCODED_RUSTFLAGS="$(kunlun_remap_rustflags "$REPO_ROOT" "$t")" \
                cargo build --release --locked -p kunlun-trading-app -p kunlun-cli --target "$t" || die 1 pack.build exit=$?
        done
        TMP_BIN="$(mktemp -d "${TMPDIR:-/tmp}/kunlun-pack-universal.XXXXXX")"
        for b in "${EXECUTABLES[@]}"; do
            lipo -create -output "$TMP_BIN/$b" "$TARGET_DIR/${UNIVERSAL_TRIPLES[0]}/release/$b" \
                "$TARGET_DIR/${UNIVERSAL_TRIPLES[1]}/release/$b" || die 1 pack.build msg="\"lipo -create failed\"" executable="$b"
        done
        STAGE_BIN="$TMP_BIN"
        klog INFO pack.build mode=universal target="$TARGET" bin_dir="\"$TMP_BIN\""
    else
        klog INFO pack.build mode=cargo target="$TARGET"
        CARGO_ENCODED_RUSTFLAGS="$(kunlun_remap_rustflags "$REPO_ROOT" "$TARGET")" cargo "${build_args[@]}" || die 1 pack.build exit=$?
    fi
fi

EXE=""
case "$TARGET" in *windows*) EXE=".exe" ;; esac
INPUT_CODE=1
[ -z "$BIN_FULL" ] || INPUT_CODE=2
for b in "${EXECUTABLES[@]}"; do
    [ -f "$STAGE_BIN/$b$EXE" ] || die "$INPUT_CODE" pack.assemble msg="\"executable not found\"" path="\"$STAGE_BIN/$b$EXE\""
done

# --bin-dir names a version directory: the package takes exactly the executables its manifest lists
if [ -n "$BIN_MANIFEST" ]; then
    m_version="$(manifest_string "$BIN_MANIFEST" version)"
    [ "$m_version" = "$VERSION" ] ||
        die 2 pack.args msg="\"--bin-dir is a version directory of $m_version, the repository is at $VERSION; check out the tag of that version\"" bin_dir="\"$BIN_FULL\""
    for b in "${EXECUTABLES[@]}"; do
        entry="$(awk -F'"' -v p="$b$EXE" '$2 == "path" && $4 == p { size = $7; gsub(/[^0-9]/, "", size); print size " " $10; exit }' "$BIN_MANIFEST")"
        actual="$(($(wc -c <"$STAGE_BIN/$b$EXE"))) $(sha256_of "$STAGE_BIN/$b$EXE")"
        [ -n "$entry" ] && [ "$entry" = "$actual" ] ||
            die 2 pack.args msg="\"$b$EXE of --bin-dir differs from its update-manifest.json (or is not listed); the version directory was changed\"" path="\"$STAGE_BIN/$b$EXE\""
    done
    signed=no
    [ ! -f "$BIN_FULL/$SIGNATURE_NAME" ] || signed=yes
    klog INFO pack.build bin_dir.version="$m_version" commit="$(manifest_string "$BIN_MANIFEST" commit)" signed="$signed" executables=match
    if [ "$PROFILE" != none ] && [ -f "$BIN_FULL/connection.env" ] && [ "$(sha256_of "$BIN_FULL/connection.env")" != "$CONN_SHA256" ]; then
        klog WARN pack.connection msg="\"the connection.env of --bin-dir differs from the one packaged now; updated installations and this package then connect differently until the next update\"" \
            bin_dir="\"$BIN_FULL/connection.env\"" file="\"$CONN_FILE\""
    fi
fi

# Operating system of a target triple (windows, macos, linux) and of the machine running this script
target_os() {
    case "$1" in
        *-windows-*) echo windows ;;
        *-apple-darwin) echo macos ;;
        *-linux-*) echo linux ;;
        *) echo unknown ;;
    esac
}
host_os() {
    case "$(uname -s)" in
        MINGW* | MSYS* | CYGWIN*) echo windows ;;
        Darwin) echo macos ;;
        *) echo linux ;;
    esac
}

# The base64 key line of the minisign public key file $1 (the line after its comment), as build.rs embeds it
update_key_line() {
    tr -d '\r' <"$1" | awk 'NF { n++; if (n == 2) { gsub(/^[ \t]+|[ \t]+$/, ""); print; exit } }'
}

# The version must match in any case; the update keys only with --allow-untagged may be missing.
# An executable of another operating system (--bin-dir) is not run: its version comes from the
# update-manifest.json of --bin-dir, which was checked above against <version> and pins the executable by
# size and SHA-256, and its update keys are looked up in its bytes, where build.rs embeds the key lines.
if [ "$RELEASE_CHECKS" -eq 1 ]; then
    APP_EXE="$STAGE_BIN/kunlun-trading-app$EXE"
    if [ -n "$BIN_FULL" ] && [ "$(target_os "$TARGET")" != unknown ] && [ "$(target_os "$TARGET")" != "$(host_os)" ]; then
        if [ -n "$BIN_MANIFEST" ]; then
            klog INFO pack.release app_version="$VERSION" source=manifest
        else
            klog WARN pack.release msg="\"the executable is for another operating system and --bin-dir has no update-manifest.json: its version is not checked\"" path="\"$APP_EXE\""
        fi
        keys_found=0
        keys_missing=0
        for key_file in update.pub update-backup.pub; do
            [ -f "$REPO_ROOT/apps/kunlun-trading-app/update-keys/$key_file" ] || continue
            key="$(update_key_line "$REPO_ROOT/apps/kunlun-trading-app/update-keys/$key_file")"
            if [ -n "$key" ] && grep -a -q -F -e "$key" -- "$APP_EXE"; then
                keys_found=$((keys_found + 1))
            else
                keys_missing=$((keys_missing + 1))
                klog ERROR pack.release msg="\"the update public key of $key_file is not in the executable\"" path="\"$APP_EXE\""
            fi
        done
        if [ "$keys_missing" -gt 0 ]; then
            release_check_failed "$INPUT_CODE" "the App does not carry every update public key of apps/kunlun-trading-app/update-keys; rebuild it from this checkout"
        elif [ "$keys_found" -eq 0 ]; then
            release_check_failed "$INPUT_CODE" "apps/kunlun-trading-app/update-keys holds no update public key"
        else
            klog INFO pack.release update_keys="$keys_found" check=static
        fi
    else
        rc=0
        out="$("$APP_EXE" --version 2>/dev/null)" || rc=$?
        out="$(printf '%s\n' "$out" | tr -d '\r' | awk 'NF && !seen { print; seen = 1 }')"
        if [ "$rc" -eq 126 ] || [ "$rc" -eq 127 ]; then
            release_check_failed "$INPUT_CODE" "the version and update keys of the App are not checked: it cannot run on this machine (exit $rc)"
        elif [ "$rc" -ne 0 ] || [ "$out" != "kunlun-trading-app $VERSION" ]; then
            die "$INPUT_CODE" pack.release msg="\"kunlun-trading-app --version does not print kunlun-trading-app $VERSION\"" \
                found="\"$out\"" exit="$rc" path="\"$APP_EXE\""
        else
            klog INFO pack.release app_version="$VERSION"
            rc=0
            out="$("$APP_EXE" --update-keys 2>/dev/null)" || rc=$?
            keys="$(printf '%s\n' "$out" | tr -d '\r' | awk 'NF { n++ } END { print n + 0 }')"
            if [ "$rc" -ne 0 ] || [ "$keys" -eq 0 ]; then
                release_check_failed "$INPUT_CODE" "the App carries no update public key (kunlun-trading-app --update-keys prints nothing); put update.pub into apps/kunlun-trading-app/update-keys and rebuild"
            else
                klog INFO pack.release update_keys="$keys"
            fi
        fi
    fi
fi

is_executable() { [ "$1" = "kunlun-trading-app$EXE" ] || [ "$1" = "kunlun-cli$EXE" ]; }

# Relative paths of every file in the package, in byte order
list_files() { (cd "$PKG_DIR" && find . -type f | sed 's|^\./||' | sort); }

# Files of the manifest: path, size and SHA-256, in byte order of the path
M_PATHS=()
M_SIZES=()
M_SUMS=()

# Writes update-manifest.json into the package directory (see Update layout above)
write_manifest() {
    local rel problem size total=0 dup conflict required targets_json="" t n i sep exec_field
    while IFS= read -r rel; do
        case "$rel" in "$MANIFEST_NAME" | "$SIGNATURE_NAME") continue ;; esac
        problem="$(manifest_path_problem "$rel")"
        if [ -n "$problem" ]; then
            die 1 pack.manifest msg="\"a package path breaks the manifest path rules: $problem\"" path="\"$rel\""
        fi
        if is_protected_path "$rel"; then
            die 1 pack.manifest msg="\"a protected path cannot be part of an update\"" path="\"$rel\""
        fi
        size=$(($(wc -c <"$PKG_DIR/$rel")))
        M_PATHS+=("$rel")
        M_SIZES+=("$size")
        M_SUMS+=("$(sha256_of "$PKG_DIR/$rel")")
        total=$((total + size))
    done < <(list_files)
    n=${#M_PATHS[@]}
    [ "$n" -gt 0 ] || die 1 pack.manifest msg="\"the package directory is empty\""
    [ "$n" -le "$MAX_MANIFEST_FILES" ] || die 1 pack.manifest msg="\"the package has more than $MAX_MANIFEST_FILES files\"" files="$n"
    [ "$total" -le "$MAX_MANIFEST_SIZE" ] || die 1 pack.manifest msg="\"the package is larger than $MAX_MANIFEST_SIZE bytes\"" bytes="$total"
    dup="$(printf '%s\n' "${M_PATHS[@]}" | tr 'A-Z' 'a-z' | sort | uniq -d | awk 'NR == 1')"
    [ -z "$dup" ] || die 1 pack.manifest msg="\"two package paths differ only in letter case\"" path="\"$dup\""
    conflict="$(printf '%s\n' "${M_PATHS[@]}" | tr 'A-Z' 'a-z' | awk -F/ '
        { files[$0] = 1; p = $1; for (k = 2; k <= NF; k++) { dirs[p] = 1; p = p "/" $k } }
        END { for (f in files) if (f in dirs) { print f; exit } }
    ')"
    [ -z "$conflict" ] || die 1 pack.manifest msg="\"a package path is a file and also a directory of another file\"" path="\"$conflict\""
    for required in "kunlun-trading-app$EXE" .env.example connection.env; do
        case "$NL$(printf '%s\n' "${M_PATHS[@]}")$NL" in
            *"$NL$required$NL"*) ;;
            *) die 1 pack.manifest msg="\"the package lacks a file the manifest names\"" path="\"$required\"" ;;
        esac
    done

    for t in $MANIFEST_TARGETS; do
        targets_json="$targets_json${targets_json:+, }$(json_str "$t")"
    done
    {
        printf '{\n'
        printf '  "format": 1,\n'
        printf '  "app": "kunlun-trading-app",\n'
        printf '  "version": %s,\n' "$(json_str "$VERSION")"
        printf '  "platform": %s,\n' "$(json_str "$PLATFORM")"
        printf '  "targets": [%s],\n' "$targets_json"
        printf '  "published_at": %s,\n' "$(json_str "$(date -u +%Y-%m-%dT%H:%M:%SZ)")"
        printf '  "commit": %s,\n' "$(json_str "$GIT_COMMIT")"
        printf '  "entry": %s,\n' "$(json_str "kunlun-trading-app$EXE")"
        printf '  "env_template": ".env.example",\n'
        if [ -n "$NOTES_EN" ] || [ -n "$NOTES_ZH" ]; then
            printf '  "notes": {\n'
            if [ -n "$NOTES_EN" ]; then
                sep=""
                [ -z "$NOTES_ZH" ] || sep=","
                printf '    "en": %s%s\n' "$NOTES_EN" "$sep"
            fi
            if [ -n "$NOTES_ZH" ]; then
                printf '    "zh-CN": %s\n' "$NOTES_ZH"
            fi
            printf '  },\n'
        fi
        printf '  "files": [\n'
        i=0
        while [ "$i" -lt "$n" ]; do
            exec_field=""
            if is_executable "${M_PATHS[$i]}"; then exec_field=', "exec": true'; fi
            sep=","
            [ "$((i + 1))" -lt "$n" ] || sep=""
            printf '    {"path": %s, "size": %s, "sha256": "%s"%s}%s\n' "$(json_str "${M_PATHS[$i]}")" "${M_SIZES[$i]}" \
                "${M_SUMS[$i]}" "$exec_field" "$sep"
            i=$((i + 1))
        done
        if [ -n "$RUSTC_VERSION" ]; then
            printf '  ],\n'
            printf '  "build": {"rustc": %s, "host": %s}\n' "$(json_str "$RUSTC_VERSION")" "$(json_str "$BUILD_HOST")"
        else
            printf '  ]\n'
        fi
        printf '}\n'
    } >"$PKG_DIR/$MANIFEST_NAME.tmp"
    mv -f -- "$PKG_DIR/$MANIFEST_NAME.tmp" "$PKG_DIR/$MANIFEST_NAME"
    klog INFO pack.manifest files="$n" bytes="$total" targets="\"$MANIFEST_TARGETS\"" commit="$GIT_COMMIT" \
        notes="\"${NOTES_EN:+en}${NOTES_EN:+${NOTES_ZH:+,}}${NOTES_ZH:+zh-CN}\""
}

# ---------------------------------------------------------------- assemble
PKG_NAME="kunlun-trading-app-$VERSION-$TARGET"
KIND=app
[ "$PROFILE" != none ] || KIND=neutral
if [ -n "$ACCOUNT" ]; then
    PKG_NAME="$PKG_NAME-$ACCOUNT"
    KIND=account
fi
[ "$PROFILE" != dev ] || PKG_NAME="$PKG_NAME-dev"
if [ -n "$EXE" ]; then ARCHIVE_NAME="$PKG_NAME.zip"; else ARCHIVE_NAME="$PKG_NAME.tar.gz"; fi
PKG_DIR="$OUT_FULL/$PKG_NAME"
ARCHIVE="$OUT_FULL/$ARCHIVE_NAME"
VERSION_DIR=""
if [ -n "$UPDATE_LAYOUT" ]; then
    VERSION_DIR="$LAYOUT_FULL/$PLATFORM/$VERSION"
    case "$VERSION_DIR/" in "$PKG_DIR/"*) inside=1 ;; *) inside=0 ;; esac
    case "$PKG_DIR/" in "$VERSION_DIR/"*) inside=1 ;; esac
    if [ "$inside" -eq 1 ]; then
        die 2 pack.args msg="\"--update-layout must lie outside the package directory and the other way round\"" \
            pkg="\"$PKG_DIR\"" layout="\"$VERSION_DIR\""
    fi
fi
if [ -n "$BIN_FULL" ]; then
    case "$BIN_FULL/" in "$PKG_DIR/"*) inside=1 ;; *) inside=0 ;; esac
    case "$PKG_DIR/" in "$BIN_FULL/"*) inside=1 ;; esac
    if [ "$inside" -eq 1 ]; then
        die 2 pack.args msg="\"--bin-dir must lie outside the package directory and the other way round\"" \
            pkg="\"$PKG_DIR\"" bin_dir="\"$BIN_FULL\""
    fi
fi
mkdir -p "$OUT_FULL"
CLEAN_PKG="$PKG_DIR"
CLEAN_ARCHIVE="$ARCHIVE"

klog INFO pack.assemble kind="$KIND" profile="$PROFILE" pkg="\"$PKG_DIR\""
rm -rf -- "$PKG_DIR" "$ARCHIVE"
mkdir -p "$PKG_DIR"

for b in "${EXECUTABLES[@]}"; do
    cp "$STAGE_BIN/$b$EXE" "$PKG_DIR/"
    chmod 0755 "$PKG_DIR/$b$EXE"
done
for pair in "${PACKAGE_FILES[@]}"; do
    dst="$PKG_DIR/${pair#*|}"
    mkdir -p "$(dirname "$dst")"
    cp "$REPO_ROOT/${pair%%|*}" "$dst"
done

# License texts of the crates in the executables
mkdir -p "$PKG_DIR/licenses"
if [ -n "$LICENSES_FILE" ]; then
    cp "$LICENSES_FILE" "$PKG_DIR/licenses/THIRD_PARTY_LICENSES.html"
    klog INFO pack.licenses source="\"$(shown_path "$LICENSES_FILE")\""
else
    bash "$SCRIPT_DIR/third-party-licenses.sh" --out-dir "$PKG_DIR/licenses" ||
        die 1 pack.licenses msg="\"THIRD_PARTY_LICENSES.html could not be generated\""
fi

if [ "$PROFILE" = none ]; then
    # The user replaces this template as a whole by the connection.env of the operator
    cp "$REPO_ROOT/configs/app-connection/connection.env.example" "$PKG_DIR/connection.env.example"
else
    # The connection belongs to the App: listed in the manifest and replaced by every update
    cp "$CONN_FILE" "$PKG_DIR/connection.env"
fi

FILES=()
while IFS= read -r rel; do FILES+=("$rel"); done < <(list_files)

# Every file except the executables is text; normalize it to LF
converted=0
for rel in "${FILES[@]}"; do
    if is_executable "$rel"; then continue; fi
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
    if is_executable "$rel"; then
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
# The protected paths (.env, ca.pem, certs/*.pem) are left out, so the version directory and the package
# handed out carry the same SHA256SUMS
for rel in "${FILES[@]}"; do
    [ "$rel" != SHA256SUMS ] || continue
    if is_protected_path "$rel"; then continue; fi
    printf '%s  %s\n' "$(sha256_of "$PKG_DIR/$rel")" "$rel"
done >"$PKG_DIR/SHA256SUMS.tmp"
mv -f -- "$PKG_DIR/SHA256SUMS.tmp" "$PKG_DIR/SHA256SUMS"

# ---------------------------------------------------------------- update layout
if [ -n "$UPDATE_LAYOUT" ]; then
    write_manifest
    # Copied under a name kunlun-system ignores, then renamed, so no half-copied version is ever visible
    platform_dir="$LAYOUT_FULL/$PLATFORM"
    incoming="$platform_dir/.incoming-$VERSION"
    mkdir -p "$platform_dir"
    rm -rf -- "$incoming"
    CLEAN_LAYOUT="$incoming"
    cp -R "$PKG_DIR" "$incoming"
    rm -rf -- "$VERSION_DIR"
    mv -- "$incoming" "$VERSION_DIR"
    CLEAN_LAYOUT="$VERSION_DIR"
    # Updates never deliver a CA certificate or personal settings
    forbidden="$(cd "$VERSION_DIR" && find . -type f \( -iname '*.pem' -o -iname '.env' \) | sed 's|^\./||' | sort | paste -sd, -)"
    [ -z "$forbidden" ] ||
        die 1 pack.layout msg="\"the version directory holds a .pem or .env file; output removed\"" files="\"$forbidden\""
    klog INFO pack.layout platform="$PLATFORM" version="$VERSION" signed=no pem=none dir="\"$VERSION_DIR\""
fi

# ---------------------------------------------------------------- CA and personal settings
# Only the package handed out gets them, after the version directory was copied
mkdir -p "$PKG_DIR/certs"
[ "$PROFILE" = none ] || tr -d '\r' <"$CA_FULL" >"$PKG_DIR/certs/ca.pem"
env_lines=()
[ -z "$ACCOUNT" ] || env_lines+=("KUNLUN_ACCOUNT=$ACCOUNT")
[ -z "$PASSWORD" ] || env_lines+=("KUNLUN_PASSWORD=$(env_quote "$PASSWORD")")
[ -z "$GUI_LANG" ] || env_lines+=("KUNLUN_GUI_LANG=$GUI_LANG")
[ -z "$GUI_TZ" ] || env_lines+=("KUNLUN_GUI_TZ=$GUI_TZ")
if [ "${#env_lines[@]}" -gt 0 ]; then
    {
        printf '%s\n' '# kunlun-trading-app settings prepared by pack-client; README.md explains every key.'
        printf '%s\n' '# The connection to the server comes from connection.env, not from this file.'
        if [ -n "$PASSWORD" ]; then
            printf '%s\n' '# KUNLUN_PASSWORD is the login password in plain text: anyone who can read this file can log in.'
        else
            printf '%s\n' '# The password is not stored here: the App asks for it at login.'
        fi
        printf '%s\n' "${env_lines[@]}"
    } >"$PKG_DIR/.env"
    keys="$(printf '%s\n' "${env_lines[@]}" | cut -d= -f1 | paste -sd, -)"
    klog INFO pack.assemble prefill="\"$keys\""
    if [ -n "$PASSWORD" ]; then
        chmod 0600 "$PKG_DIR/.env"
        klog WARN pack.assemble msg="\".env holds the password of $ACCOUNT in plain text; keep the package to yourself\""
        case "$PASSWORD" in
            *"PRIVATE KEY"*) die 1 pack.scan msg="\"the .env holds the text PRIVATE KEY; output removed\"" ;;
        esac
    fi
fi

# ---------------------------------------------------------------- archive
if [ "$NO_ARCHIVE" -eq 0 ]; then
    if [ -n "$EXE" ]; then
        if command -v zip >/dev/null 2>&1; then
            (cd "$OUT_FULL" && zip -qrX "$ARCHIVE_NAME" "$PKG_NAME") || die 1 pack.archive msg="\"zip failed\""
        elif command -v bsdtar >/dev/null 2>&1; then
            (cd "$OUT_FULL" && bsdtar -a -cf "$ARCHIVE_NAME" "$PKG_NAME") || die 1 pack.archive msg="\"bsdtar failed\""
        else
            die 1 pack.archive msg="\"a Windows target needs zip or bsdtar; rerun with --no-archive\""
        fi
    else
        (cd "$OUT_FULL" && tar -czf "$ARCHIVE_NAME" "$PKG_NAME") || die 1 pack.archive msg="\"tar failed\""
    fi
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
CLEAN_LAYOUT=""
if [ "$PROFILE" = none ]; then
    klog INFO pack.connection profile=none connection=none ca=none template=connection.env.example
else
    klog INFO pack.connection profile="$PROFILE" file="\"$(shown_path "$CONN_FILE")\"" sha256="$CONN_SHA256" addr="$CONN_ADDR" backup_ports="$CONN_BACKUP"
    klog INFO pack.ca "$CA_SUMMARY" source="$CA_ORIGIN" packaged=certs/ca.pem
    klog INFO pack.ca ca.in_update_layout=no update_layout="\"${VERSION_DIR:-none}\""
fi
klog INFO pack.done version="$VERSION" target="$TARGET" kind="$KIND" profile="$PROFILE" dir="\"$PKG_DIR\""
if [ "$TARGET" = "$UNIVERSAL_TARGET" ] && command -v lipo >/dev/null 2>&1; then
    klog INFO pack.universal lipo="\"$(lipo -info "$PKG_DIR/kunlun-trading-app")\""
fi
if [ -n "$UPDATE_LAYOUT" ]; then
    klog INFO pack.next msg="\"sign it on Windows, then verify it, before it goes to an update root\"" \
        sign="\"kunlun-secret sign-update $VERSION_DIR\"" verify="\"kunlun-secret verify-update --pub <update.pub> $VERSION_DIR\""
fi
