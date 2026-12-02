//! Loopback administration interface (`[admin_http] bind`, default `127.0.0.1:7779`).
//!
//! | Method | Path | Description |
//! |---|---|---|
//! | GET | `/health` | Process liveness; 200 whenever the process runs |
//! | GET | `/ready` | 200 once kunlun-system started (its range allocation, halt control and launcher never depend on kunlun-data); the body reports the store, the manager listener, the links to kunlun-position and kunlun-quote, and the client-update listener with its newest release per platform, which do not affect readiness |
//! | GET | `/metrics` | Prometheus counters ([`crate::metrics`]) and gauges of the store, the sessions, the directory and the launcher, and the client-update listener's ([`crate::client_update::UpdateMetrics`]) |
//! | GET | `/admin/store` | The store's state as `store.status` answers it (mode, head, epoch, write set in doubt, kunlun-data's last `status`, the launcher's children, the emergency journal) |
//! | GET | `/admin/directory` | The directory as `directory.status` answers it (newest publication, changes waiting, next publish time, consumers and their acknowledgments) |
//! | GET | `/admin/launcher` | `{"enabled": …, "children": [LauncherChildView…]}`: pid, state, restarts in the window, last exit code of every child |
//! | GET | `/admin/emergency/status` | The emergency channel: journal, corruption, pending suspensions, and the store mode |
//! | GET | `/admin/emergency/inspect` | Every line of the journal with its check (`kunlun-system emergency inspect`) |
//! | POST | `/admin/emergency/suspend` | `{"full_account": …, "reason": …, "operator": …, "request_id": …}` → the manager protocol's reply JSON of `account.emergency_suspend` (`kunlun-system emergency suspend`) |
//! | POST | `/admin/emergency/repair` | `{"drop": <seq>}`: drops a damaged journal line (`kunlun-system emergency repair --drop <seq>`) |
//! | GET | `/admin/client-update` | The release catalog (scanned first when the last scan is older than `rescan_ms`): per platform the offered versions, the newest, the skipped version directories with their reasons and the ignored names; the root's state, the last scan time and the settings |
//! | POST | `/admin/client-update/rescan` | Scans the release root at once and answers like `GET /admin/client-update` (after placing or yanking a release) |
//! | GET | `/admin/tasks` | The tasks (`[tasks] enabled`): the schedule (time zone, evaluation time, the clock, today, the next slot), the day's groups waiting for a retry, the newest run (`run_id`, start and end, `late`, groups, rows written, failed groups with their errors), the last day given up, the open tasks |
//! | POST | `/admin/tasks/evaluate` | Evaluates a day now (`?day=YYYY-MM-DD`, today by the tasks' clock when absent; a day after today is refused): only the assignments the day has not judged yet; answers the run's report |
//!
//! | POST | `/admin/announcements` | Creates a system announcement (`kunlun-system announce send`; [`crate::announce::http`]) |
//! | GET | `/admin/announcements[?all=1]` | The scheduled and active announcements; with `all=1` every one kept (`kunlun-system announce list`) |
//! | GET | `/admin/announcements/{id}` | One announcement with its changes (`kunlun-system announce show`) |
//! | POST | `/admin/announcements/{id}/end` | Ends an announcement early (`kunlun-system announce end`) |
//! | GET | `/admin/announcements/catalog` | The announcement codes (`kunlun-system announce catalog`) |
//!
//! The interface binds a loopback address only, so the emergency endpoints need a shell on the
//! host; a suspension made there is audited with the role `admin`, the username
//! `host:<operator>` and the host's address. The announcement endpoints also refuse a caller that
//! is not on a loopback address (403, E2300 `not_loopback`), and `[announcements] enabled` needs a
//! loopback `bind`.
//!
//! `/ready` body:
//!
//! ```json
//! { "ready": true,
//!   "store": { "enabled": true, "mode": "normal", "since_us": 1762308000000000, "reason": null,
//!              "epoch": 44, "head_seq": 239, "in_doubt": null, "data_mode": "direct" },
//!   "manager": { "enabled": true, "addr": "0.0.0.0:7778", "sessions": 2 },
//!   "position_query": { "enabled": true, "addr": "127.0.0.1:9120", "up": true },
//!   "quote_admin": { "enabled": true, "addr": "203.0.113.30:9130", "connected": true },
//!   "client_update": { "enabled": true, "addr": "0.0.0.0:7780", "latest": { "windows": "0.0.2", "macos": null } },
//!   "announcements": { "enabled": true, "state": "ok", "reason": null, "journal": "./data/system/announcements.jsonl",
//!                      "boot": "9f2c1a7e5b3d4c11", "set_rev": 3, "flash_seq": 0, "set_items": 1, "active": 1, "scheduled": 0,
//!                      "subscribers": [ { "service": "kunlun-dispatch", "peer": "127.0.0.1:50122", "acked_set_rev": 3, "sessions": 37 } ] } }
//! ```
//!
//! `/admin/client-update` body:
//!
//! ```json
//! { "enabled": true, "addr": "0.0.0.0:7780", "root": "./updates/trading-app", "root_state": "ok",
//!   "scanned_at_ms": 1793846400000, "scan_ms": 12, "connections": 1, "active_downloads": 0,
//!   "platforms": [
//!     { "platform": "windows", "latest": "0.0.2",
//!       "versions": [ { "version": "0.0.2", "targets": ["x86_64-pc-windows-msvc"], "published_at": "…",
//!                       "commit": "1a2b3c4", "files": 12, "total_bytes": 10485760,
//!                       "manifest_sha256": "…", "signed": true } ],
//!       "skipped": [ { "dir": "0.0.3", "reason": "yanked" } ], "ignored": [".incoming-0.0.4"], "error": null } ],
//!   "settings": { "platforms": ["windows", "macos"], "require_signature": true, "max_connections": 32,
//!                 "max_downloads": 4, "max_bytes_per_sec": 4194304, "rescan_ms": 10000,
//!                 "idle_timeout_ms": 60000, "allowed_peers": ["127.0.0.1"] } }
//! ```
//!
//! `root_state` is `unscanned`, `ok`, `missing` (nothing is offered) or `error: …` (hellos are
//! answered E6000).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;

