//! Select the dispatch service for a client relay.
//!
//! Gateway does not parse login content. It selects dispatch by client address. There is currently
//! one dispatch, so [`SingleDispatch`] always returns the configured address. Other routing
//! strategies can be added when dispatch is scaled horizontally.

use std::net::SocketAddr;

/// Dispatch router.
pub trait DispatchRouter: Send + Sync {
    /// Return the dispatch relay address, or `None` if none is available.
    fn select(&self, client: SocketAddr) -> Option<String>;
}

/// Single dispatch destination.
#[derive(Debug, Clone)]
pub struct SingleDispatch {
    addr: String,
}

impl SingleDispatch {
    /// Create with a fixed address.
    pub fn new(addr: impl Into<String>) -> Self {
        Self { addr: addr.into() }
    }
}

impl DispatchRouter for SingleDispatch {
    fn select(&self, _client: SocketAddr) -> Option<String> {
        Some(self.addr.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_dispatch_always_same() {
        let r = SingleDispatch::new("127.0.0.1:8080");
        assert_eq!(
            r.select("127.0.0.1:1".parse().unwrap()).as_deref(),
            Some("127.0.0.1:8080")
        );
        assert_eq!(r.select("[::1]:2".parse().unwrap()).as_deref(), Some("127.0.0.1:8080"));
    }
}
