//! Loopback-only administration interface.
//!
//! | Method | Path | Description |
//! |---|---|---|
//! | GET | `/health` | Process liveness |
//! | GET | `/ready` | Return 200 only after account Hello completes and relay, DMA, and report listeners bind; also shows whether the position link is up and the system announcements held (`announcements`: subscribed, `boot`, `set_rev`, items held), which readiness does not depend on |
//! | GET | `/metrics` | Prometheus counters and live gauges |
//! | GET | `/admin/sessions` | Connected sessions |
//! | GET | `/admin/ban` | Blocklist |
//! | POST | `/admin/ban?ip=203.0.113.4&secs=300` | Block a source IP (`secs=0` indefinitely) and close its connected sessions |
//! | DELETE | `/admin/ban?ip=203.0.113.4` | Unblock a source IP |

use std::convert::Infallible;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use kunlun_common::graceful_shutdown::ShutdownToken;
use kunlun_common::http_helpers::{json_error_response, json_response, text_response};
use kunlun_common::ip_defense::BanReason;
use kunlun_common::wire::link::CloseReason;
use serde_json::json;
use tracing::{info, warn};

use crate::bootstrap::Context;

/// Run HTTP service on an already-bound listener until shutdown.
pub async fn serve(
    listener: std::net::TcpListener,
    ctx: Arc<Context>,
    mut shutdown: ShutdownToken,
) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    let local = listener.local_addr()?;
    let make = make_service_fn(move |_conn| {
        let ctx = ctx.clone();
        async move {
            Ok::<_, Infallible>(service_fn(move |req| {
                let ctx = ctx.clone();
                async move { Ok::<_, Infallible>(route(&ctx, req).await) }
            }))
        }
    });
    info!("dispatch.http: listen addr=\"{local}\"");
    Server::from_tcp(listener)?
        .serve(make)
        .with_graceful_shutdown(async move { shutdown.wait().await })
        .await?;
    Ok(())
}

async fn route(ctx: &Context, req: Request<Body>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();
    match (req.method(), path.as_str()) {
        (&Method::GET, "/health") => text_response(StatusCode::OK, "ok\n"),
        (&Method::GET, "/ready") => ready(ctx),
        (&Method::GET, "/metrics") => metrics(ctx).await,
        (&Method::GET, "/admin/sessions") => sessions(ctx),
        (&Method::GET, "/admin/ban") => ban_list(ctx),
        (&Method::POST, "/admin/ban") => ban(ctx, &query),
        (&Method::DELETE, "/admin/ban") => unban(ctx, &query),
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn ready(ctx: &Context) -> Response<Body> {
    let r = ctx.readiness();
    let body = json!({
        "ready": r.ready,
        "account_link_up": r.account_link_up,
        "account_link_ready": r.account_link_ready,
        "relay_bound": r.relay_bound,
        "dma_enabled": r.dma_enabled,
        "dma_bound": r.dma_bound,
        "reply_ingress": r.reply_ingress,
        "position_link_enabled": r.position_link_enabled,
        "position_link_up": r.position_link_up,
        "sessions": ctx.sessions.len(),
        "announcements": ctx.announce.as_ref().map_or_else(|| json!({ "enabled": false }), |a| a.status()),
    });
    let status = if r.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(status, &body)
}

async fn metrics(ctx: &Context) -> Response<Body> {
    let r = ctx.readiness();
    let outbox = ctx.link.outbox_depth().await as u64;
    let gauges = [
        ("sessions", ctx.sessions.len() as u64),
        ("accounts_online", ctx.sessions.account_count() as u64),
        ("slow_consumer_closed_total", ctx.sessions.slow_consumer_total()),
        ("account_link_up", u64::from(r.account_link_up)),
        ("account_link_ready", u64::from(r.account_link_ready)),
        ("account_link_last_acked", ctx.link.last_acked()),
        ("account_link_sent", ctx.link.sent_total()),
        ("account_link_outbox_depth", outbox),
        ("position_link_up", u64::from(r.position_link_up)),
        (
            "position_link_sent",
            ctx.position.as_ref().map_or(0, |p| p.sent_total()),
        ),
        (
            "position_queries_in_flight",
            ctx.position
                .as_ref()
                .map_or(0, |p| p.in_flight(ctx.cfg.position_link.max_in_flight) as u64),
        ),
        ("blacklist_size", ctx.blacklist.count() as u64),
        ("rate_limited_accounts", ctx.rate.tracked_accounts() as u64),
        ("login_backoff_accounts", ctx.login_backoff.len() as u64),
        ("ready", u64::from(r.ready)),
        (
            "announce_subscribed",
            u64::from(ctx.announce.as_ref().is_some_and(|a| a.is_subscribed())),
        ),
        (
            "announce_held",
            ctx.announce.as_ref().map_or(0, |a| a.held_count() as u64),
        ),
    ];
    let text = ctx.metrics.render(&gauges);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; version=0.0.4")
        .body(Body::from(text))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "render failed"))
}

