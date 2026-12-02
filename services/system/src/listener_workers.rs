//! Inbound workers for query (ID-range requests), subscribe (control channel, directory and
//! announcements), ready (drain complete), and directory and announcement acknowledgments.
//!
//! - Query: `allocate_range` writes the distribution log on a blocking thread, then returns
//!   [`crate::protocol::RangeGrant`]; errors return `{"ok":false,"error":"..."}`.
//!   `risk_baseline` is answered on a task of its own ([`crate::risk::baseline`]), so its wait for
//!   the position service never holds up range requests; without the risk service it is refused.
//! - Subscribe: `subscribe_control` registers the push target, returns `{"ok":true}`, then
//!   synchronizes current halt state. `subscribe_directory` registers a directory subscriber,
//!   returns [`kunlun_common::directory::SubscribeAnswer`], then pushes the current publication
//!   to the views that are behind; without `[directory] enabled` it is refused.
//!   `subscribe_announcements` registers an announcement subscriber, returns
//!   [`kunlun_common::announce::AnnounceSubscribeAnswer`] with `boot` and `set_rev`, then pushes
//!   the whole set; without `[announcements] enabled` (or with a journal that cannot be used) it is
//!   refused.
//! - Ready: pass `{"action":"ready","market":"..."}` to the registry for halt broadcasts.
//! - Directory ack: `0x07` bodies go to the directory ([`crate::directory`]).
//! - Announcement ack: `0x09` bodies go to the announcements ([`crate::announce`]).

use std::sync::Arc;

use kunlun_common::uds_mux_protocol::STATUS_OK;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::account_registry::AccountRegistry;
use crate::announce::Announcements;
use crate::control::ControlPlane;
use crate::directory::Directory;
use crate::protocol::{error_reply, grant_reply, ok_reply, ClientMessage, MarketScope};
use crate::range_allocator::Allocators;
use crate::risk::baseline::BaselineAnswer;
use crate::risk::Risk;
use crate::tcp_listener::{Dispatchers, Frame};

/// Receivers for the workers.
pub struct Receivers {
    /// query
    pub query: mpsc::Receiver<Frame>,
    /// subscribe
    pub subscribe: mpsc::Receiver<Frame>,
    /// ready
    pub ready: mpsc::Receiver<Frame>,
    /// directory acknowledgments
    pub directory_ack: mpsc::Receiver<Frame>,
    /// announcement acknowledgments
    pub announce_ack: mpsc::Receiver<Frame>,
}

/// Create worker channels; `directory` receives the directory subscriptions and acknowledgments,
/// `announcements` the announcement ones.
pub fn channels(directory: Option<Directory>, announcements: Option<Announcements>) -> (Dispatchers, Receivers) {
    let (qt, qr) = mpsc::channel(256);
    let (st, sr) = mpsc::channel(64);
    let (rt, rr) = mpsc::channel(64);
    let (at, ar) = mpsc::channel(256);
    let (nt, nr) = mpsc::channel(256);
    (
        Dispatchers {
            query: qt,
            subscribe: st,
            ready: rt,
            directory_ack: at,
            announce_ack: nt,
            directory,
            announcements,
        },
        Receivers {
            query: qr,
            subscribe: sr,
            ready: rr,
            directory_ack: ar,
            announce_ack: nr,
        },
    )
}

/// Start the five workers; `risk` answers `risk_baseline` queries.
#[allow(clippy::too_many_arguments)]
pub fn spawn_workers(
    rx: Receivers,
    allocators: Arc<Allocators>,
    registry: Arc<AccountRegistry>,
    control: Arc<ControlPlane>,
    directory: Option<Directory>,
    risk: Option<Arc<Risk>>,
    announcements: Option<Announcements>,
) -> Vec<tokio::task::JoinHandle<()>> {
    let Receivers {
        query,
        subscribe,
        ready,
        directory_ack,
        announce_ack,
    } = rx;
    vec![
        tokio::spawn(run_query(query, allocators, risk)),
        tokio::spawn(run_subscribe(
            subscribe,
            registry.clone(),
            control,
            directory.clone(),
            announcements.clone(),
        )),
        tokio::spawn(run_ready(ready, registry)),
        tokio::spawn(run_directory_ack(directory_ack, directory)),
        tokio::spawn(run_announce_ack(announce_ack, announcements)),
    ]
}

/// The `action` of a JSON body, if it has one.
fn action_of(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("action")?
        .as_str()
        .map(str::to_string)
}

