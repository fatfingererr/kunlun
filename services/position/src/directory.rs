//! The `funding` view of kunlun-system's directory (K26, `[directory] enabled`): the published
//! allocations and recalls that position has not answered yet.
//!
//! Every publication is checked (the consumer runtime validates manifest, digest and entries),
//! its transfers are applied by the engine ([`crate::engine::transfer`]), and the push is
//! acknowledged `applied` with the answer about every transfer it carries (`txn_results`).
//! A transfer is decided once: carried again by a later publication, or by the last-applied file
//! read at start, it gets its first answer again. kunlun-system keeps a transfer in the view until
//! it has written position's answer.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::directory::consumer::{self, ApplyView, ConsumerSettings, ViewConsumer};
use kunlun_common::directory::{DirectoryPush, DirectoryView, TxnResult, ViewData};
use kunlun_common::system_redundant_client::SystemClient;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::PositionConfig;
use crate::engine::actor::EngineHandle;

/// Service name in the subscription and the acknowledgments.
pub const SERVICE: &str = "kunlun-position";
/// Role label of the K26 connection.
pub const ROLE: &str = "position";

/// Applies `funding` views through the engine.
#[derive(Clone)]
pub struct FundingView {
    engine: EngineHandle,
}

impl FundingView {
    /// Applies through `engine`.
    pub fn new(engine: EngineHandle) -> Self {
        Self { engine }
    }
}

impl ApplyView for FundingView {
    fn apply(&self, push: &DirectoryPush) -> Result<Vec<TxnResult>, String> {
        let ViewData::Funding(transfers) = &push.data else {
            return Err(format!("view {} is not funding", push.manifest.view.as_str()));
        };
        let n = transfers.len();
        // The consumer runtime calls this on a thread that may block.
        let results = self.engine.apply_funding_blocking(push.clone())?;
        info!(
            "position.directory: applied gen={} transfers={n} answered={}",
            push.manifest.generation,
            results.len()
        );
        Ok(results)
    }
}

/// Restores the last-applied publication through the engine and keeps the subscription at
/// kunlun-system.
pub fn start(cfg: &PositionConfig, engine: EngineHandle) -> JoinHandle<()> {
    let d = &cfg.directory;
    let settings = ConsumerSettings {
        service: SERVICE.into(),
        view: DirectoryView::Funding,
        last_applied: cfg.directory_last_applied(),
        request_timeout: Duration::from_millis(d.request_timeout_ms.max(100)),
        retry_interval: Duration::from_millis(d.retry_interval_ms.max(50)),
    };
    let view: Arc<ViewConsumer> = ViewConsumer::new(settings, Arc::new(FundingView::new(engine)));
    let addr = d.system_addr.clone();
    let rc = cfg.redundant_channel.resolve("system");
    tokio::spawn(async move {
        let v = view.clone();
        match tokio::task::spawn_blocking(move || v.restore()).await {
            Ok(Some(g)) => info!("position.directory: restored gen={g}"),
            Ok(None) => {}
            Err(e) => warn!("position.directory: restore.failed err=\"{e}\""),
        }
        let client = SystemClient::spawn(addr, ROLE, rc);
        let _ = consumer::spawn(client, view).await;
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_view_is_off_by_default_and_kept_in_the_data_directory() {
        let cfg = PositionConfig::default();
        assert!(!cfg.directory.enabled);
        assert!(cfg.directory_last_applied().ends_with("directory-funding.json"));
    }
}
