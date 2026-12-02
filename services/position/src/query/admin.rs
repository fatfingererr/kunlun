//! Loopback-only administration interface (read-only).
//!
//! | Method | Path | Description |
//! |---|---|---|
//! | GET | `/health` | Process liveness; 200 whenever the process runs |
//! | GET | `/ready` | 200 once recovery has finished and K14 listens, until shutdown begins; otherwise 503 with the reason |
//! | GET | `/metrics` | Prometheus counters and gauges |
//! | GET | `/admin/pnl?level=total\|fund\|account\|symbol\|order` | PnL rows of one level, every level but `order` with the drawdown of its node (`dd_since_day`, `dd_base`, `dd_peak`, `mdd`, `mdd_capital`, and on symbol rows `ended_mdd`, `ended_round_pnl`; `null` before the node's first window), the total, fund, and account rows with the summary of their day (`cash`, `intraday_sum`, `session`), and the `drawdown_basis` the windows are measured with (0 the closes only, 1 with the daily price ranges); filters `fund`, `account`, `symbol`, `market`, `ccy`, and `active_only=true` (the symbol level keeps the active tracks only) |
//! | GET | `/admin/positions` | Symbol rows with position, cost, average prices, lots, the round, and the drawdown, and the `drawdown_basis`; same filters |
//! | GET | `/admin/lots` | FIFO lots; same filters |
//! | GET | `/admin/orders` | Orders of the current trading days and the kept earlier ones; filters plus `day` |
//! | GET | `/admin/marks` | Quote state; every symbol's mark, its source and time, each source's price (the quote with its status, time received, freshness deadline, and staleness), and its price range of the market's current trading day so far (`day_range`: `low`, `high`, `bars`; `null` without a bar) |
//! | GET | `/admin/quote/watchlist` | Quote state (with the subscription at the quote service: link, counters, market states) and the poll list: each symbol with the sources that put it there, its latest quote and when it was received, and its subscription state |
//! | GET | `/admin/eod?market=cna&day=20261029[&revision=N]` | End-of-day export of one market and day: the newest revision, or revision `N`, with the list of revisions |
//! | GET | `/admin/export` | Export to kunlun-data: whether it runs, the cursor written to the WAL and the one acknowledged, dirty nodes, daily WAL directories |
//! | GET | `/admin/reconcile` | Reading back reply's FIX log: settings, the pass running, the last pass, the report held for a pass, read offsets per UTC date, kept ended days with their end-of-day revision |
//! | GET | `/admin/funding` | Cash of the accounts from kunlun-system's transfers and A-share fills, what of it can be recalled, and how many transfers were answered; filter `account` |
//! | GET | `/admin/targets` | The clients' trading targets: `[targets]` settings, the target calendar, the target day a change made now gets, and every key with its version, active target, last event and last expiry; filter `account` |
//!
//! Amounts and prices are decimal strings; rows are per (market, currency) and never mix
//! currencies. Every `/admin/*` body has `as_of_us` (the engine time of the read) and the
//! trading day of each market; PnL rows carry their mark source (see [`super::views`]). Reads
//! run inside the engine task, so one response is one consistent state; a read that does not
//! finish within 5 seconds answers 503.
//!
//! `/ready` body:
//!
//! ```json
//! { "ready": true, "reason": null, "since_us": 1761800000000000 }
//! ```

use std::convert::Infallible;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use kunlun_common::account_id::FullAccount;
use kunlun_common::http_helpers::{json_error_response, json_response, text_response};
use kunlun_common::market::Market;
use kunlun_common::position::{Ccy, PnlLevel};
use serde_json::{json, Value};
use tokio::sync::watch;
use tracing::info;

use super::views::{self, PnlFilter};
use crate::engine::actor::EngineHandle;
use crate::metrics::PositionMetrics;
use crate::store::eod;

/// Longest wait for a read from the engine.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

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
            since_us: AtomicI64::new(now_us()),
            reason: Mutex::new(Some(reason.to_string())),
        })
    }

    /// Mark ready.
    pub fn set_ready(&self) {
        if let Ok(mut r) = self.reason.lock() {
            *r = None;
        }
        self.since_us.store(now_us(), Ordering::Relaxed);
        self.ready.store(true, Ordering::Release);
    }

    /// Mark not ready, with `reason`.
    pub fn set_not_ready(&self, reason: &str) {
        self.ready.store(false, Ordering::Release);
        self.since_us.store(now_us(), Ordering::Relaxed);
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

fn now_us() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_micros()).unwrap_or(i64::MAX))
}