/// Handle a query and return response JSON.
pub async fn handle_query(body: &[u8], allocators: &Arc<Allocators>) -> Vec<u8> {
    match ClientMessage::parse(body) {
        Ok(ClientMessage::AllocateRange { kind, service }) => {
            let a = allocators.clone();
            let svc = service.clone();
            match tokio::task::spawn_blocking(move || a.get(kind).allocate(&svc)).await {
                Ok(Ok((start, end))) => grant_reply(kind, start, end),
                Ok(Err(e)) => {
                    warn!(
                        "system.query: allocate.failed kind={} svc={service} err=\"{e}\"",
                        kind.as_str()
                    );
                    error_reply(e.to_string())
                }
                Err(e) => error_reply(format!("allocation task failed: {e}")),
            }
        }
        Ok(other) => error_reply(format!("query channel does not support action: {other:?}")),
        Err(e) => error_reply(e),
    }
}

/// The reply bytes of a `risk_baseline` request.
pub async fn risk_baseline_reply(body: &[u8], risk: Option<&Risk>) -> Vec<u8> {
    let req = match ClientMessage::parse(body) {
        Ok(ClientMessage::RiskBaseline(r)) => r,
        Ok(other) => return error_reply(format!("not a risk_baseline request: {other:?}")),
        Err(e) => return error_reply(e),
    };
    let Some(risk) = risk else {
        return error_reply(
            "kunlun-system serves no risk baseline (the store, the directory and [position_query] must be enabled)",
        );
    };
    match risk.serve_baseline(&req).await {
        BaselineAnswer::Reply(r) => r
            .to_json()
            .unwrap_or_else(|e| error_reply(format!("cannot encode the risk baseline: {e}"))),
        BaselineAnswer::Refused(why) => error_reply(why),
    }
}

async fn run_query(mut rx: mpsc::Receiver<Frame>, allocators: Arc<Allocators>, risk: Option<Arc<Risk>>) {
    while let Some(f) = rx.recv().await {
        if action_of(&f.body).as_deref() == Some(kunlun_common::risk::ACTION_RISK_BASELINE) {
            let risk = risk.clone();
            tokio::spawn(async move {
                let reply = risk_baseline_reply(&f.body, risk.as_deref()).await;
                if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
                    warn!("system.query: reply.write.failed seq={} err=\"{e}\"", f.seq);
                }
            });
            continue;
        }
        let reply = handle_query(&f.body, &allocators).await;
        if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
            warn!("system.query: reply.write.failed seq={} err=\"{e}\"", f.seq);
        }
    }
}

async fn run_subscribe(
    mut rx: mpsc::Receiver<Frame>,
    registry: Arc<AccountRegistry>,
    control: Arc<ControlPlane>,
    directory: Option<Directory>,
    announcements: Option<Announcements>,
) {
    while let Some(f) = rx.recv().await {
        match action_of(&f.body).as_deref() {
            Some("subscribe_directory") => {
                subscribe_directory(f, directory.as_ref()).await;
                continue;
            }
            Some(kunlun_common::announce::wire::ACTION_SUBSCRIBE) => {
                subscribe_announcements(f, announcements.as_ref()).await;
                continue;
            }
            _ => {}
        }
        let (reply, subscribed) = match ClientMessage::parse(&f.body) {
            Ok(ClientMessage::SubscribeControl { service }) => {
                registry.register(f.channel_id, service, f.peer, f.push_handle.clone());
                (ok_reply(), true)
            }
            Ok(other) => (
                error_reply(format!("subscribe channel does not support action: {other:?}")),
                false,
            ),
            Err(e) => (error_reply(e), false),
        };
        if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
            warn!("system.subscribe: reply.write.failed seq={} err=\"{e}\"", f.seq);
        }
        if subscribed {
            control.sync_subscriber(f.channel_id);
        }
    }
}

/// Answers a directory subscription, then pushes what the subscriber lacks.
async fn subscribe_directory(f: Frame, directory: Option<&Directory>) {
    let Some(dir) = directory else {
        let reply = error_reply("the directory is not served by this kunlun-system ([directory] enabled = false)");
        if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
            warn!("system.subscribe: reply.write.failed seq={} err=\"{e}\"", f.seq);
        }
        return;
    };
    let (answer, accepted) = dir.subscribe(f.channel_id, &f.body, f.peer, f.push_handle.clone());
    if !accepted {
        warn!(
            "system.subscribe: directory.refused cid={} err=\"{}\"",
            f.channel_id.short_hex(),
            answer.error.as_deref().unwrap_or("")
        );
    }
    let reply = serde_json::to_vec(&answer).unwrap_or_default();
    if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
        warn!("system.subscribe: reply.write.failed seq={} err=\"{e}\"", f.seq);
    }
    if accepted {
        dir.push_to(&f.channel_id).await;
    }
}

