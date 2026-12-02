//! Loopback-only administration interface.
//!
//! | Method | Path | Description |
//! |---|---|---|
//! | GET | `/health` | Process liveness; 200 whenever the process runs |
//! | GET | `/ready` | 200 once the store is open (MySQL, SQLite, or buffering), the listener is bound and the markets run, until shutdown begins; otherwise 503 with the reason |
//! | GET | `/metrics` | Prometheus counters and gauges (`kunlun_quote_*`) |
//! | GET | `/admin/subscriptions[?orphans=1]` | Every subscriber (allowlisted or holding subscriptions) with its set, connection, `last_seen_us`, push numbering, declared features and orphan state; every active symbol with its subscribers. `orphans=1` lists the orphans alone |
//! | POST | `/admin/subscriptions/remove?subscriber=X[&symbol=Y][&market=cna]` | Remove the subscriptions of `X` (all, or symbol `Y`): an operator's explicit removal, written to the store |
//! | GET | `/admin/schedule[?market=cna]` | Windows, rounds, the effective cycle, the next and the running round with its progress, each symbol's last fetch and its history fetch |
//! | GET | `/admin/fetch[?market=cna]` | The fetch status ([`kunlun_common::quote::admin::FetchStatus`], also the K31 `fetch_status` answer): settings, capacity, the running and the next round, the finished rounds of today and the previous trading day, today's counts, the sources with their breakers and durations, and every symbol with its tier, subscribers, last and next fetch, today's counts and newest fetches |
//! | GET | `/admin/source[?market=cna]` | The chain of data sources in rank order, each with its circuit breaker, request timeout and clock skew; the active source |
//! | GET | `/admin/bars?symbol=Y[&day=YYYYMMDD][&market=cna]` | Bars of `Y` in memory with their revisions |
//! | GET | `/admin/snapshot?symbol=Y[&market=cna]` | The `0x14` answer for `Y` (a query: it never subscribes) |
//! | GET | `/admin/db` | The store: backend, redacted target, mode (`sqlite`, `mysql`, `buffer`, `replay`) and since when, the last failure, the write queue, the buffer file and its rows, the MySQL supervisor's state |
//! | GET | `/admin/calendar` | The A-share trading calendar: version, years, pending versions, the crawler's last and next run, alerts, emergency changes, upcoming closures, the newest requests (see [`crate::calendar::admin`]); 404 `calendar disabled` with `[calendar] enabled = false` |
//! | POST | `/admin/calendar/check`, `/admin/calendar/apply`, `/admin/calendar/reject`, `/admin/calendar/override`, `/admin/calendar/override/revoke`, `/admin/calendar/import` | The administrator's calendar actions: run the crawler now, decide a pending version, close or reopen a day, revoke that, import a year (see [`crate::calendar::admin`]) |
//! | GET | `/admin/instruments`, `/admin/instruments/rows` | The daily instrument master: state, schedule, last attempt, stored days, rows (see [`crate::markets::cna::instruments::admin`]) |
//! | POST | `/admin/instruments/fetch?phase=preopen\|confirm[&force=1]` | Fetch the instrument master now |
//!
//! `/ready` body:
//!
//! ```json
//! { "ready": true, "reason": null, "since_us": 1761800000000000 }
//! ```

use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use kunlun_common::http_helpers::{json_error_response, json_response, text_response};
use kunlun_common::market::Market;
use kunlun_common::quote::{QuoteRequest, QuoteSymbol};
use serde_json::{json, Value};
use tokio::sync::watch;
use tracing::info;

use super::clock::{system_now_us, Clock};
use super::hub::Hub;
use super::module::AdminView;
use super::registry::Registry;
use super::server::{notify_modules, ControlServer, Modules};
use crate::calendar::{self, CalendarService};
use crate::markets::cna::instruments::{self, InstrumentJob};
use crate::metrics::{Gauge, QuoteMetrics};
use crate::store::{Store, StoreMode};

/// Readiness reported by `/ready`.
#[derive(Debug)]
pub struct Readiness {
    ready: AtomicBool,
    since_us: AtomicI64,
    reason: Mutex<Option<String>>,
}

impl Readiness {
    /// Not ready, with `reason`.
    pub fn new(reason: &str) -> Arc<Self> {
        Arc::new(Self {
            ready: AtomicBool::new(false),
            since_us: AtomicI64::new(system_now_us()),
            reason: Mutex::new(Some(reason.to_string())),
        })
    }