/// State shared with the handlers.
#[derive(Clone)]
pub struct AdminContext {
    /// Readiness.
    pub readiness: Arc<Readiness>,
    /// Counters.
    pub metrics: Arc<PositionMetrics>,
    /// Engine; `None` answers 503 on the `/admin/*` routes that read it.
    pub engine: Option<EngineHandle>,
    /// `[position] data_dir`, for the end-of-day exports.
    pub data_dir: PathBuf,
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
            Ok::<_, Infallible>(service_fn(move |req| {
                let ctx = ctx.clone();
                async move { Ok::<_, Infallible>(route(&ctx, &req).await) }
            }))
        }
    });
    info!("position.admin: listen addr=\"{local}\"");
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

/// Filter of the request parameters; an invalid value is an error message.
pub fn filter_of(params: &[(String, String)]) -> Result<PnlFilter, String> {
    let mut f = PnlFilter::default();
    if let Some(b) = param(params, "fund") {
        let bytes = b.as_bytes();
        if bytes.len() != 4 || !bytes.iter().all(u8::is_ascii_alphanumeric) {
            return Err(format!("fund {b:?} must be 4 letters or digits"));
        }
        f.fund = Some([bytes[0], bytes[1], bytes[2], bytes[3]]);
    }
    if let Some(a) = param(params, "account") {
        f.account = Some(a.parse::<FullAccount>().map_err(|e| format!("account {a:?}: {e}"))?);
    }
    if let Some(s) = param(params, "symbol") {
        f.symbol = Some(s.to_string());
    }
    if let Some(m) = param(params, "market") {
        f.market = Some(Market::parse(m).ok_or_else(|| format!("market {m:?} must be fx or cna"))?);
    }
    if let Some(c) = param(params, "ccy") {
        f.ccy = Some(c.parse::<Ccy>().map_err(|e| format!("ccy {c:?}: {e}"))?);
    }
    if let Some(v) = param(params, "active_only") {
        f.active_only = match v {
            "true" | "1" => true,
            "false" | "0" => false,
            _ => {
                return Err(format!("active_only {v:?} must be true or false"));
            }
        };
    }
    Ok(f)
}

fn day_param(params: &[(String, String)]) -> Result<Option<u32>, String> {
    match param(params, "day") {
        None => Ok(None),
        Some(d) => d
            .parse::<u32>()
            .ok()
            .filter(|v| (19_000_101..=99_991_231).contains(v))
            .map(Some)
            .ok_or_else(|| format!("day {d:?} must be YYYYMMDD")),
    }
}

async fn read<F>(ctx: &AdminContext, f: F) -> Response<Body>
where
    F: FnOnce(&crate::engine::actor::Engine) -> Value + Send + 'static,
{
    let Some(engine) = &ctx.engine else {
        return json_error_response(StatusCode::SERVICE_UNAVAILABLE, "engine not running");
    };
    match tokio::time::timeout(READ_TIMEOUT, engine.read(f)).await {
        Ok(Ok(v)) => json_response(StatusCode::OK, &v),
        Ok(Err(_)) => json_error_response(StatusCode::SERVICE_UNAVAILABLE, "engine not running"),
        Err(_) => json_error_response(StatusCode::SERVICE_UNAVAILABLE, "engine busy"),
    }
}

