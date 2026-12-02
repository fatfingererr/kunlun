#!/usr/bin/env bash
# remap-paths: compiler flags that keep the paths of the build machine out of release binaries
# (Linux, macOS, Git Bash). Panic messages, file!() and debug information then name neutral prefixes:
#   the user's home directory (with the cargo registry under it)   ~
#   CARGO_HOME, when it is set                                      ~/.cargo
#   the repository                                                  kunlun
#   CARGO_TARGET_DIR, when it is set                                kunlun/target
# rustc applies the last matching --remap-path-prefix, so the more specific prefixes come later. Under
# Git Bash the paths are given in the Windows form rustc sees (cygpath -w), and a *-windows-msvc target
# also names its PDB file without a directory (/PDBALTPATH:%_PDB%).
#
# Source it; it only defines functions and does nothing when it is loaded. A release build passes the
# flags to that one cargo command, so nothing else in the shell sees them:
#   CARGO_ENCODED_RUSTFLAGS="$(kunlun_remap_rustflags "$REPO_ROOT" "$TARGET")" cargo build --release ...
# The caller's own flags stay first: CARGO_ENCODED_RUSTFLAGS when it is set, else RUSTFLAGS split on
# whitespace (cargo reads only one of the two, CARGO_ENCODED_RUSTFLAGS first). Runs under bash 3.2.

# remap_native_path <path>
#   Prints the path in the form the compiler sees: without a trailing slash, in the Windows form under
#   Git Bash.
remap_native_path() {
    if command -v cygpath >/dev/null 2>&1; then
        cygpath -w "$1"
    else
        printf '%s\n' "${1%/}"
    fi
}

# kunlun_remap_rustflags <repo_root> [target_triple]
#   Prints the value of CARGO_ENCODED_RUSTFLAGS for a release build: the caller's flags, then the
#   remapping flags, separated by the 0x1f byte.
kunlun_remap_rustflags() {
    local repo="$1" target="${2:-}" sep out="" flag physical dir
    local -a flags=()
    sep="$(printf '\037')"
    if [ -n "${CARGO_ENCODED_RUSTFLAGS:-}" ]; then
        out="$CARGO_ENCODED_RUSTFLAGS"
    elif [ -n "${RUSTFLAGS:-}" ]; then
        read -r -a flags <<<"$RUSTFLAGS"
    fi
    if [ -n "${HOME:-}" ]; then
        flags+=("--remap-path-prefix=$(remap_native_path "$HOME")=~")
    fi
    if [ -n "${CARGO_HOME:-}" ]; then
        flags+=("--remap-path-prefix=$(remap_native_path "$CARGO_HOME")=~/.cargo")
    fi
    flags+=("--remap-path-prefix=$(remap_native_path "$repo")=kunlun")
    physical="$(cd "$repo" 2>/dev/null && pwd -P || printf '%s' "$repo")"
    if [ "$physical" != "$repo" ]; then
        flags+=("--remap-path-prefix=$(remap_native_path "$physical")=kunlun")
    fi
    if [ -n "${CARGO_TARGET_DIR:-}" ]; then
        case "$CARGO_TARGET_DIR" in
            /* | [A-Za-z]:[\\/]*) dir="$CARGO_TARGET_DIR" ;;
            *) dir="$repo/$CARGO_TARGET_DIR" ;;
        esac
        flags+=("--remap-path-prefix=$(remap_native_path "$dir")=kunlun/target")
    fi
    case "$target" in
        *-windows-msvc) flags+=('-Clink-arg=/PDBALTPATH:%_PDB%') ;;
    esac
    for flag in "${flags[@]}"; do
        out="${out:+$out$sep}$flag"
    done
    printf '%s' "$out"
}