    /// Mark ready.
    pub fn set_ready(&self) {
        if let Ok(mut r) = self.reason.lock() {
            *r = None;
        }
        self.since_us.store(system_now_us(), Ordering::Relaxed);
        self.ready.store(true, Ordering::Release);
    }

    /// Mark not ready, with `reason`.
    pub fn set_not_ready(&self, reason: &str) {
        self.ready.store(false, Ordering::Release);
        self.since_us.store(system_now_us(), Ordering::Relaxed);
        if let Ok(mut r) = self.reason.lock() {
            *r = Some(reason.to_string());
        }
    }

    /// Whether ready.
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Why not ready.
    pub fn reason(&self) -> Option<String> {
        self.reason.lock().ok().and_then(|r| r.clone())
    }

    /// Time of the last change (microseconds since the Unix epoch).
    pub fn since_us(&self) -> i64 {
        self.since_us.load(Ordering::Relaxed)
    }
}

/// State shared with the handlers.
#[derive(Clone)]
pub struct AdminContext {
    /// Readiness.
    pub readiness: Arc<Readiness>,
    /// Counters.
    pub metrics: Arc<QuoteMetrics>,
    /// The control server (registry, hub, modules, clock, store).
    pub server: ControlServer,
    /// The trading calendar; `None` with `[calendar] enabled = false`.
    pub calendar: Option<Arc<CalendarService>>,
    /// The instrument master; `None` with `[markets.cna.instruments] enabled = false`.
    pub instruments: Option<Arc<InstrumentJob>>,
}

impl AdminContext {
    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.server.registry.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn hub(&self) -> &Hub {
        &self.server.hub
    }

    fn modules(&self) -> &Modules {
        &self.server.modules
    }

    fn clock(&self) -> &Clock {
        &self.server.clock
    }

    fn store(&self) -> Option<&Store> {
        self.server.store.as_ref()
    }
}

/// Run the HTTP service on an already-bound listener until `stop` turns `true`.
pub async fn serve(
    listener: std::net::TcpListener,
    ctx: Arc<AdminContext>,
    mut stop: watch::Receiver<bool>,
) -> anyhow::Result<()> {
    listener.set_nonblocking(true)?;
    let local = listener.local_addr()?;
    let make = make_service_fn(move |_conn| {
        let ctx = ctx.clone();
        async move {
            Ok::<_, Infallible>(service_fn(move |req: Request<Body>| {
                let ctx = ctx.clone();
                async move {
                    let resp = if req.uri().path().starts_with(calendar::admin::PREFIX) {
                        calendar::admin::route(&ctx, req).await
                    } else if req.uri().path().starts_with(instruments::admin::PREFIX) {
                        instruments::admin::route(&ctx, req).await
                    } else {
                        route(&ctx, &req)
                    };
                    Ok::<_, Infallible>(resp)
                }
            }))
        }
    });
    info!("quote.admin: listen addr=\"{local}\"");
    Server::from_tcp(listener)?
        .serve(make)
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|s| *s).await;
        })
        .await?;
    Ok(())
}

