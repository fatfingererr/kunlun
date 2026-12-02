//! K8 heartbeats from system to order.
//!
//! - Use a separate TCP connection to `[order_heartbeat] addr`, independent of the order channel.
//! - Send `Start` on connect, then `Alive` every `interval_ms`, using the six-byte
//!   `heartbeat_protocol` format `[u32 len=2][ver=6][status]`.
//! - Another task reads responses in the same format. `Stop` halts all markets by pushing
//!   `stop_sending` for `all`. `Alive` or `Start` clears an order-triggered halt when
//!   `resume_on_alive = true`.
//! - Reconnect at a fixed interval after failure or disconnect without affecting other system
//!   functions. Disconnecting does not change the halt state.

use std::sync::Arc;
use std::time::Duration;

use kunlun_common::heartbeat_protocol::{build_heartbeat_frame, parse_heartbeat_body, HeartbeatStatus};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::tcp::OwnedReadHalf;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use crate::config::OrderHeartbeatConfig;
use crate::control::ControlPlane;

/// Maximum peer packet body size; exceeding it is a protocol error and disconnects.
const MAX_BODY_LEN: usize = 64 * 1024;

/// Start the heartbeat task, ending when `stop` becomes `true`.
pub fn spawn(cfg: OrderHeartbeatConfig, control: Arc<ControlPlane>, stop: watch::Receiver<bool>) -> JoinHandle<()> {
    tokio::spawn(run(cfg, control, stop))
}

async fn wait_stop(stop: &mut watch::Receiver<bool>) {
    loop {
        if *stop.borrow() {
            return;
        }
        if stop.changed().await.is_err() {
            return;
        }
    }
}

async fn run(cfg: OrderHeartbeatConfig, control: Arc<ControlPlane>, mut stop: watch::Receiver<bool>) {
    let interval = Duration::from_millis(cfg.interval_ms.max(1));
    let backoff = Duration::from_millis(cfg.reconnect_backoff_ms.max(1));
    let connect_timeout = Duration::from_millis(cfg.connect_timeout_ms.max(1));
    info!(
        "system.order_hb: start addr=\"{}\" interval.ms={} backoff.ms={}",
        cfg.addr, cfg.interval_ms, cfg.reconnect_backoff_ms
    );
    let mut failures: u64 = 0;
    loop {
        if *stop.borrow() {
            break;
        }
        let connected = tokio::select! {
            r = tokio::time::timeout(connect_timeout, TcpStream::connect(&cfg.addr)) => r,
            _ = wait_stop(&mut stop) => break,
        };
        let stream = match connected {
            Ok(Ok(s)) => s,
            Ok(Err(e)) => {
                failures += 1;
                log_connect_failure(&cfg.addr, failures, &e.to_string());
                if sleep_or_stop(backoff, &mut stop).await {
                    break;
                }
                continue;
            }
            Err(_) => {
                failures += 1;
                log_connect_failure(&cfg.addr, failures, "connect timeout");
                if sleep_or_stop(backoff, &mut stop).await {
                    break;
                }
                continue;
            }
        };
        let _ = stream.set_nodelay(true);
        info!(
            "system.order_hb: connected addr=\"{}\" after.failures={failures}",
            cfg.addr
        );
        failures = 0;
        let stopped = session(stream, interval, &cfg, &control, &mut stop).await;
        if stopped {
            break;
        }
        if sleep_or_stop(backoff, &mut stop).await {
            break;
        }
    }
    info!("system.order_hb: stop");
}

fn log_connect_failure(addr: &str, failures: u64, err: &str) {
    if failures == 1 || failures.is_multiple_of(30) {
        warn!("system.order_hb: connect.failed addr=\"{addr}\" n={failures} err=\"{err}\"");
    } else {
        debug!("system.order_hb: connect.failed addr=\"{addr}\" n={failures} err=\"{err}\"");
    }
}

