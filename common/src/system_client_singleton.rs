//! Process-wide [`SystemClient`] singleton.
//!
//! Each service calls [`init`] once at startup. Subsequent callers obtain the same `Arc`
//! through [`get`], avoiding duplicate persistent connections. Channel settings come from
//! `[redundant_channel.overrides.system]`, or the defaults if no override is configured.

use std::sync::Arc;
use std::sync::OnceLock;

use crate::redundant_channel_config;
use crate::system_redundant_client::SystemClient;

static CLIENT: OnceLock<Arc<SystemClient>> = OnceLock::new();

/// Initializes the singleton; subsequent calls return the existing client without reconnecting.
pub fn init(addr: impl Into<String>, role: impl Into<String>) -> Arc<SystemClient> {
    if let Some(c) = CLIENT.get() {
        return c.clone();
    }
    let resolved = redundant_channel_config::global_or_default().resolve("system");
    let c = SystemClient::spawn(addr, role, resolved);
    let _ = CLIENT.set(c.clone());
    CLIENT.get().cloned().unwrap_or(c)
}

/// Returns the initialized client, or `None` if initialization has not occurred.
pub fn get() -> Option<Arc<SystemClient>> {
    CLIENT.get().cloned()
}

/// Returns the initialized client, panicking if initialization has not occurred.
/// Call only when service startup order guarantees initialization.
pub fn get_or_panic() -> Arc<SystemClient> {
    CLIENT
        .get()
        .cloned()
        .expect("SystemClient is not initialized; call init() at service startup")
}
