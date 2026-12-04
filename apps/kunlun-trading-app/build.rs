//! Build information of the trading App, read with `env!` at compile time:
//!
//! | Variable | Value |
//! |---|---|
//! | `KUNLUN_BUILD_DATE` | UTC date of the build, `YYYYMMDD` (`common/build_boot.rs`) |
//! | `KUNLUN_APP_COMMIT` | short commit of the source (`git rev-parse --short=7 HEAD`), followed by `-dirty` when tracked files differ from it (`git status --porcelain --untracked-files=no`); `unknown` without git or outside a repository. A non-empty `KUNLUN_APP_COMMIT` in the build environment is used as it is, without asking git |
//! | `KUNLUN_APP_TARGET` | target triple the App is built for |
//!
//! It also writes `$OUT_DIR/update_keys.rs` with the constant `UPDATE_PUBLIC_KEYS`: the key lines
//! of the minisign public keys `update-keys/update.pub` (main) and `update-keys/update-backup.pub`
//! (backup), in that order, of those that exist. Without them the list is empty and the crate still
//! builds; a file that is not a minisign Ed25519 public key stops the build.
//!
//! For a Windows target it embeds `assets/icon.ico` as the executable's icon, with the version
//! information Explorer shows (`common/build_windows_resource.rs`); the window icon is embedded
//! separately by `main.rs` from `assets/icon.png`.
//!
//! The script runs again when HEAD, the branch it points to, the packed refs or the index change,
//! when anything under `src/` or `update-keys/` changes, and when `KUNLUN_APP_COMMIT` changes. In
//! between, the commit and its `-dirty` mark stay as they were, so a change only in another crate of
//! the workspace shows up at the next of these events.

#[path = "../../common/build_boot.rs"]
mod build_boot;
#[path = "../../common/build_windows_resource.rs"]
mod build_windows_resource;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Commit given by the builder; replaces the one read from git.
const COMMIT_VAR: &str = "KUNLUN_APP_COMMIT";

/// Directory of the update public keys, relative to the crate.
const KEY_DIR: &str = "update-keys";

/// Public key files in the order the App tries them: the main key, then the backup key.
const KEY_FILES: [&str; 2] = ["update.pub", "update-backup.pub"];

/// Length of the base64 key line of a minisign Ed25519 public key: the algorithm `Ed`, an 8-byte key
/// ID and the 32-byte key.
const KEY_LINE_LEN: usize = 56;

fn main() {
    build_boot::emit_build_date();
    let crate_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src");
    println!("cargo:rerun-if-env-changed={COMMIT_VAR}");

    let commit = match std::env::var(COMMIT_VAR) {
        Ok(v) if !v.trim().is_empty() => {
            let v = v.trim().to_string();
            assert!(
                v.chars().all(|c| c.is_ascii_graphic()),
                "{COMMIT_VAR}={v:?}: only printable ASCII without spaces is accepted"
            );
            v
        }
        _ => git_commit(&crate_dir),
    };
    println!("cargo:rustc-env=KUNLUN_APP_COMMIT={commit}");
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=KUNLUN_APP_TARGET={target}");

    write_update_keys(&crate_dir);
    build_windows_resource::embed(
        &crate_dir.join("assets").join("icon.ico"),
        &build_windows_resource::VersionText {
            product_name: "Kunlun Trading Terminal",
            file_description: "Kunlun Trading Terminal",
        },
    );
}

/// Standard output of `git -C <dir> <args>`; `None` when git is missing or fails.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git").arg("-C").arg(dir).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// `abc1234`, `abc1234-dirty`, or `unknown`; asks cargo to watch the files the answer depends on.
fn git_commit(dir: &Path) -> String {
    let hash = git(dir, &["rev-parse", "--short=7", "HEAD"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    if hash.is_empty() {
        return "unknown".to_string();
    }
    watch_git(dir);
    // --no-optional-locks: status must not rewrite the index, which would run this script again.
    let clean = git(
        dir,
        &["--no-optional-locks", "status", "--porcelain", "--untracked-files=no"],
    )
    .is_some_and(|s| s.trim().is_empty());
    if clean {
        hash
    } else {
        format!("{hash}-dirty")
    }
}

/// Watches HEAD, the index, the packed refs and the branch HEAD points to. A branch whose ref is
/// only in the packed refs is watched through its directory, where the next commit writes it.
fn watch_git(dir: &Path) {
    let branch = git(dir, &["symbolic-ref", "-q", "HEAD"])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let mut args = vec![
        "rev-parse",
        "--git-path",
        "HEAD",
        "--git-path",
        "index",
        "--git-path",
        "packed-refs",
    ];
    if let Some(b) = &branch {
        args.extend(["--git-path", b.as_str()]);
    }
    let Some(out) = git(dir, &args) else {
        return;
    };
    for (i, line) in out.lines().enumerate() {
        let path = dir.join(line.trim());
        if path.exists() {
            println!("cargo:rerun-if-changed={}", path.display());
        } else if i == 3 {
            if let Some(parent) = path.parent().filter(|p| p.is_dir()) {
                println!("cargo:rerun-if-changed={}", parent.display());
            }
        }
    }
}

/// Writes `$OUT_DIR/update_keys.rs` from the public key files that exist.
fn write_update_keys(crate_dir: &Path) {
    let dir = crate_dir.join(KEY_DIR);
    if dir.is_dir() {
        println!("cargo:rerun-if-changed={KEY_DIR}");
    }
    let mut keys = Vec::new();
    for name in KEY_FILES {
        let path = dir.join(name);
        match std::fs::read_to_string(&path) {
            Ok(text) => match key_line(&text) {
                Ok(key) => keys.push(key),
                Err(e) => panic!("{}: {e}", path.display()),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("{}: {e}", path.display()),
        }
    }
    if keys.len() == 2 && keys[0] == keys[1] {
        println!("cargo:warning={KEY_DIR}/update-backup.pub holds the same key as update.pub; the backup key must be a key of its own");
    }
    let mut code = String::from(
        "/// Base64 key lines of the minisign public keys that verify updates: the main key, then the\n\
         /// backup key. Empty when the key files were missing at build time.\n\
         pub const UPDATE_PUBLIC_KEYS: &[&str] = &[",
    );
    let quoted: Vec<String> = keys.iter().map(|k| format!("{k:?}")).collect();
    code.push_str(&quoted.join(", "));
    code.push_str("];\n");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR")).join("update_keys.rs");
    // Rewriting an unchanged file would make cargo rebuild the crate for nothing.
    if std::fs::read_to_string(&out).ok().as_deref() != Some(code.as_str()) {
        std::fs::write(&out, code).unwrap_or_else(|e| panic!("{}: {e}", out.display()));
    }
}

/// The key line of a minisign public key file: an `untrusted comment:` line followed by the base64
/// key line, nothing else.
fn key_line(text: &str) -> Result<String, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
    let comment = lines.next().ok_or("the file is empty")?;
    if !comment.starts_with("untrusted comment:") {
        return Err("the first line is not an `untrusted comment:` line; expected a minisign public key".to_string());
    }
    let key = lines.next().ok_or("there is no key line after the comment")?;
    if lines.next().is_some() {
        return Err("more than two lines; a minisign public key has a comment line and a key line".to_string());
    }
    let base64 = key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
    if key.len() != KEY_LINE_LEN || !key.starts_with("RW") || !base64 {
        return Err(format!(
            "the key line is not the {KEY_LINE_LEN} base64 characters of a minisign Ed25519 public key"
        ));
    }
    Ok(key.to_string())
}
