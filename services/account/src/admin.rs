//! Loopback-only administration endpoints: `/healthz`, `/ready`, `/admin/query`, and the
//! off-hours queue operations `/admin/queue/*`.
//!
//! `/admin/query` accepts `POST` (JSON body) or `GET` (query string) with these fields:
//!
//! | Field | Description |
//! |---|---|
//! | `type` | `summary`, `orders`, `replies`, `symbols`, `client_info`, `queue`, or `risk` |
//! | `account` | 11-character account ID, required for `orders`, `replies`, `client_info`, and `risk`; for `queue`, only that account's entries |
//! | `since_seq` | For `replies`, return reports with a larger `reply_seq` |
//! | `order_id` | For `orders`, return one order |
//! | `market` | For `queue`, only that market's entries (`fx` or `cna`) |
//!
//! `queue` lists the live entries of the off-hours queue in FIFO order: order ID, account,
//! ClOrdID, market, symbol, side, type, time in force, price, quantity, `state` (`queued` or
//! `releasing`), arrival sequence `seq`, `arrival_us`, `release_at` (RFC 3339, market local
//! time), `release_at_us`, `target_day`, `clordid_day`, and `state_us`.
//!
//! # Off-hours queue operations (`POST`, parameters in the query string)
//!
//! | Path | Parameter | Action | Refusals |
//! |---|---|---|---|
//! | `/admin/queue/release` | `market` | Start or retry the release of the market's due entries at once | 409 outside the market's direct interval or with the queue disabled; 404 for a market without a queue schedule |
//! | `/admin/queue/expire` | `order_id` | Expire one waiting entry: `OrderStatus Expired` `expired in queue: operator` to every session of the account | 404 for an order not in the queue; 409 while its release is in progress or with the queue disabled |
//! | `/admin/queue/reload` | — | Read the holiday files again (merged with kunlun-quote's trading calendar in use when the queue follows it); entries whose day stopped being a trading day move to the next direct interval | 500 for a malformed file, which keeps the calendar in force |
//!
//! A missing or malformed parameter is 400. Every accepted operation is audited (`admin`).

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use tracing::{info, warn};

use kunlun_common::account_id::FullAccount;
use kunlun_common::audit::{kind as audit_kind, AuditEvent};
use kunlun_common::graceful_shutdown::ShutdownToken;
use kunlun_common::http_helpers::{json_error_response, json_response};
use kunlun_common::market::Market;

use crate::app::AppContext;
use crate::metrics::Metrics;
use crate::notify::AUDIT_SERVICE;
use crate::queue::QueueAdminError;

/// Administration query request.
#[derive(Debug, Default, Deserialize)]
pub struct AdminQuery {
    /// Query type.
    #[serde(rename = "type")]
    pub kind: String,
    /// Account ID.
    #[serde(default)]
    pub account: Option<String>,
    /// Starting sequence for `replies`.
    #[serde(default)]
    pub since_seq: Option<u64>,
    /// Order ID for a single `orders` result.
    #[serde(default)]
    pub order_id: Option<u64>,
    /// Market of the `queue` entries.
    #[serde(default)]
    pub market: Option<String>,
}

/// Start the HTTP administration interface.
pub async fn serve(addr: SocketAddr, ctx: Arc<AppContext>, mut shutdown: ShutdownToken) -> Result<()> {
    let make = make_service_fn(move |_conn| {
        let ctx = ctx.clone();
        async move {
            Ok::<_, Infallible>(service_fn(move |req| {
                let ctx = ctx.clone();
                async move { Ok::<_, Infallible>(route(req, ctx).await) }
            }))
        }
    });
    let server = Server::try_bind(&addr)
        .with_context(|| format!("failed to bind administration interface to {addr}"))?
        .serve(make);
    info!("account.admin: listen addr={addr}");
    server
        .with_graceful_shutdown(async move { shutdown.wait().await })
        .await?;
    Ok(())
}

