//! Connection defense configuration (TOML).
//!
//! ```toml
//! [blacklist]
//! static_ips = "127.0.0.2,127.0.0.3"          # comma-separated; "" means none
//! max_entries = 1000000
//! cleanup_interval_secs = 60
//!
//! [blacklist.thresholds]
//! tier1_count = 5
//! tier1_ttl_secs = 300
//! tier2_count = 20
//! tier2_ttl_secs = 3600
//! tier3_count = 100
//! tier3_ttl_secs = 86400
//! window_secs = 60
//!
//! [connection_guard]
//! enabled = true
//! global_max_connections = 1024
//! per_ip_max_concurrent = 16
//! per_ip_rate_window_ms = 1000
//! per_ip_rate_max_new = 20
//! handshake_timeout_secs = 10
//! trusted_ips = "127.0.0.1"
//! ```
//!
//! Can be a standalone file, or embedded in a service config file (e.g. gateway's `[guard]`).

use crate::ip_defense::blacklist::BlacklistConfig;
use crate::ip_defense::connection_guard::ConnectionGuardConfig;
use anyhow::{Context, Result};
use serde::Deserialize;
use std::path::Path;

/// Overall defense module configuration.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct DefenseConfig {
    /// Blacklist
    #[serde(default)]
    pub blacklist: BlacklistConfig,
    /// Connection guard
    #[serde(default)]
    pub connection_guard: ConnectionGuardConfig,
}

impl DefenseConfig {
    /// Load from a TOML file; if the file does not exist, return defaults and log a warn.
    pub fn load_from_file<P: AsRef<Path>>(path: P) -> Result<Self> {
        let p = path.as_ref();
        if !p.exists() {
            tracing::warn!(
                "common.cfg: defense.cfg.fallback path={} note=use_defaults",
                p.display()
            );
            return Ok(Self::default());
        }
        let content =
            crate::config::read_config_file(p).with_context(|| format!("read defense config: {}", p.display()))?;
        let cfg: Self = toml::from_str(&content).with_context(|| format!("parse defense config: {}", p.display()))?;
        tracing::info!("common.cfg: defense.cfg.loaded path={}", p.display());
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_provide_safe_values() {
        let cfg = DefenseConfig::default();
        assert_eq!(cfg.blacklist.max_entries, 1_000_000);
        assert!(!cfg.connection_guard.enabled);
    }

    #[test]
    fn parses_full_toml_with_thresholds() {
        let toml_src = r#"
[blacklist]
static_ips = "203.0.113.10"
max_entries = 500000
cleanup_interval_secs = 30

[blacklist.thresholds]
tier1_count = 3
tier1_ttl_secs = 60
tier2_count = 10
tier2_ttl_secs = 600
tier3_count = 30
tier3_ttl_secs = 86400
window_secs = 30

[connection_guard]
enabled = true
global_max_connections = 1024
per_ip_max_concurrent = 30
per_ip_rate_window_ms = 500
per_ip_rate_max_new = 5
handshake_timeout_secs = 8
trusted_ips = "127.0.0.1"
"#;
        let cfg: DefenseConfig = toml::from_str(toml_src).expect("full parse");
        assert_eq!(cfg.blacklist.static_ips.len(), 1);
        assert_eq!(cfg.blacklist.thresholds.tier1_count, 3);
        assert_eq!(cfg.blacklist.thresholds.tier3_ttl_secs, 86400);
        assert!(cfg.connection_guard.enabled);
        assert_eq!(cfg.connection_guard.global_max_connections, 1024);
        assert_eq!(cfg.connection_guard.per_ip_max_concurrent, 30);
        assert_eq!(cfg.connection_guard.trusted_ips.len(), 1);
    }

    #[test]
    fn load_from_missing_file_falls_back() {
        let cfg = DefenseConfig::load_from_file("./this/path/should/not/exist.toml").expect("fallback ok");
        assert_eq!(cfg.blacklist.max_entries, 1_000_000);
    }
}
