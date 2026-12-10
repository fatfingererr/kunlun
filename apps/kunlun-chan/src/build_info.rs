//! What this executable is, fixed at compile time (`build.rs`).

/// Version of the workspace.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// Short commit of the source, `unknown` without git.
pub const COMMIT: &str = env!("KUNLUN_CHAN_COMMIT");
/// UTC date of the build, `YYYYMMDD`.
pub const BUILD_DATE: &str = env!("KUNLUN_BUILD_DATE");
/// Target triple the executable is built for.
pub const TARGET: &str = env!("KUNLUN_CHAN_TARGET");
