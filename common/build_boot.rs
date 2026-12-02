//! Build-date generator shared by every service's `build.rs`.
//!
//! A service's `build.rs` includes this file with `#[path = "../../common/build_boot.rs"] mod build_boot;`
//! and calls [`emit_build_date`], which writes the current UTC date into the `KUNLUN_BUILD_DATE`
//! environment variable at compile time; the service embeds it via `env!("KUNLUN_BUILD_DATE")` in
//! the `build.at=` field of the startup log.
//!
//! ```ignore
//! // services/<name>/build.rs
//! #[path = "../../common/build_boot.rs"]
//! mod build_boot;
//!
//! fn main() {
//!     build_boot::emit_build_date();
//! }
//! ```
//!
//! Design trade-offs:
//! - std only, no build dependencies: converts Unix epoch days to year/month/day with the
//!   civil-from-days algorithm.
//! - Always UTC, consistent with the default log timezone, so the result does not depend on the
//!   build machine's timezone.
//! - The semantics are "the date this crate was last recompiled": the build script only refreshes
//!   when cargo decides it must re-run; clean or release builds recompile everything, so the date
//!   on deployed artifacts is accurate.

use std::time::{SystemTime, UNIX_EPOCH};

/// Emits the build date to rustc as `KUNLUN_BUILD_DATE=YYYYMMDD` (UTC).
pub fn emit_build_date() {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = (secs / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    println!("cargo:rustc-env=KUNLUN_BUILD_DATE={y:04}{m:02}{d:02}");
}

/// civil-from-days: Unix epoch days -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = (if z >= 0 { z } else { z - 146_096 }) / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32; // [1, 12]
    (y + (if m <= 2 { 1 } else { 0 }), m, d)
}
