//! Build information of kunlun-chan, read with `env!`: `KUNLUN_BUILD_DATE` (common/build_boot.rs),
//! `KUNLUN_CHAN_COMMIT` (short commit from git, `unknown` without it) and `KUNLUN_CHAN_TARGET`.
//! On a Windows target it embeds this crate's `assets/icon.ico` with the version information.

#[path = "../../common/build_boot.rs"]
mod build_boot;
#[path = "../../common/build_windows_resource.rs"]
mod build_windows_resource;

use std::path::PathBuf;
use std::process::Command;

/// Commit given by the builder; replaces the one read from git.
const COMMIT_VAR: &str = "KUNLUN_CHAN_COMMIT";

fn main() {
    build_boot::emit_build_date();
    let crate_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo sets CARGO_MANIFEST_DIR"));
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed={COMMIT_VAR}");
    let commit = std::env::var(COMMIT_VAR)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty() && v.chars().all(|c| c.is_ascii_graphic()))
        .or_else(|| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&crate_dir)
                .args(["rev-parse", "--short=7", "HEAD"])
                .output()
                .ok()?;
            out.status
                .success()
                .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
                .filter(|v| !v.is_empty())
        })
        .unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env={COMMIT_VAR}={commit}");
    let target = std::env::var("TARGET").unwrap_or_else(|_| "unknown".to_string());
    println!("cargo:rustc-env=KUNLUN_CHAN_TARGET={target}");
    build_windows_resource::embed(
        &crate_dir.join("assets").join("icon.ico"),
        &build_windows_resource::VersionText {
            product_name: "Kunlun-chan",
            file_description: "Kunlun-chan",
        },
    );
}