/// Query-string parameters, percent-decoded.
pub fn query_params(query: Option<&str>) -> Vec<(String, String)> {
    query
        .unwrap_or("")
        .split('&')
        .filter(|kv| !kv.is_empty())
        .map(|kv| {
            let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("zz"), 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

fn market_param(params: &[(String, String)]) -> Result<u8, String> {
    match param(params, "market") {
        None => Ok(Market::CnA.as_u8()),
        Some(m) => Market::parse(m)
            .map(Market::as_u8)
            .ok_or_else(|| format!("market {m:?} must be cna or fx")),
    }
}

fn bad(e: &str) -> Response<Body> {
    json_error_response(StatusCode::BAD_REQUEST, &e.replace('"', "'"))
}

/// Answer one request.
pub fn route(ctx: &AdminContext, req: &Request<Body>) -> Response<Body> {
    let params = query_params(req.uri().query());
    let path = req.uri().path();
    if req.method() == Method::POST {
        return match path {
            "/admin/subscriptions/remove" => remove(ctx, &params),
            _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
        };
    }
    if req.method() != Method::GET {
        return json_error_response(StatusCode::NOT_FOUND, "not found");
    }
    let now = ctx.clock().now_us();
    match path {
        "/health" => text_response(StatusCode::OK, "ok\n"),
        "/ready" => ready(ctx),
        "/metrics" => metrics(ctx, now),
        "/admin/subscriptions" => subscriptions(ctx, &params, now),
        "/admin/schedule" | "/admin/source" | "/admin/bars" => {
            let market = match market_param(&params) {
                Ok(m) => m,
                Err(e) => {
                    return bad(&e);
                }
            };
            let Some(module) = ctx.modules().get(&market) else {
                return json_error_response(StatusCode::NOT_FOUND, "market not served");
            };
            let view = match path {
                "/admin/schedule" => AdminView::Schedule,
                "/admin/source" => AdminView::Source,
                _ => {
                    let Some(symbol) = param(&params, "symbol") else {
                        return bad("symbol is required");
                    };
                    let day = match param(&params, "day") {
                        None => None,
                        Some(d) => match d.parse::<u32>().ok().filter(|v| (19_000_101..=99_991_231).contains(v)) {
                            Some(v) => Some(v),
                            None => {
                                return bad("day must be YYYYMMDD");
                            }
                        },
                    };
                    return match module.admin(AdminView::Bars { symbol, day }, now) {
                        Some(v) => json_response(StatusCode::OK, &v),
                        None => json_error_response(StatusCode::NOT_FOUND, "no bars for this symbol"),
                    };
                }
            };
            match module.admin(view, now) {
                Some(v) => json_response(StatusCode::OK, &v),
                None => json_error_response(StatusCode::NOT_FOUND, "no view"),
            }
        }
        "/admin/fetch" => {
            let market = match market_param(&params) {
                Ok(m) => m,
                Err(e) => {
                    return bad(&e);
                }
            };
            match ctx.server.fetch_status(market, now) {
                Some(status) => json_response(StatusCode::OK, &status),
                None => json_error_response(StatusCode::NOT_FOUND, "market not served"),
            }
        }
        "/admin/snapshot" => {
            let (market, symbol) = match (market_param(&params), param(&params, "symbol")) {
                (Ok(m), Some(s)) => (m, s),
                (Err(e), _) => {
                    return bad(&e);
                }
                (_, None) => {
                    return bad("symbol is required");
                }
            };
            let req = QuoteRequest {
                request_id: 0,
                client: "admin".into(),
                symbols: vec![QuoteSymbol {
                    market,
                    symbol: symbol.to_string(),
                }],
                calendar: false,
            };
            json_response(StatusCode::OK, &ctx.server.query(&req))
        }
        "/admin/db" => match ctx.store() {
            Some(store) => json_response(StatusCode::OK, &store.view()),
            None => json_error_response(StatusCode::NOT_FOUND, "no store"),
        },
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn ready(ctx: &AdminContext) -> Response<Body> {
    let r = &ctx.readiness;
    let ready = r.is_ready();
    let body = json!({ "ready": ready, "reason": r.reason(), "since_us": r.since_us() });
    json_response(
        if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        },
        &body,
    )
}

/// Gauges sampled for `/metrics`.
pub fn gauges(ctx: &AdminContext, now: i64) -> Vec<Gauge> {
    let mut out = vec![
        Gauge::new("ready", &[], i64::from(ctx.readiness.is_ready())),
        Gauge::new(
            "server_epoch",
            &[],
            i64::try_from(ctx.hub().epoch()).unwrap_or(i64::MAX),
        ),
    ];
    {
        let reg = ctx.registry();
        let orphans: std::collections::BTreeMap<String, usize> = reg
            .orphans(now)
            .into_iter()
            .map(|o| (o.subscriber, o.symbols))
            .collect();
        let names: std::collections::BTreeSet<String> = reg
            .allowlist()
            .keys()
            .cloned()
            .chain(reg.subscribers().map(|(n, _)| n.clone()))
            .collect();
        for n in &names {
            let st = reg.subscriber(n);
            let l = [("subscriber", n.as_str())];
            out.push(Gauge::new(
                "subscriptions",
                &l,
                st.map_or(0, |s| i64::try_from(s.symbols.len()).unwrap_or(i64::MAX)),
            ));
            out.push(Gauge::new(
                "subscriber_online",
                &l,
                i64::from(st.is_some_and(|s| s.online)),
            ));
            out.push(Gauge::new(
                "orphan_subscriptions",
                &l,
                orphans.get(n).map_or(0, |v| i64::try_from(*v).unwrap_or(i64::MAX)),
            ));
        }
    }
    for m in ctx.modules().values() {
        out.extend(m.gauges(now));
    }
    if let Some(store) = ctx.store() {
        let mode = store.mode();
        for m in StoreMode::ALL {
            out.push(Gauge::new("db_mode", &[("mode", m.as_str())], i64::from(m == mode)));
        }
        out.push(Gauge::new("db_buffer_rows", &[], store.state().buffer_rows()));
        out.push(Gauge::new(
            "db_queue_ops",
            &[],
            i64::try_from(store.state().queue_len()).unwrap_or(i64::MAX),
        ));
    }
    if let Some(cal) = &ctx.calendar {
        out.extend(cal.gauges());
    }
    if let Some(job) = &ctx.instruments {
        out.extend(job.gauges());
    }
    out
}

fn metrics(ctx: &AdminContext, now: i64) -> Response<Body> {
    let text = ctx.metrics.render(&gauges(ctx, now));
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; version=0.0.4")
        .body(Body::from(text))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "render failed"))
}

fn subscriptions(ctx: &AdminContext, params: &[(String, String)], now: i64) -> Response<Body> {
    let orphans_only = matches!(param(params, "orphans"), Some("1" | "true"));
    let mut v = ctx.registry().view(now, orphans_only);
    let hub = ctx.hub().view();
    let sessions: std::collections::BTreeMap<String, Value> = hub["sessions"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s["subscriber"].as_str().map(|n| (n.to_string(), s.clone())))
                .collect()
        })
        .unwrap_or_default();
    if let Some(subs) = v["subscribers"].as_array_mut() {
        for s in subs {
            let name = s["name"].as_str().unwrap_or_default().to_string();
            let sess = sessions.get(&name);
            s["next_push_seq"] = sess.map_or(Value::Null, |x| x["next_push_seq"].clone());
            s["features"] = sess.map_or_else(|| json!([]), |x| x["features"].clone());
            s["session"] = sess.map_or(Value::Null, |x| x["session"].clone());
        }
    }
    v["as_of_us"] = json!(now);
    v["server_epoch"] = json!(ctx.hub().epoch());
    v["orphans_only"] = json!(orphans_only);
    json_response(StatusCode::OK, &v)
}

