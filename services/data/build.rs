//! At compile time, writes the build date (UTC) into `KUNLUN_BUILD_DATE` for the startup log.
//!
//! The script prints no `rerun-if-changed` lines, so cargo re-runs it, and recompiles the crate,
//! whenever any file in the package changes. That includes `migrations/`, which
//! `sqlx::migrate!` embeds into the binary.

#[path = "../../common/build_boot.rs"]
mod build_boot;

fn main() {
    build_boot::emit_build_date();
}