use hyper::server::conn::AddrStream;
use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use kunlun_common::account_id::FullAccount;
use kunlun_common::http_helpers::{json_error_response, json_response, text_response};
use kunlun_common::manager::model::{ChildState, Role, StoreMode};
use kunlun_common::manager::{ManagerError, Reply};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::watch;
use tracing::{info, warn};

use crate::announce::Announcements;
use crate::client_update::ClientUpdateContext;
use crate::directory::Directory;
use crate::launcher::LauncherStatus;
use crate::manager::ManagerContext;
use crate::metrics::SystemMetrics;
use crate::store::{Caller, Store};
use crate::tasks::Tasks;

/// Largest request body.
const MAX_BODY: usize = 64 * 1024;

/// What the handlers read.
#[derive(Clone)]
pub struct AdminContext {
    /// The store, when enabled.
    pub store: Option<Store>,
    /// The directory publication, when enabled.
    pub directory: Option<Directory>,
    /// The manager listener's context and address, when enabled.
    pub manager: Option<(Arc<ManagerContext>, String)>,
    /// The launcher's children.
    pub launcher: Option<LauncherStatus>,
    /// Counters.
    pub metrics: Arc<SystemMetrics>,
    /// The client-update listener's context and address, when enabled.
    pub client_update: Option<(Arc<ClientUpdateContext>, String)>,
    /// The tasks, when enabled.
    pub tasks: Option<Arc<Tasks>>,
    /// The system announcements, when enabled.
    pub announcements: Option<Announcements>,
}

/// Runs the HTTP service on an already-bound listener until `stop` turns `true`.
pub async fn serve(
    listener: std::net::TcpListener,
    ctx: Arc<AdminContext>,
    mut stop: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    let local = listener.local_addr()?;
    let make = make_service_fn(move |conn: &AddrStream| {
        let ctx = ctx.clone();
        let peer = conn.remote_addr();
        async move {
            Ok::<_, Infallible>(service_fn(move |req| {
                let ctx = ctx.clone();
                async move { Ok::<_, Infallible>(route(&ctx, req, peer).await) }
            }))
        }
    });
    info!("system.admin: listen addr=\"{local}\"");
    Server::from_tcp(listener)?
        .serve(make)
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|s| *s).await;
        })
        .await?;
    Ok(())
}