async fn route(ctx: &AdminContext, req: &Request<Body>) -> Response<Body> {
    if req.method() != Method::GET {
        return json_error_response(StatusCode::NOT_FOUND, "not found");
    }
    let params = query_params(req.uri().query());
    let bad = |e: String| json_error_response(StatusCode::BAD_REQUEST, &e.replace('"', "'"));
    match req.uri().path() {
        "/health" => text_response(StatusCode::OK, "ok\n"),
        "/ready" => ready(ctx),
        "/metrics" => metrics(ctx),
        "/admin/pnl" => {
            let level = match param(&params, "level") {
                None => PnlLevel::Total,
                Some(l) => match PnlLevel::parse(l) {
                    Some(l) => l,
                    None => {
                        return bad(format!("level {l:?} must be total, fund, account, symbol, or order"));
                    }
                },
            };
            match filter_of(&params) {
                Ok(f) => read(ctx, move |e| views::pnl(e, level, &f)).await,
                Err(e) => bad(e),
            }
        }
        "/admin/positions" => match filter_of(&params) {
            Ok(f) => read(ctx, move |e| views::positions(e, &f)).await,
            Err(e) => bad(e),
        },
        "/admin/lots" => match filter_of(&params) {
            Ok(f) => read(ctx, move |e| views::lots(e, &f)).await,
            Err(e) => bad(e),
        },
        "/admin/orders" => match (filter_of(&params), day_param(&params)) {
            (Ok(f), Ok(day)) => read(ctx, move |e| views::orders(e, &f, day)).await,
            (Err(e), _) | (_, Err(e)) => bad(e),
        },
        "/admin/marks" => read(ctx, views::marks).await,
        "/admin/quote/watchlist" => read(ctx, views::watchlist).await,
        "/admin/eod" => eod_day(ctx, &params),
        "/admin/export" => read(ctx, |e| e.export_status()).await,
        "/admin/reconcile" => read(ctx, |e| e.reconcile_status()).await,
        "/admin/funding" => match filter_of(&params) {
            Ok(f) => read(ctx, move |e| e.funding_status(f.account)).await,
            Err(e) => bad(e),
        },
        "/admin/targets" => match filter_of(&params) {
            Ok(f) => read(ctx, move |e| views::targets(e, f.account)).await,
            Err(e) => bad(e),
        },
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn eod_day(ctx: &AdminContext, params: &[(String, String)]) -> Response<Body> {
    let Some(market) = param(params, "market").and_then(Market::parse) else {
        return json_error_response(StatusCode::BAD_REQUEST, "market must be fx or cna");
    };
    let day = match day_param(params) {
        Ok(Some(d)) => d,
        _ => {
            return json_error_response(StatusCode::BAD_REQUEST, "day must be YYYYMMDD");
        }
    };
    let read = match param(params, "revision") {
        None => eod::read_day(&ctx.data_dir, market, day),
        Some(r) => match r.parse::<u32>() {
            Ok(r) => eod::read_revision(&ctx.data_dir, market, day, r),
            Err(_) => {
                return json_error_response(StatusCode::BAD_REQUEST, "revision must be a number");
            }
        },
    };
    match read {
        Ok(Some(d)) => json_response(
            StatusCode::OK,
            &json!({
                "as_of_us": now_us(),
                "market": market.as_str(),
                "trading_day": day,
                "revision": d.revision,
                "revisions": eod::revisions(&ctx.data_dir, market, day),
                "summary": d.summary,
                "rows": d.rows,
            }),
        ),
        Ok(None) => json_error_response(StatusCode::NOT_FOUND, "no export for this market and day"),
        Err(e) => json_error_response(StatusCode::INTERNAL_SERVER_ERROR, &e.replace('"', "'")),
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

fn metrics(ctx: &AdminContext) -> Response<Body> {
    let text = ctx.metrics.render(&[("ready", i64::from(ctx.readiness.is_ready()))]);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; version=0.0.4")
        .body(Body::from(text))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "render failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn get(path: &str) -> Request<Body> {
        Request::builder()
            .method(Method::GET)
            .uri(path)
            .body(Body::empty())
            .unwrap()
    }

    async fn body(resp: Response<Body>) -> String {
        String::from_utf8(hyper::body::to_bytes(resp.into_body()).await.unwrap().to_vec()).unwrap()
    }

    fn ctx(dir: &std::path::Path) -> AdminContext {
        AdminContext {
            readiness: Readiness::new("starting"),
            metrics: Arc::new(PositionMetrics::default()),
            engine: None,
            data_dir: dir.to_path_buf(),
        }
    }

    #[tokio::test]
    async fn routes_answer() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path());
        let resp = route(&ctx, &get("/health")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, "ok\n");

        let resp = route(&ctx, &get("/ready")).await;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let v: serde_json::Value = serde_json::from_str(&body(resp).await).unwrap();
        assert_eq!(v["ready"], false);
        assert_eq!(v["reason"], "starting");

        ctx.readiness.set_ready();
        let resp = route(&ctx, &get("/ready")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body(resp).await).unwrap();
        assert_eq!(v["ready"], true);
        assert!(v["reason"].is_null());
        assert!(v["since_us"].as_i64().unwrap() > 0);

        let resp = route(&ctx, &get("/metrics")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let text = body(resp).await;
        assert!(text.contains("kunlun_position_ready 1"), "{text}");
        assert!(text.contains("kunlun_position_fills_applied_total 0"), "{text}");

        ctx.readiness.set_not_ready("shutting down");
        assert_eq!(
            route(&ctx, &get("/ready")).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(route(&ctx, &get("/nope")).await.status(), StatusCode::NOT_FOUND);
        let post = Request::builder()
            .method(Method::POST)
            .uri("/health")
            .body(Body::empty())
            .unwrap();
        assert_eq!(route(&ctx, &post).await.status(), StatusCode::NOT_FOUND);
        // Without an engine the reads answer 503; bad parameters answer 400 first.
        assert_eq!(
            route(&ctx, &get("/admin/pnl?level=total")).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            route(&ctx, &get("/admin/quote/watchlist")).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            route(&ctx, &get("/admin/pnl?level=desk")).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            route(&ctx, &get("/admin/pnl?account=A1")).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            route(&ctx, &get("/admin/orders?day=2026")).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            route(&ctx, &get("/admin/eod?market=cna&day=20261029")).await.status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            route(&ctx, &get("/admin/eod?market=nyse&day=20261029")).await.status(),
            StatusCode::BAD_REQUEST
        );
        eod::write_day(
            dir.path(),
            Market::CnA,
            20261029,
            &[json!({"kind": "lot"})],
            &json!({"lots": 1}),
        )
        .unwrap();
        let resp = route(&ctx, &get("/admin/eod?market=cna&day=20261029")).await;
        assert_eq!(resp.status(), StatusCode::OK);
        let v: serde_json::Value = serde_json::from_str(&body(resp).await).unwrap();
        assert_eq!(v["summary"]["lots"], 1);
        assert_eq!(v["rows"][0]["kind"], "lot");
        assert_eq!(v["revision"], 0);
        eod::write_revision(
            dir.path(),
            Market::CnA,
            20261029,
            1,
            &[json!({"kind": "pnl"})],
            &json!({"revision": 1}),
        )
        .unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&body(route(&ctx, &get("/admin/eod?market=cna&day=20261029")).await).await).unwrap();
        assert_eq!(
            (v["revision"].as_u64(), v["revisions"].clone()),
            (Some(1), json!([0, 1]))
        );
        let v: serde_json::Value =
            serde_json::from_str(&body(route(&ctx, &get("/admin/eod?market=cna&day=20261029&revision=0")).await).await)
                .unwrap();
        assert_eq!(v["rows"][0]["kind"], "lot");
        assert_eq!(
            route(&ctx, &get("/admin/eod?market=cna&day=20261029&revision=x"))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            route(&ctx, &get("/admin/eod?market=cna&day=20261029&revision=7"))
                .await
                .status(),
            StatusCode::NOT_FOUND
        );
        assert_eq!(
            route(&ctx, &get("/admin/reconcile")).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            route(&ctx, &get("/admin/targets?account=A0010000001")).await.status(),
            StatusCode::SERVICE_UNAVAILABLE
        );
        assert_eq!(
            route(&ctx, &get("/admin/targets?account=A1")).await.status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[test]
    fn query_parameters_and_filters() {
        let p = query_params(Some(
            "level=symbol&account=A0010000001&symbol=600519&market=cna&ccy=CNY&fund=A001&x=a%20b+c",
        ));
        assert_eq!(param(&p, "x"), Some("a b c"));
        let f = filter_of(&p).unwrap();
        assert_eq!(f.account, Some("A0010000001".parse().unwrap()));
        assert_eq!(f.fund, Some(*b"A001"));
        assert_eq!(f.symbol.as_deref(), Some("600519"));
        assert_eq!((f.market, f.ccy), (Some(Market::CnA), Some(Ccy::CNY)));
        assert!(filter_of(&query_params(Some("fund=A0"))).is_err());
        assert!(filter_of(&query_params(Some("ccy=cny"))).is_err());
        assert!(filter_of(&query_params(Some("market=nyse"))).is_err());
        assert_eq!(filter_of(&query_params(None)).unwrap(), PnlFilter::default());
        assert!(!f.active_only);
        assert!(
            filter_of(&query_params(Some("level=symbol&active_only=true")))
                .unwrap()
                .active_only
        );
        assert!(filter_of(&query_params(Some("active_only=1"))).unwrap().active_only);
        assert!(!filter_of(&query_params(Some("active_only=false"))).unwrap().active_only);
        assert!(filter_of(&query_params(Some("active_only=yes"))).is_err());
        assert_eq!(day_param(&query_params(Some("day=20261030"))), Ok(Some(20261030)));
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
    }
}
