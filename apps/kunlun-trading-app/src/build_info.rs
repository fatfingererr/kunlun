//! What this executable is: its version, the commit and the date it was built from, and the target
//! it was built for, all fixed at compile time (`build.rs`). Versions are compared by [`VERSION`]
//! only; the commit and the date are for people reading the About window or the log.

/// Version of the App, `X.Y.Z` (`[workspace.package] version` of the root `Cargo.toml`).
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Short commit of the source, followed by `-dirty` when the source had changes, or `unknown`.
pub const COMMIT: &str = env!("KUNLUN_APP_COMMIT");

/// UTC build date, `YYYYMMDD`.
pub const BUILD_DATE: &str = env!("KUNLUN_BUILD_DATE");

/// Target triple, such as `x86_64-pc-windows-msvc`.
pub const TARGET: &str = env!("KUNLUN_APP_TARGET");

/// `YYYYMMDD` written as `YYYY-MM-DD`; any other text as it is.
pub fn iso_date(yyyymmdd: &str) -> String {
    if yyyymmdd.len() == 8 && yyyymmdd.bytes().all(|b| b.is_ascii_digit()) {
        format!("{}-{}-{}", &yyyymmdd[..4], &yyyymmdd[4..6], &yyyymmdd[6..])
    } else {
        yyyymmdd.to_string()
    }
}

/// `template` with `{version}`, `{commit}`, `{date}` and `{target}` replaced by the given values.
fn fill(template: &str, version: &str, commit: &str, date: &str, target: &str) -> String {
    template
        .replace("{version}", version)
        .replace("{commit}", commit)
        .replace("{date}", date)
        .replace("{target}", target)
}

/// A line of the About window, `template` (the `about_version` or `about_build` text) filled with
/// this executable's version, commit, build date and target.
pub fn about_line(template: &str) -> String {
    fill(template, VERSION, COMMIT, &iso_date(BUILD_DATE), TARGET)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::{EN, ZH_CN};

    #[test]
    fn the_about_lines_name_version_then_commit_date_and_target() {
        let (v, c, d, tg) = ("0.0.1", "cc1f5bc", "2026-11-05", "x86_64-pc-windows-msvc");
        assert_eq!(fill(EN.about_version, v, c, d, tg), "Version: v0.0.1");
        assert_eq!(fill(ZH_CN.about_version, v, c, d, tg), "版本：v0.0.1");
        assert_eq!(
            fill(EN.about_build, v, c, d, tg),
            "cc1f5bc, 2026-11-05, x86_64-pc-windows-msvc"
        );
        assert_eq!(
            fill(ZH_CN.about_build, v, c, d, tg),
            "cc1f5bc，2026-11-05，x86_64-pc-windows-msvc"
        );
        assert_eq!(iso_date("20261105"), "2026-11-05");
        assert_eq!(iso_date("2026115"), "2026115");
        assert_eq!(iso_date("2026-11-05"), "2026-11-05");
    }

    #[test]
    fn the_build_information_is_well_formed() {
        let parts: Vec<&str> = VERSION.split('.').collect();
        assert_eq!(parts.len(), 3, "{VERSION} is X.Y.Z");
        for p in parts {
            assert!(
                !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()),
                "{VERSION} is X.Y.Z"
            );
            assert!(p == "0" || !p.starts_with('0'), "{VERSION} has no leading zeros");
        }
        // A commit from git is 7 or more hex digits with an optional -dirty, `unknown` without git;
        // one given by the builder is any printable ASCII without spaces.
        assert!(
            !COMMIT.is_empty() && COMMIT.chars().all(|c| c.is_ascii_graphic()),
            "{COMMIT:?}"
        );
        assert!(
            BUILD_DATE.len() == 8 && BUILD_DATE.bytes().all(|b| b.is_ascii_digit()),
            "{BUILD_DATE:?}"
        );
        assert!(TARGET.split('-').count() >= 3, "{TARGET:?} is a target triple");
        assert_eq!(about_line(EN.about_version), format!("Version: v{VERSION}"));
        let line = about_line(EN.about_build);
        assert!(line.starts_with(&format!("{COMMIT}, ")), "{line}");
        assert!(line.ends_with(&format!(", {TARGET}")) && !line.contains('{'), "{line}");
    }
}