/// Parameters of the query string.
fn query_params(req: &Request<Body>) -> HashMap<String, String> {
    req.uri()
        .query()
        .unwrap_or("")
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

async fn route(req: Request<Body>, ctx: Arc<AppContext>) -> Response<Body> {
    let path = req.uri().path().to_string();
    match (req.method(), path.as_str()) {
        (&Method::POST, "/admin/queue/release" | "/admin/queue/expire" | "/admin/queue/reload") => {
            let op = path.trim_start_matches("/admin/queue/").to_string();
            queue_operation(&ctx, &op, &query_params(&req))
        }
        (&Method::GET, "/healthz") => json_response(
            StatusCode::OK,
            &json!({ "status": "ok", "boot_id": format!("{:#x}", ctx.boot_id) }),
        ),
        (&Method::GET, "/ready") => {
            let ready = ctx.is_ready();
            let status = if ready {
                StatusCode::OK
            } else {
                StatusCode::SERVICE_UNAVAILABLE
            };
            json_response(status, &json!({ "ready": ready, "detail": ctx.readiness_detail() }))
        }
        (&Method::GET, "/admin/query") => {
            let params = query_params(&req);
            let q = AdminQuery {
                kind: params.get("type").cloned().unwrap_or_default(),
                account: params.get("account").cloned(),
                since_seq: params.get("since_seq").and_then(|v| v.parse().ok()),
                order_id: params.get("order_id").and_then(|v| v.parse().ok()),
                market: params.get("market").cloned(),
            };
            answer(&ctx, &q)
        }
        (&Method::POST, "/admin/query") => {
            let body = match hyper::body::to_bytes(req.into_body()).await {
                Ok(b) => b,
                Err(e) => {
                    return json_error_response(StatusCode::BAD_REQUEST, &format!("body: {e}"));
                }
            };
            match serde_json::from_slice::<AdminQuery>(&body) {
                Ok(q) => answer(&ctx, &q),
                Err(e) => json_error_response(StatusCode::BAD_REQUEST, &format!("json: {e}")),
            }
        }
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn answer(ctx: &AppContext, q: &AdminQuery) -> Response<Body> {
    match query(ctx, q) {
        Ok(v) => json_response(StatusCode::OK, &v),
        Err(e) => {
            warn!("account.admin: query.failed type={} err=\"{e}\"", q.kind);
            json_error_response(StatusCode::BAD_REQUEST, &e)
        }
    }
}

/// An off-hours queue operation (`release`, `expire`, or `reload`) as an HTTP response.
fn queue_operation(ctx: &AppContext, op: &str, params: &HashMap<String, String>) -> Response<Body> {
    let outcome = match op {
        "release" => {
            let Some(market) = params.get("market").and_then(|m| Market::parse(m)) else {
                return json_error_response(StatusCode::BAD_REQUEST, "missing or unknown market");
            };
            ctx.queue.release_now(market)
        }
        "expire" => {
            let Some(order_id) = params.get("order_id").and_then(|v| v.parse::<u64>().ok()) else {
                return json_error_response(StatusCode::BAD_REQUEST, "missing or invalid order_id");
            };
            ctx.notices.expire_queued(order_id).map(|e| {
                json!({ "order_id": order_id, "account": e.full_account().to_string(), "state": "expired", "reason": crate::queue::EXPIRED_BY_OPERATOR })
            })
        }
        _ => ctx.queue.reload_holidays(),
    };
    match outcome {
        Ok(v) => {
            info!("account.admin: queue.{op} ok");
            ctx.notices.audit().record(
                AuditEvent::now(AUDIT_SERVICE, audit_kind::ADMIN)
                    .detail(json!({ "action": format!("queue_{op}"), "params": params, "result": v })),
            );
            json_response(StatusCode::OK, &v)
        }
        Err(e) => {
            let status = match &e {
                QueueAdminError::Disabled | QueueAdminError::Conflict(_) => StatusCode::CONFLICT,
                QueueAdminError::UnknownMarket(_) | QueueAdminError::NotFound(_) => StatusCode::NOT_FOUND,
                QueueAdminError::Failed(_) => StatusCode::INTERNAL_SERVER_ERROR,
            };
            warn!(
                "account.admin: queue.{op} refused status={} err=\"{e}\"",
                status.as_u16()
            );
            json_error_response(status, &e.to_string())
        }
    }
}

fn account_of(q: &AdminQuery) -> Result<FullAccount, String> {
    let s = q.account.as_deref().ok_or("missing account")?;
    s.parse::<FullAccount>()
        .map_err(|e| format!("invalid account format: {e}"))
}

/// Execute a query; this can also be called outside the HTTP handler.
pub fn query(ctx: &AppContext, q: &AdminQuery) -> Result<Value, String> {
    match q.kind.as_str() {
        "summary" => Ok(ctx.summary()),
        "orders" => {
            let fa = account_of(q)?;
            let orders: Vec<_> = match q.order_id {
                Some(id) => ctx.cache.get(&fa, id).into_iter().collect(),
                None => ctx.cache.orders_of(&fa),
            };
            Ok(json!({ "account": fa.to_string(), "count": orders.len(), "orders": orders }))
        }
        "replies" => {
            let fa = account_of(q)?;
            let replies: Vec<Value> = ctx
                .replies
                .since_seq(&fa, q.since_seq.unwrap_or(0))
                .iter()
                .map(|r| {
                    json!({
                        "reply_seq": r.reply_seq,
                        "recv_us": r.recv_us,
                        "order_id": r.order_id,
                        "dedup_key": format!("{:#018x}", r.dedup_key),
                        "day": r.day,
                        "fix": String::from_utf8_lossy(&r.fix).replace('\x01', "|"),
                    })
                })
                .collect();
            Ok(json!({ "account": fa.to_string(), "count": replies.len(), "replies": replies }))
        }
        "symbols" => {
            let all = ctx.symbols.all();
            let list: Vec<Value> = all
                .iter()
                .map(|i| serde_json::to_value(i.as_ref()).unwrap_or(Value::Null))
                .collect();
            Ok(json!({ "ready": ctx.symbols.is_ready(), "count": list.len(), "symbols": list }))
        }
        "client_info" => {
            let fa = account_of(q)?;
            let rec = ctx.clients.get(&fa).ok_or_else(|| format!("account {fa} not found"))?;
            Ok(json!({
                "account": fa.to_string(),
                "status": rec.status,
                "markets": rec.markets,
                "name": rec.name,
                "dma": rec.dma.as_ref().map(|d| json!({ "user_id": d.user_id, "allowed_ips": d.allowed_ips, "rate_limit_per_sec": d.rate_limit_per_sec })),
                "open_orders": ctx.cache.orders_of(&fa).iter().filter(|o| !o.is_terminal()).count(),
            }))
        }
        "risk" => {
            let fa = account_of(q)?;
            Ok(match &ctx.risk {
                Some(views) => views.account_json(&fa),
                None => {
                    json!({ "account": fa.to_string(), "engine": crate::risk::view::engine_name(ctx.risk_config.engine), "plan": Value::Null })
                }
            })
        }
        "queue" => {
            let market = match q.market.as_deref() {
                None | Some("") => None,
                Some(m) => Some(Market::parse(m).ok_or_else(|| format!("unknown market {m}"))?),
            };
            let account = match q.account.as_deref() {
                None | Some("") => None,
                Some(_) => Some(account_of(q)?),
            };
            Ok(ctx.queue.list(market, account.as_ref()))
        }
        other => Err(format!("unknown query type {other}")),
    }
}

/// Read a counter from a summary response for tests.
pub fn counter(summary: &Value, name: &str) -> u64 {
    summary
        .get("counters")
        .and_then(|c| c.get(name))
        .and_then(Value::as_u64)
        .unwrap_or(0)
}

impl AppContext {
    /// Build a summary query response.
    pub fn summary(&self) -> Value {
        let (current, next, remaining, pending) = self.ids.status();
        let flags = self.gate.halts();
        let halts: Value = Market::ALL
            .iter()
            .map(|m| (m.as_str().to_string(), Value::Bool(flags.is_halted(*m))))
            .collect::<serde_json::Map<String, Value>>()
            .into();
        let causes: Value = Market::ALL
            .iter()
            .map(|m| (m.as_str().to_string(), json!(flags.causes(*m).names())))
            .collect::<serde_json::Map<String, Value>>()
            .into();
        let links = self.links.snapshot();
        let endpoints: Vec<Value> = (0..self.fleet.slot_count())
            .map(|i| json!({ "slot": i, "addr": self.fleet.slot_addr(i), "endpoints": self.fleet.slot_endpoints(i), "up": links.get(i).copied().unwrap_or(false) }))
            .collect();
        json!({
            "service": crate::config::SERVICE_NAME,
            "version": env!("CARGO_PKG_VERSION"),
            "build_date": env!("KUNLUN_BUILD_DATE"),
            "boot_id": format!("{:#x}", self.boot_id),
            "ready": self.is_ready(),
            "service_day": self.service_day(),
            "order_id": {
                "current": current.map(|r| json!({ "start": r.start, "end": r.end })),
                "next": next,
                "remaining": remaining,
                "pending": pending.map(|r| json!({ "start": r.start, "end": r.end })),
            },
            "order_link_up": self.links.any_up(),
            "endpoints": endpoints,
            "halted": halts,
            "halt_causes": causes,
            "shards": { "total": self.dispatcher.num_shards(), "ready": self.readiness.ready_count() },
            "dispatch_connected": self.downlink.is_connected(),
            "sessions": self.handler.session_count(),
            "orders": self.cache.len(),
            "open_orders": self.cache.open_count(),
            "accounts_with_orders": self.cache.account_count(),
            "replies": self.replies.len(),
            "dedup_keys": self.dedup.len(),
            "clients": self.clients.all().len(),
            "symbols": self.symbols.all().len(),
            "wal": { "order": self.cache.wal().path(), "reply": self.replies.wal().path() },
            "offhours_queue": self.queue.summary(),
            "risk": self.risk_summary(),
            "counters": self.metrics.to_json(),
        })
    }

    /// The `risk` part of the summary: the engine, the modes, readiness per market, and every
    /// shard's view.
    pub fn risk_summary(&self) -> Value {
        let mut v = match &self.risk {
            Some(views) => views.summary_json(),
            None => json!({ "engine": crate::risk::view::engine_name(self.risk_config.engine) }),
        };
        v["ready"] = self.risk_ready();
        v
    }

    /// Access counters for tests and tools.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }
}