fn remove(ctx: &AdminContext, params: &[(String, String)]) -> Response<Body> {
    let Some(subscriber) = param(params, "subscriber") else {
        return bad("subscriber is required");
    };
    let market = match market_param(params) {
        Ok(m) => m,
        Err(e) => {
            return bad(&e);
        }
    };
    let symbol = param(params, "symbol").map(|s| QuoteSymbol {
        market,
        symbol: s.to_string(),
    });
    let now = ctx.clock().now_us();
    let change = ctx.registry().remove_admin(subscriber, symbol.as_ref(), now);
    let Some(change) = change else {
        return json_error_response(StatusCode::NOT_FOUND, "no such subscriber");
    };
    if let Some(store) = ctx.store() {
        store.subscriptions(subscriber, &[], &change.removed, now);
    }
    notify_modules(ctx.modules(), &change.activated, &change.deactivated, &change.tiers);
    QuoteMetrics::add(
        &ctx.metrics.admin_removed,
        u64::try_from(change.removed.len()).unwrap_or(u64::MAX),
    );
    let removed: Vec<&str> = change.removed.iter().map(|s| s.symbol.as_str()).collect();
    info!(
        "quote.admin: subscriptions.removed subscriber={subscriber} symbol={} removed={} inactive={}",
        symbol.as_ref().map_or("*", |s| s.symbol.as_str()),
        removed.join(","),
        change.deactivated.len()
    );
    json_response(
        StatusCode::OK,
        &json!({
            "subscriber": subscriber,
            "removed": change.removed,
            "active": change.active,
            "inactive": change.deactivated,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parameters() {
        let p = query_params(Some("subscriber=order-cna&symbol=600519&x=a%20b+c&orphans=1"));
        assert_eq!(param(&p, "x"), Some("a b c"));
        assert_eq!(param(&p, "subscriber"), Some("order-cna"));
        assert_eq!(market_param(&p), Ok(2));
        assert_eq!(market_param(&query_params(Some("market=fx"))), Ok(1));
        assert!(market_param(&query_params(Some("market=nyse"))).is_err());
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        let r = Readiness::new("starting");
        assert!(!r.is_ready() && r.reason().as_deref() == Some("starting"));
        r.set_ready();
        assert!(r.is_ready() && r.reason().is_none() && r.since_us() > 0);
        r.set_not_ready("stopping");
        assert!(!r.is_ready());
    }
}
