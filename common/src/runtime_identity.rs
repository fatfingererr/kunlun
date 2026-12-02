//! Returns a process runtime identity string (from `/proc/self/status` on Linux; "n/a" elsewhere).
//!
//! The startup diagnostic log records effective UID, GID, and capabilities so deployments
//! can quickly identify the process privilege state across environments.
//!
//! ## Design notes
//!
//! - **Plain-text read only**: reads `/proc/self/status` without unsafe code or syscalls.
//! - **Platform gate**: reads actual values on Linux; returns a fixed string elsewhere.
//! - **Pure parser**: `parse_proc_status_line` can be tested independently.

/// Relevant field types in `/proc/self/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusField {
    Uid,
    Gid,
    CapEff,
}

/// Returns a summary of the effective UID, GID, and capabilities.
///
/// On Linux, returns `Uid={uid} Gid={gid} CapEff={cap}`, or an error description
/// if the file cannot be read. Other platforms return `n/a (non-linux)`.
pub fn current_runtime_identity() -> String {
    #[cfg(target_os = "linux")]
    {
        match std::fs::read_to_string("/proc/self/status") {
            Ok(content) => format_identity_summary(&content),
            Err(e) => format!("failed to read /proc/self/status: {}", e),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        "n/a (non-linux)".to_string()
    }
}

/// Scans the full `/proc/self/status` content and builds an identity summary.
///
/// Pure function; substitutes `"?"` for missing fields to keep the output format stable.
pub fn format_identity_summary(content: &str) -> String {
    let mut uid = "?".to_string();
    let mut gid = "?".to_string();
    let mut cap_eff = "?".to_string();
    for line in content.lines() {
        if let Some((field, value)) = parse_proc_status_line(line) {
            match field {
                StatusField::Uid => {
                    uid = value;
                }
                StatusField::Gid => {
                    gid = value;
                }
                StatusField::CapEff => {
                    cap_eff = value;
                }
            }
        }
    }
    format!("Uid={} Gid={} CapEff={}", uid, gid, cap_eff)
}

/// Pure function that parses one `/proc/self/status` line.
///
/// Returns the value for the matching `StatusField`. Space-separated numbers after
/// `Uid:` or `Gid:` become comma-separated; the trimmed hexadecimal string after
/// `CapEff:` is retained as-is.
pub fn parse_proc_status_line(line: &str) -> Option<(StatusField, String)> {
    if let Some(rest) = line.strip_prefix("Uid:") {
        let joined = rest.split_whitespace().collect::<Vec<_>>().join(",");
        return Some((StatusField::Uid, joined));
    }
    if let Some(rest) = line.strip_prefix("Gid:") {
        let joined = rest.split_whitespace().collect::<Vec<_>>().join(",");
        return Some((StatusField::Gid, joined));
    }
    if let Some(rest) = line.strip_prefix("CapEff:") {
        return Some((StatusField::CapEff, rest.trim().to_string()));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_uid_line_joins_multiple_values_with_comma() {
        let (field, value) = parse_proc_status_line("Uid:\t1000\t1000\t1000\t1000").unwrap();
        assert_eq!(field, StatusField::Uid);
        assert_eq!(value, "1000,1000,1000,1000");
    }

    #[test]
    fn parse_gid_line_joins_multiple_values_with_comma() {
        let (field, value) = parse_proc_status_line("Gid:\t1000\t1000\t1000\t1000").unwrap();
        assert_eq!(field, StatusField::Gid);
        assert_eq!(value, "1000,1000,1000,1000");
    }

    #[test]
    fn parse_capeff_line_trims_to_hex_string() {
        let (field, value) = parse_proc_status_line("CapEff:\t0000000000000000").unwrap();
        assert_eq!(field, StatusField::CapEff);
        assert_eq!(value, "0000000000000000");
    }

    #[test]
    fn parse_non_matching_line_returns_none() {
        assert!(parse_proc_status_line("Name:\tkunlun-system").is_none());
        assert!(parse_proc_status_line("").is_none());
        assert!(parse_proc_status_line("Random text").is_none());
    }

    #[test]
    fn format_identity_summary_fills_missing_fields_with_question_mark() {
        let content = "Uid:\t1000\t1000\t1000\t1000\n";
        let out = format_identity_summary(content);
        assert!(out.starts_with("Uid=1000"));
        assert!(out.contains("Gid=?"));
        assert!(out.contains("CapEff=?"));
    }

    #[test]
    fn format_identity_summary_with_all_fields() {
        let content = "\
Name:\tkunlun-system
Uid:\t1000\t1000\t1000\t1000
Gid:\t100\t100\t100\t100
CapEff:\t0000003fffffffff
";
        let out = format_identity_summary(content);
        assert_eq!(
            out,
            "Uid=1000,1000,1000,1000 Gid=100,100,100,100 CapEff=0000003fffffffff"
        );
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn current_runtime_identity_on_non_linux_returns_na() {
        assert_eq!(current_runtime_identity(), "n/a (non-linux)");
    }
}