/// Wait for `d` or a stop signal; return whether stopped.
async fn sleep_or_stop(d: Duration, stop: &mut watch::Receiver<bool>) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(d) => false,
        _ = wait_stop(stop) => true,
    }
}

/// During one connection, send Start and periodic Alive and read order's responses; return whether stopped.
async fn session(
    stream: TcpStream,
    interval: Duration,
    cfg: &OrderHeartbeatConfig,
    control: &Arc<ControlPlane>,
    stop: &mut watch::Receiver<bool>,
) -> bool {
    let (reader, mut writer) = stream.into_split();
    if let Err(e) = writer.write_all(&build_heartbeat_frame(HeartbeatStatus::Start)).await {
        warn!("system.order_hb: write.start.failed err=\"{e}\"");
        return false;
    }
    let mut reader_task = tokio::spawn(read_loop(
        reader,
        control.clone(),
        cfg.resume_on_alive,
        cfg.addr.clone(),
    ));
    let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    let stopped = loop {
        tokio::select! {
            _ = tick.tick() => {
                if let Err(e) = writer.write_all(&build_heartbeat_frame(HeartbeatStatus::Alive)).await {
                    warn!("system.order_hb: write.alive.failed err=\"{e}\"");
                    break false;
                }
                debug!("system.order_hb: alive.sent");
            }
            _ = &mut reader_task => {
                info!("system.order_hb: peer.closed addr=\"{}\"", cfg.addr);
                break false;
            }
            _ = wait_stop(stop) => break true,
        }
    };
    reader_task.abort();
    let _ = writer.shutdown().await;
    stopped
}

/// Read heartbeat responses from order until disconnect.
async fn read_loop(mut reader: OwnedReadHalf, control: Arc<ControlPlane>, resume_on_alive: bool, addr: String) {
    loop {
        let mut len_buf = [0u8; 4];
        if reader.read_exact(&mut len_buf).await.is_err() {
            return;
        }
        let len = u32::from_be_bytes(len_buf) as usize;
        if len == 0 || len > MAX_BODY_LEN {
            warn!("system.order_hb: frame.len.invalid len={len} addr=\"{addr}\"");
            return;
        }
        let mut body = vec![0u8; len];
        if reader.read_exact(&mut body).await.is_err() {
            return;
        }
        match parse_heartbeat_body(&body) {
            Ok(status) => on_status(status, &control, resume_on_alive),
            Err(e) => warn!("system.order_hb: frame.unknown err=\"{e}\" addr=\"{addr}\""),
        }
    }
}

/// Update trading-halt state from order's response.
pub fn on_status(status: HeartbeatStatus, control: &ControlPlane, resume_on_alive: bool) {
    match status {
        HeartbeatStatus::Stop => {
            if !control.order_stopped() {
                warn!("system.order_hb: order.stop");
            }
            control.set_order_stopped(true);
        }
        HeartbeatStatus::Alive | HeartbeatStatus::Start => {
            if resume_on_alive && control.order_stopped() {
                info!("system.order_hb: order.resume status={status:?}");
                control.set_order_stopped(false);
            }
        }
        other => {
            info!("system.order_hb: order.status status={other:?}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_registry::AccountRegistry;
    use kunlun_common::market::Market;

    #[tokio::test]
    async fn stop_then_alive_toggles_order_stop() {
        let (cp, _h) = ControlPlane::spawn(Arc::new(AccountRegistry::new()), Duration::from_millis(10));
        on_status(HeartbeatStatus::Stop, &cp, true);
        assert!(cp.is_stopped(Market::Fx) && cp.is_stopped(Market::CnA));
        on_status(HeartbeatStatus::Alive, &cp, false);
        assert!(cp.order_stopped(), "halt remains when resume_on_alive=false");
        on_status(HeartbeatStatus::Alive, &cp, true);
        assert!(!cp.order_stopped());
        on_status(HeartbeatStatus::Degraded, &cp, true);
        assert!(!cp.order_stopped());
    }
}