async fn route(ctx: &AdminContext, req: Request<Body>, peer: SocketAddr) -> Response<Body> {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    match (&method, path.as_str()) {
        (&Method::GET, "/health") => text_response(StatusCode::OK, "ok\n"),
        (&Method::GET, "/ready") => ready(ctx).await,
        (&Method::GET, "/metrics") => metrics(ctx),
        (&Method::GET, "/admin/store") => match &ctx.store {
            Some(s) => json_response(StatusCode::OK, &s.status_view()),
            None => json_error_response(StatusCode::NOT_FOUND, "the store is not enabled"),
        },
        (&Method::GET, "/admin/directory") => match &ctx.directory {
            Some(d) => json_response(StatusCode::OK, &d.status()),
            None => json_error_response(StatusCode::NOT_FOUND, "the directory is not enabled"),
        },
        (&Method::GET, "/admin/launcher") => {
            let (enabled, children) = ctx
                .launcher
                .as_ref()
                .map_or((false, Vec::new()), |l| (l.enabled(), l.views()));
            json_response(StatusCode::OK, &json!({ "enabled": enabled, "children": children }))
        }
        (_, p) if p.starts_with("/admin/emergency/") => emergency(ctx, req, peer).await,
        (&Method::GET, "/admin/client-update") => client_update(ctx, false, peer).await,
        (&Method::POST, "/admin/client-update/rescan") => client_update(ctx, true, peer).await,
        (&Method::GET, "/admin/tasks") => match &ctx.tasks {
            Some(t) => json_response(StatusCode::OK, &t.admin_view()),
            None => json_error_response(StatusCode::NOT_FOUND, "tasks are not enabled"),
        },
        (&Method::POST, "/admin/tasks/evaluate") => evaluate(ctx, req.uri().query(), peer).await,
        (_, p) if p == crate::announce::http::PREFIX || p.starts_with("/admin/announcements/") => {
            crate::announce::http::handle(ctx.announcements.as_ref(), req, peer).await
        }
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

/// The release catalog, scanned first when due (`rescan`: at once).
async fn client_update(ctx: &AdminContext, rescan: bool, peer: SocketAddr) -> Response<Body> {
    let Some((cu, addr)) = &ctx.client_update else {
        return json_error_response(StatusCode::NOT_FOUND, "client updates are not enabled");
    };
    if rescan {
        info!("system.admin: client_update.rescan peer=\"{peer}\"");
    }
    let snapshot = cu.catalog.refresh(rescan).await;
    json_response(StatusCode::OK, &cu.status_view(addr, &snapshot))
}

/// `POST /admin/tasks/evaluate[?day=YYYY-MM-DD]`.
async fn evaluate(ctx: &AdminContext, query: Option<&str>, peer: SocketAddr) -> Response<Body> {
    let Some(tasks) = &ctx.tasks else {
        return json_error_response(StatusCode::NOT_FOUND, "tasks are not enabled");
    };
    let today = tasks.today();
    let day = match query.and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("day="))) {
        None => today,
        Some(d) => match d.parse::<kunlun_common::task::TaskDay>() {
            Ok(d) if d <= today => d,
            Ok(d) => return json_error_response(StatusCode::BAD_REQUEST, &format!("day {d} is after today {today}")),
            Err(_) => return json_error_response(StatusCode::BAD_REQUEST, "day must be a date YYYY-MM-DD"),
        },
    };
    info!("system.admin: tasks.evaluate day={day} peer=\"{peer}\"");
    json_response(StatusCode::OK, &tasks.evaluate(day, None, true).await)
}

/// `POST /admin/emergency/suspend` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SuspendBody {
    full_account: FullAccount,
    reason: String,
    #[serde(default)]
    operator: String,
    #[serde(default)]
    request_id: Option<String>,
}

/// `POST /admin/emergency/repair` body.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RepairBody {
    drop: u64,
}

fn reply_status(e: &ManagerError) -> StatusCode {
    match e.code / 1000 {
        6 => StatusCode::SERVICE_UNAVAILABLE,
        9 if e.code == 9002 => StatusCode::NOT_FOUND,
        9 => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    }
}

fn reply(r: Result<crate::store::Done, ManagerError>) -> Response<Body> {
    match r {
        Ok(d) => json_response(
            StatusCode::OK,
            &if d.replayed {
                Reply::replayed(d.result)
            } else {
                Reply::ok(d.result)
            },
        ),
        Err(e) => json_response(reply_status(&e), &Reply::<Value>::err(e)),
    }
}

fn bad_request(msg: impl Into<String>) -> Response<Body> {
    json_response(
        StatusCode::BAD_REQUEST,
        &Reply::<Value>::err(ManagerError::from_code(4005, msg)),
    )
}