/// Answers an announcement subscription, then pushes the whole set.
async fn subscribe_announcements(f: Frame, announcements: Option<&Announcements>) {
    let Some(ann) = announcements else {
        let reply = error_reply("announcements are not served by this kunlun-system ([announcements] enabled = false)");
        if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
            warn!("system.subscribe: reply.write.failed seq={} err=\"{e}\"", f.seq);
        }
        return;
    };
    let (reply, accepted) = ann
        .subscribe(f.channel_id, &f.body, f.peer, f.push_handle.clone())
        .await;
    if !accepted {
        warn!(
            "system.subscribe: announcements.refused cid={} answer={}",
            f.channel_id.short_hex(),
            String::from_utf8_lossy(&reply)
        );
    }
    if let Err(e) = f.committer.commit_with_reply(f.seq, STATUS_OK, &reply).await {
        warn!("system.subscribe: reply.write.failed seq={} err=\"{e}\"", f.seq);
    }
    if accepted {
        ann.push_to(&f.channel_id).await;
    }
}

async fn run_announce_ack(mut rx: mpsc::Receiver<Frame>, announcements: Option<Announcements>) {
    while let Some(f) = rx.recv().await {
        match &announcements {
            Some(a) => a.on_ack(&f.channel_id, &f.body),
            None => warn!(
                "system.announce: ack.unexpected cid={} hint=\"[announcements] is not enabled\"",
                f.channel_id.short_hex()
            ),
        }
        if let Err(e) = f.committer.commit(f.seq).await {
            info!("system.announce: commit.failed seq={} err=\"{e}\"", f.seq);
        }
    }
}

async fn run_directory_ack(mut rx: mpsc::Receiver<Frame>, directory: Option<Directory>) {
    while let Some(f) = rx.recv().await {
        match &directory {
            Some(d) => d.on_ack(&f.channel_id, &f.body),
            None => warn!(
                "system.directory: ack.unexpected cid={} hint=\"[directory] is not enabled\"",
                f.channel_id.short_hex()
            ),
        }
        if let Err(e) = f.committer.commit(f.seq).await {
            info!("system.directory: commit.failed seq={} err=\"{e}\"", f.seq);
        }
    }
}

async fn run_ready(mut rx: mpsc::Receiver<Frame>, registry: Arc<AccountRegistry>) {
    while let Some(f) = rx.recv().await {
        match ClientMessage::parse(&f.body) {
            Ok(ClientMessage::Ready { market }) => {
                if MarketScope::parse(&market).is_none() {
                    warn!(
                        "system.ready: market.unknown market={market} cid={}",
                        f.channel_id.short_hex()
                    );
                }
                registry.on_ready(f.channel_id, market);
            }
            Ok(other) => warn!("system.ready: action.unexpected msg={other:?}"),
            Err(e) => warn!("system.ready: parse.failed err=\"{e}\""),
        }
        if let Err(e) = f.committer.commit(f.seq).await {
            info!("system.ready: commit.failed seq={} err=\"{e}\"", f.seq);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::RangesConfig;

    #[tokio::test]
    async fn query_allocates_and_reports_errors_as_json() {
        let dir = tempfile::tempdir().unwrap();
        let all = Arc::new(Allocators::open(&RangesConfig::default(), dir.path()).unwrap());
        let r = handle_query(
            br#"{"action":"allocate_range","kind":"order_id","service":"kunlun-account"}"#,
            &all,
        )
        .await;
        let v: serde_json::Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(
            v,
            serde_json::json!({"ok":true,"kind":"order_id","start":1,"end":1000000})
        );
        let r = handle_query(
            br#"{"action":"allocate_range","kind":"reply_seq","service":"kunlun-reply"}"#,
            &all,
        )
        .await;
        let v: serde_json::Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(v["start"], 1);
        let r = handle_query(br#"{"action":"subscribe_control","service":"x"}"#, &all).await;
        let v: serde_json::Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(v["ok"], false);
        let r = handle_query(b"???", &all).await;
        let v: serde_json::Value = serde_json::from_slice(&r).unwrap();
        assert_eq!(v["ok"], false);
        assert!(!v["error"].as_str().unwrap().is_empty());
    }
}
