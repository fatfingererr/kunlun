//! Staged startup and shutdown for the order service.
//!
//! | Phase | Module | Purpose |
//! |---|---|---|
//! | 1 | [`loaded_config`] | CLI, configuration, logging, and channel settings (executable only) |
//! | 2 | [`shared_stores`] | Open today's journal, replay it, and rebuild the order index |
//! | 3 | [`background_services`] | Engines after replay, routing, resends, K6a, report pipeline, heartbeat, and intake |
//!
//! Shutdown order: stop intake listener and connections; drain engines and report pipeline within
//! `[shutdown] drain_ms`; flush journal; wait up to `[report] shutdown_flush_ms` for reply to
//! acknowledge K6a reports; stop background tasks; flush once more.

pub mod background_services;
pub mod loaded_config;
pub mod shared_stores;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use kunlun_sim_core::{system_clock, Clock};
use tracing::{info, warn};

use crate::config::OrderConfig;
use crate::journal::Journal;
use crate::order_index::OrderIndex;
use crate::report::channel::ReplyLink;

pub use background_services::{launch_background_services, BackgroundServices};
pub use loaded_config::{load_config_and_init_logging, Args, LoadedConfig};
pub use shared_stores::{build_shared_stores, SharedStores};

/// Running order service.
pub struct OrderApp {
    config: OrderConfig,
    journal: Arc<Journal>,
    index: Arc<OrderIndex>,
    services: BackgroundServices,
}

impl OrderApp {
    /// Start with the system clock.
    pub async fn start(config: OrderConfig) -> Result<Self> {
        Self::start_with_clock(config, system_clock()).await
    }

    /// Start with an injected time source for tests.
    pub async fn start_with_clock(config: OrderConfig, clock: Clock) -> Result<Self> {
        let stores = build_shared_stores(&config, clock.clone())?;
        let services = launch_background_services(&config, &stores, clock).await?;
        info!(
            "order.main: order.boot.ready intake={} reply=\"{}\" resend.n={}",
            services.intake_addr, config.report.reply_addr, services.resent_on_boot
        );
        Ok(Self {
            config,
            journal: stores.journal,
            index: stores.index,
            services,
        })
    }

    /// Intake's actual listen address.
    pub fn intake_addr(&self) -> SocketAddr {
        self.services.intake_addr
    }

    /// Order index.
    pub fn order_index(&self) -> &Arc<OrderIndex> {
        &self.index
    }

    /// Journal.
    pub fn journal(&self) -> &Arc<Journal> {
        &self.journal
    }

    /// K6a channel.
    pub fn reply_link(&self) -> &ReplyLink {
        &self.services.reply_link
    }

    /// Number of reports queued for resend at startup.
    pub fn resent_on_boot(&self) -> usize {
        self.services.resent_on_boot
    }

    /// Wait for a shutdown signal, then shut down.
    pub async fn run(self) -> Result<()> {
        kunlun_common::graceful_shutdown::wait_for_shutdown_signal().await;
        info!("order.main: order.boot.stop.signal.recv");
        self.shutdown().await
    }

    /// Shut down in order.
    pub async fn shutdown(self) -> Result<()> {
        let Self {
            config,
            journal,
            services,
            ..
        } = self;
        let BackgroundServices {
            reply_link,
            outbox,
            shutdown_tx,
            tasks,
            ..
        } = services;
        info!("order.main: shutdown.begin");
        let _ = shutdown_tx.send(true);
        tokio::time::sleep(config.shutdown.drain()).await;
        if let Err(e) = journal.commit().await {
            warn!("order.main: shutdown.journal.commit.failed err=\"{e}\"");
        }
        let drained = reply_link
            .wait_drained(Duration::from_millis(config.report.shutdown_flush_ms))
            .await;
        // Let the sender record the final acknowledgment watermark in the journal.
        tokio::time::sleep(Duration::from_millis(30)).await;
        if drained {
            info!("order.main: shutdown.reports.drained");
        } else {
            warn!(
                "order.main: shutdown.reports.pending outstanding={} rsn=\"will be resent with 43=Y on next start\"",
                outbox.outstanding()
            );
        }
        reply_link.abort();
        for (name, handle) in tasks {
            handle.abort();
            let _ = handle.await;
            tracing::debug!("order.main: shutdown.task.stopped name={name}");
        }
        drop(reply_link);
        if let Err(e) = journal.commit().await {
            warn!("order.main: shutdown.journal.commit.failed err=\"{e}\"");
        }
        info!("order.main: shutdown.complete");
        Ok(())
    }
}