async fn body_json<T: serde::de::DeserializeOwned>(req: Request<Body>) -> Result<T, Response<Body>> {
    let bytes = hyper::body::to_bytes(req.into_body())
        .await
        .map_err(|e| bad_request(format!("cannot read the body: {e}")))?;
    if bytes.len() > MAX_BODY {
        return Err(bad_request(format!(
            "the body has {} bytes; at most {MAX_BODY} are read",
            bytes.len()
        )));
    }
    serde_json::from_slice(&bytes).map_err(|e| bad_request(format!("the body is not the expected JSON: {e}")))
}

async fn emergency(ctx: &AdminContext, req: Request<Body>, peer: SocketAddr) -> Response<Body> {
    let Some(store) = &ctx.store else {
        return json_error_response(StatusCode::NOT_FOUND, "the store is not enabled");
    };
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    match (&method, path.as_str()) {
        (&Method::GET, "/admin/emergency/status") => {
            let m = store.mode();
            json_response(
                StatusCode::OK,
                &json!({ "store": { "mode": m.mode, "since_us": m.since_us, "reason": m.reason }, "emergency": store.emergency_report() }),
            )
        }
        (&Method::GET, "/admin/emergency/inspect") => match store.emergency_inspect() {
            Some(Ok(i)) => json_response(StatusCode::OK, &i),
            Some(Err(e)) => json_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &Reply::<Value>::err(ManagerError::from_code(9204, format!("cannot read the journal: {e}"))),
            ),
            None => json_response(
                StatusCode::NOT_FOUND,
                &Reply::<Value>::err(
                    ManagerError::from_code(4004, "[store.emergency] is not enabled").with_reason("not_available"),
                ),
            ),
        },
        (&Method::POST, "/admin/emergency/suspend") => {
            let body: SuspendBody = match body_json(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            if let Err(e) = kunlun_common::manager::check::check_text(
                "reason",
                &body.reason,
                kunlun_common::manager::check::MAX_REASON_CHARS,
                false,
            ) {
                return bad_request(e);
            }
            if !store.emergency_enabled() || ctx.directory.is_none() {
                return reply(Err(
                    ManagerError::from_code(4004, "[store.emergency] is not enabled").with_reason("not_available")
                ));
            }
            let operator = if body.operator.trim().is_empty() {
                "unknown".to_string()
            } else {
                body.operator.trim().chars().take(48).collect()
            };
            let caller = Caller {
                user_id: None,
                username: format!("host:{operator}"),
                role: Some(Role::Admin),
                peer_ip: Some(peer.ip().to_string()),
                session_id: None,
                client_version: Some(concat!("kunlun-system/", env!("CARGO_PKG_VERSION")).to_string()),
            };
            let rid = body
                .request_id
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(crate::store::ulid::new_ulid);
            warn!(
                "system.admin: emergency.suspend account={} operator={operator} peer=\"{peer}\" reason=\"{}\"",
                body.full_account, body.reason
            );
            reply(
                store
                    .emergency_suspend(caller, Some(rid), body.full_account, body.reason)
                    .await,
            )
        }
        (&Method::POST, "/admin/emergency/repair") => {
            let body: RepairBody = match body_json(req).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            warn!("system.admin: emergency.repair drop={} peer=\"{peer}\"", body.drop);
            match store.emergency_repair(body.drop).await {
                Ok(v) => json_response(StatusCode::OK, &Reply::ok(v)),
                Err(e) => json_response(reply_status(&e), &Reply::<Value>::err(e)),
            }
        }
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn ready(ctx: &AdminContext) -> Response<Body> {
    let store = ctx.store.as_ref().map(|s| {
        let v = s.status_view();
        let m = s.mode();
        json!({
            "enabled": true, "mode": v.mode, "since_us": v.since_us, "reason": v.reason, "epoch": v.epoch,
            "head_seq": v.head_seq, "in_doubt": v.in_doubt, "data_mode": m.data_mode,
        })
    });
    let manager = ctx
        .manager
        .as_ref()
        .map(|(m, addr)| json!({ "enabled": true, "addr": addr, "sessions": m.sessions.count() }));
    let position = match ctx.manager.as_ref().and_then(|(m, _)| m.position.clone()) {
        Some(l) => json!({ "enabled": true, "addr": l.addr(), "up": l.is_up().await }),
        None => json!({ "enabled": false }),
    };
    let quote = match ctx.manager.as_ref().and_then(|(m, _)| m.quote.clone()) {
        Some(l) => json!({ "enabled": true, "addr": l.addr(), "connected": l.is_up().await }),
        None => json!({ "enabled": false }),
    };
    let client_update = match &ctx.client_update {
        Some((cu, addr)) => json!({ "enabled": true, "addr": addr, "latest": cu.latest_by_platform() }),
        None => json!({ "enabled": false }),
    };
    let announcements = match &ctx.announcements {
        Some(a) => a.status().await,
        None => json!({ "enabled": false }),
    };
    let body = json!({
        "ready": true,
        "store": store.unwrap_or_else(|| json!({ "enabled": false })),
        "manager": manager.unwrap_or_else(|| json!({ "enabled": false })),
        "position_query": position,
        "quote_admin": quote,
        "client_update": client_update,
        "announcements": announcements,
    });
    json_response(StatusCode::OK, &body)
}

const MODES: [StoreMode; 6] = [
    StoreMode::Normal,
    StoreMode::InDoubt,
    StoreMode::DataUnavailable,
    StoreMode::DataStarting,
    StoreMode::Degraded,
    StoreMode::Blocked,
];

fn metrics(ctx: &AdminContext) -> Response<Body> {
    let mut gauges: Vec<(String, i64)> = Vec::new();
    let big = |v: u64| i64::try_from(v).unwrap_or(i64::MAX);
    if let Some(s) = &ctx.store {
        let v = s.status_view();
        for m in MODES {
            let name = serde_json::to_value(m)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string))
                .unwrap_or_default();
            gauges.push((format!("system_store_mode{{mode=\"{name}\"}}"), i64::from(v.mode == m)));
        }
        gauges.push(("system_store_epoch".into(), big(v.epoch.unwrap_or(0))));
        gauges.push(("system_store_head_seq".into(), big(v.head_seq)));
        gauges.push(("system_store_in_doubt".into(), i64::from(v.in_doubt.is_some())));
        gauges.push(("system_store_mode_since_us".into(), v.since_us));
        gauges.push((
            "system_store_emergency_pending".into(),
            i64::from(v.emergency.pending_records),
        ));
    }
    if let Some((m, _)) = &ctx.manager {
        gauges.push(("system_manager_sessions".into(), big(m.sessions.count() as u64)));
    }
    if let Some(d) = &ctx.directory {
        let st = d.status();
        gauges.push(("system_directory_generation".into(), big(st.generation.unwrap_or(0))));
        gauges.push(("system_directory_published_us".into(), st.published_us.unwrap_or(0)));
        gauges.push(("system_directory_accounts".into(), big(st.account_count)));
        gauges.push(("system_directory_pending_changes".into(), big(st.pending_changes)));
        gauges.push((
            "system_directory_waiting_for_data".into(),
            i64::from(st.waiting_for_data),
        ));
        gauges.push((
            "system_directory_subscribers".into(),
            big(d.subscribers().count() as u64),
        ));
        gauges.push(("system_directory_pending_acks".into(), big(d.pending_acks() as u64)));
        let behind = st
            .consumers
            .iter()
            .filter(|c| c.acked_generation < st.generation)
            .count();
        gauges.push(("system_directory_consumers_behind".into(), big(behind as u64)));
    }
    let mut counters = Vec::new();
    if let Some(l) = &ctx.launcher {
        for v in l.views() {
            gauges.push((
                format!("system_launcher_gave_up{{child=\"{}\"}}", v.name),
                i64::from(v.state == ChildState::GaveUp),
            ));
        }
        counters.push((
            "system_launcher_restarts_total",
            "child",
            l.restarts_total()
                .into_iter()
                .map(|(n, v)| (n.to_string(), v))
                .collect(),
        ));
    }
    if let Some(t) = &ctx.tasks {
        gauges.extend(t.gauges());
    }
    if let Some(a) = &ctx.announcements {
        gauges.extend(a.gauges());
    }
    let mut text = ctx.metrics.render_with(&counters, &gauges);
    if let Some((cu, _)) = &ctx.client_update {
        text.push_str(&cu.render_metrics());
    }
    if let Some(a) = &ctx.announcements {
        text.push_str(&a.render_metrics());
    }
    let mut resp = Response::new(Body::from(text));
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("text/plain; version=0.0.4"),
    );
    resp
}
