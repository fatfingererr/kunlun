//! `UdsTransport` — the Unix Domain Socket transport implementation for `RedundantChannel`.
//!
//! An optional transport between services on the same machine (e.g. dispatch <-> account,
//! reply -> dispatch); loopback TCP is used by default.
//!
//! Provides connect timeout and `peer_label`; UDS has no nodelay concept — the kernel
//! already optimizes same-machine communication.

use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use async_trait::async_trait;
use tokio::net::UnixStream;

use crate::redundant_channel::Transport;

/// Same-machine UDS transport.
pub struct UdsTransport {
    socket_path: String,
    connect_timeout: Duration,
}

impl UdsTransport {
    pub fn new(socket_path: impl Into<String>) -> Self {
        Self {
            socket_path: socket_path.into(),
            connect_timeout: Duration::from_secs(2),
        }
    }

    pub fn with_connect_timeout(mut self, dur: Duration) -> Self {
        self.connect_timeout = dur;
        self
    }
}

#[async_trait]
impl Transport for UdsTransport {
    type Stream = UnixStream;

    async fn connect(&self) -> Result<Self::Stream> {
        let fut = UnixStream::connect(&self.socket_path);
        let stream = tokio::time::timeout(self.connect_timeout, fut)
            .await
            .map_err(|_| {
                anyhow!(
                    "uds connect timeout after {:?} (path={})",
                    self.connect_timeout,
                    self.socket_path
                )
            })?
            .with_context(|| format!("uds connect failed: path={}", self.socket_path))?;
        Ok(stream)
    }

    fn peer_label(&self) -> &str {
        &self.socket_path
    }
}
