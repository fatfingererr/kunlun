//! The link to kunlun-data: K28 (`[0x18][JSON]` write sets, `open`, `status`) and K12
//! (`[0x11][JSON]` `system_*` queries) on one RedundantChannel, label `system_store`, one slot,
//! cumulative acknowledgments, answered with `commit_with_reply`.
//!
//! A failed request is sorted by what it means for a write:
//!
//! | [`LinkError`] | Meaning |
//! |---|---|
//! | `Down` | the request was not sent (no connection, or the channel refused it before dispatch); nothing happened |
//! | `Refused` | kunlun-data answered with an error status (peer not allowed, store disabled); nothing happened |
//! | `Lost` | the request went out and no answer came in time, or the connection dropped while waiting: a write may or may not be committed |
//! | `Garbled` | an answer came but cannot be read |

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use kunlun_common::data_query::DataQuery;
use kunlun_common::redundant_channel::{run_reconnect_loop, RedundantChannel};
use kunlun_common::system_store::{OpenReply, OpenRequest, StatusReply, StoreRequest, WriteReply, WriteSet};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::{ChannelId, SHARD_ID_NONE};
use serde::de::DeserializeOwned;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::info;

use crate::config::SystemConfig;

/// Why a request to kunlun-data failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LinkError {
    /// Not sent.
    #[error("kunlun-data is not reachable: {0}")]
    Down(String),
    /// Refused by kunlun-data before it did anything.
    #[error("kunlun-data refused the request: {0}")]
    Refused(String),
    /// Sent without an answer: the outcome is unknown.
    #[error("no answer from kunlun-data: {0}")]
    Lost(String),
    /// The answer cannot be read.
    #[error("unreadable answer from kunlun-data: {0}")]
    Garbled(String),
}

impl LinkError {
    /// Sorts an error of `send_request`. Only a timeout or a connection lost while waiting
    /// leave the request possibly delivered; every other error happens before the frame is
    /// dispatched (the channel drops it from its outbox).
    pub fn classify(e: &anyhow::Error) -> Self {
        let text = e.to_string();
        if text.contains("server ERR") {
            LinkError::Refused(text)
        } else if text.contains("timeout after") || text.contains("oneshot dropped") {
            LinkError::Lost(text)
        } else {
            LinkError::Down(text)
        }
    }
}

/// K28 and K12 to kunlun-data.
pub struct DataLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    timeout: Duration,
    next_query: AtomicU64,
    addr: String,
}

impl std::fmt::Debug for DataLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataLink")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

impl DataLink {
    /// Opens the channel to `[store] data_addr`; its reconnect loop runs until [`DataLink::stop`].
    /// Must run inside a Tokio runtime.
    pub fn start(cfg: &SystemConfig) -> Arc<Self> {
        let runtime = cfg.store_channel().to_runtime(crate::ROLE, SHARD_ID_NONE);
        let addr = cfg.store.data_addr.clone();
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(addr.clone())),
            runtime,
            None,
            None,
        );
        let task = tokio::spawn(run_reconnect_loop(channel.clone(), 0));
        info!(
            "system.store: link.start addr=\"{addr}\" timeout.ms={}",
            cfg.store.request_timeout_ms
        );
        Arc::new(Self {
            channel,
            tasks: std::sync::Mutex::new(vec![task]),
            timeout: cfg.store.request_timeout(),
            next_query: AtomicU64::new(1),
            addr,
        })
    }

    /// kunlun-data's address.
    pub fn addr(&self) -> &str {
        &self.addr
    }

    /// Whether the connection is up.
    pub async fn is_up(&self) -> bool {
        self.channel.any_slot_up().await
    }

    /// Counter of connections made; it changes on every reconnect.
    pub fn link_ups(&self) -> watch::Receiver<u64> {
        self.channel.subscribe_link_up()
    }

    /// Current value of the connection counter.
    pub fn link_up_count(&self) -> u64 {
        self.channel.link_up_count()
    }

    /// The answer timeout.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Sends `payload` and waits for the answer.
    pub async fn request(&self, payload: Vec<u8>) -> Result<Bytes, LinkError> {
        if !self.is_up().await {
            return Err(LinkError::Down("no connection".into()));
        }
        self.channel
            .send_request(Bytes::from(payload), self.timeout)
            .await
            .map_err(|e| LinkError::classify(&e))
    }

    async fn store_request(&self, req: &StoreRequest) -> Result<Bytes, LinkError> {
        let payload = req
            .encode()
            .map_err(|e| LinkError::Down(format!("cannot encode the request: {e}")))?;
        self.request(payload).await
    }

    /// K28 `open`.
    pub async fn open(&self, boot_id: &str) -> Result<OpenReply, LinkError> {
        let req = StoreRequest::Open(OpenRequest {
            boot_id: boot_id.to_string(),
            schema_version: kunlun_system_schema::SCHEMA_VERSION,
        });
        let bytes = self.store_request(&req).await?;
        OpenReply::decode(&bytes).map_err(|e| LinkError::Garbled(e.to_string()))
    }

    /// K28 `write`.
    pub async fn write(&self, ws: &WriteSet) -> Result<WriteReply, LinkError> {
        let bytes = self.store_request(&StoreRequest::Write(ws.clone())).await?;
        WriteReply::decode(&bytes).map_err(|e| LinkError::Garbled(e.to_string()))
    }

    /// K28 `status`.
    pub async fn status(&self) -> Result<StatusReply, LinkError> {
        let bytes = self.store_request(&StoreRequest::Status).await?;
        StatusReply::decode(&bytes).map_err(|e| LinkError::Garbled(e.to_string()))
    }

    /// A number for the `request_id` of a K12 query.
    pub fn query_id(&self) -> u64 {
        self.next_query.fetch_add(1, Ordering::Relaxed)
    }

    /// One K12 `system_*` query and its answer.
    pub async fn query<T: DeserializeOwned>(&self, q: &DataQuery) -> Result<T, LinkError> {
        let payload = q
            .encode()
            .map_err(|e| LinkError::Down(format!("cannot encode the query: {e}")))?;
        let bytes = self.request(payload).await?;
        serde_json::from_slice(&bytes).map_err(|e| LinkError::Garbled(format!("{} answer: {e}", q.kind_name())))
    }

    /// Stops the reconnect loop.
    pub fn stop(&self) {
        for t in self.tasks.lock().unwrap_or_else(|p| p.into_inner()).drain(..) {
            t.abort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_sorted_by_whether_the_request_went_out() {
        let c = |s: &str| LinkError::classify(&anyhow::anyhow!("{s}"));
        assert!(matches!(c("send_request seq=4 timeout after 5s"), LinkError::Lost(_)));
        assert!(matches!(
            c("send_request seq=4 oneshot dropped (peer disconnect?)"),
            LinkError::Lost(_)
        ));
        assert!(matches!(
            c("send_request seq=4 server ERR: peer not allowed"),
            LinkError::Refused(_)
        ));
        assert!(matches!(
            c("[system_store] send_request: no slot available"),
            LinkError::Down(_)
        ));
        assert!(matches!(c("failover: all standby down"), LinkError::Down(_)));
    }
}