fn sessions(ctx: &Context) -> Response<Body> {
    let list: Vec<_> = ctx
        .sessions
        .all()
        .iter()
        .map(|s| {
            let m = s.meta();
            json!({
                "session_id": s.id(),
                "origin": format!("{:?}", m.origin),
                "full_account": m.full_account.to_string(),
                "peer": m.peer.to_string(),
                "user_id": m.user_id,
                "opened_ms": m.opened_ms,
                "pending": s.pending(),
                "delivered": s.delivered(),
                "announced": s.is_announced(),
            })
        })
        .collect();
    json_response(StatusCode::OK, &json!({ "count": list.len(), "sessions": list }))
}

fn ban_list(ctx: &Context) -> Response<Body> {
    let list: Vec<_> = ctx
        .blacklist
        .snapshot()
        .into_iter()
        .map(|b| {
            json!({
                "ip": b.ip.to_string(),
                "remaining_s": b.remaining_s,
                "hit_count": b.hit_count,
                "reason": b.reason_label,
            })
        })
        .collect();
    json_response(StatusCode::OK, &json!({ "count": list.len(), "entries": list }))
}

fn query_param<'a>(query: &'a str, key: &str) -> Option<&'a str> {
    query.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then_some(v)
    })
}

fn ban(ctx: &Context, query: &str) -> Response<Body> {
    let Some(ip) = query_param(query, "ip").and_then(|s| s.parse::<IpAddr>().ok()) else {
        return json_error_response(StatusCode::BAD_REQUEST, "ip parameter is required");
    };
    let ip = ip.to_canonical();
    let secs: u64 = query_param(query, "secs").and_then(|s| s.parse().ok()).unwrap_or(300);
    let ttl = if secs == 0 {
        None
    } else {
        Some(Duration::from_secs(secs))
    };
    ctx.blacklist.ban(ip, ttl, BanReason::AdminManual("http".into()));
    let mut closed = 0;
    for s in ctx.sessions.all() {
        if s.meta().peer.ip().to_canonical() == ip && s.close(CloseReason::Other) {
            closed += 1;
        }
    }
    warn!("dispatch.http: admin.ban ip={ip} secs={secs} closed_sessions={closed}");
    json_response(
        StatusCode::OK,
        &json!({ "banned": ip.to_string(), "secs": secs, "closed_sessions": closed }),
    )
}

fn unban(ctx: &Context, query: &str) -> Response<Body> {
    let Some(ip) = query_param(query, "ip").and_then(|s| s.parse::<IpAddr>().ok()) else {
        return json_error_response(StatusCode::BAD_REQUEST, "ip parameter is required");
    };
    let removed = ctx.blacklist.unban(ip.to_canonical());
    info!("dispatch.http: admin.unban ip={ip} removed={removed}");
    json_response(StatusCode::OK, &json!({ "ip": ip.to_string(), "removed": removed }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_param_parses() {
        assert_eq!(query_param("ip=203.0.113.4&secs=10", "ip"), Some("203.0.113.4"));
        assert_eq!(query_param("ip=203.0.113.4&secs=10", "secs"), Some("10"));
        assert_eq!(query_param("ip=203.0.113.4", "secs"), None);
        assert_eq!(query_param("", "ip"), None);
    }
}
