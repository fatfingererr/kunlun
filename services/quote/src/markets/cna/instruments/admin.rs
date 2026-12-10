//! `/admin/instruments` of the admin interface (loopback only): the instrument master's state
//! and the operator's fetch ("重新拉取" of the master happens here and in the command line only).
//!
//! | Method | Path | Answer |
//! |---|---|---|
//! | GET | `/admin/instruments` | `enabled`, the schedule, the boards and sources, today's state (`rev`, `phase`, failures, the next try, confirmation done or given up), `next_run_us`, `last_error`, the primary source's breaker, the last attempt, and the stored days newest first (as kunlun-data answers them). Without `[markets.cna.instruments] enabled` only `enabled: false` and the stored days |
//! | GET | `/admin/instruments/rows?day=YYYYMMDD&symbol=600519` | One row of the day (default: the newest ready day) |
//! | GET | `/admin/instruments/rows?day=YYYYMMDD&after=600000&limit=20` | Rows of the day after a code, at most `limit` (1–500, default 20) |
//! | POST | `/admin/instruments/fetch?market=cna&phase=preopen\|confirm[&force=1]` | Fetch now and answer once the version is published (`published`) with the phase `manual`; `confirm` takes the primary source's values alone. 409 on a day that does not trade without `force`, 409 when the master is disabled, 502 when the attempt fails (`error`) |
//! | POST | `/admin/instruments/industries` | Read the industries now, some minutes, and answer once they are in the newest ready version (`industries`: the codes, the day, its new revision, the rows changed). 409 when the master is disabled, 502 when nothing was taken (`error`) |
//!
//! Errors answer `{"error":"…"}`.

use hyper::{Body, Method, Request, Response, StatusCode};
use kunlun_common::http_helpers::{json_error_response, json_response};
use kunlun_common::instrument::{day_of_number, DayStatus, INSTRUMENT_MARKET};
use kunlun_common::market::Market;
use serde_json::{json, Value};
use tracing::info;

use super::job::FetchRefused;
use crate::core::admin::{query_params, AdminContext};
use crate::store::instruments::{DayRow, InstrumentRecord};

/// Paths this module answers start with this.
pub const PREFIX: &str = "/admin/instruments";
/// Rows of one answer of `/admin/instruments/rows` unless `limit` says otherwise.
pub const DEFAULT_ROWS: usize = 20;
/// Most rows of one answer of `/admin/instruments/rows`.
pub const MAX_ROWS: usize = 500;
/// Stored days shown while the master is disabled.
const DISABLED_DAYS: usize = 10;

fn param<'a>(params: &'a [(String, String)], key: &str) -> Option<&'a str> {
    params
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

fn bad(e: &str) -> Response<Body> {
    json_error_response(StatusCode::BAD_REQUEST, &e.replace('"', "'"))
}

/// Answer one request under [`PREFIX`].
pub async fn route(ctx: &AdminContext, req: Request<Body>) -> Response<Body> {
    let params = query_params(req.uri().query());
    match (req.method().clone(), req.uri().path()) {
        (Method::GET, "/admin/instruments") => status(ctx).await,
        (Method::GET, "/admin/instruments/rows") => rows(ctx, &params).await,
        (Method::POST, "/admin/instruments/fetch") => fetch(ctx, &params).await,
        (Method::POST, "/admin/instruments/industries") => industries(ctx).await,
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

async fn status(ctx: &AdminContext) -> Response<Body> {
    if let Some(job) = &ctx.instruments {
        return json_response(StatusCode::OK, &job.view().await);
    }
    let Some(store) = ctx.server.store.as_ref() else {
        return json_error_response(StatusCode::NOT_FOUND, "no store");
    };
    let days = match store.instrument_days(INSTRUMENT_MARKET, DISABLED_DAYS).await {
        Ok(rows) => json!(rows.iter().map(DayRow::view).collect::<Vec<_>>()),
        Err(e) => json!({ "error": e }),
    };
    json_response(
        StatusCode::OK,
        &json!({ "market": "cna", "enabled": false, "days": days }),
    )
}

fn row_json(r: &InstrumentRecord) -> Value {
    let mut v = serde_json::to_value(&r.row).unwrap_or(Value::Null);
    v["px_scale"] = json!(r.px_scale);
    v["source"] = json!(r.source);
    v["label"] = json!(r.row.label());
    v["flag_names"] = json!(r.row.flags.names());
    v
}

async fn rows(ctx: &AdminContext, params: &[(String, String)]) -> Response<Body> {
    let Some(store) = ctx.server.store.as_ref() else {
        return json_error_response(StatusCode::NOT_FOUND, "no store");
    };
    let day = match param(params, "day") {
        Some(d) => match d.parse::<u32>().ok().filter(|v| day_of_number(*v).is_some()) {
            Some(v) => v,
            None => {
                return bad("day must be YYYYMMDD");
            }
        },
        None => match store.instrument_days(INSTRUMENT_MARKET, DISABLED_DAYS).await {
            Ok(days) => match days.iter().find(|d| d.status == DayStatus::Ready) {
                Some(d) => d.trading_day,
                None => {
                    return json_error_response(StatusCode::NOT_FOUND, "no ready day");
                }
            },
            Err(e) => {
                return json_error_response(StatusCode::SERVICE_UNAVAILABLE, &e.replace('"', "'"));
            }
        },
    };
    let head = match store.instrument_day(INSTRUMENT_MARKET, day).await {
        Ok(h) => h,
        Err(e) => {
            return json_error_response(StatusCode::SERVICE_UNAVAILABLE, &e.replace('"', "'"));
        }
    };
    let head_json = head.as_ref().map(DayRow::view);
    if let Some(symbol) = param(params, "symbol") {
        return match store.instrument_row(day, symbol).await {
            Ok(Some(r)) => json_response(
                StatusCode::OK,
                &json!({ "trading_day": day, "day": head_json, "row": row_json(&r) }),
            ),
            Ok(None) => json_error_response(StatusCode::NOT_FOUND, "no such symbol that day"),
            Err(e) => json_error_response(StatusCode::SERVICE_UNAVAILABLE, &e.replace('"', "'")),
        };
    }
    let limit = match param(params, "limit") {
        None => DEFAULT_ROWS,
        Some(l) => match l.parse::<usize>().ok().filter(|v| (1..=MAX_ROWS).contains(v)) {
            Some(v) => v,
            None => {
                return bad(&format!("limit must be 1-{MAX_ROWS}"));
            }
        },
    };
    let after = param(params, "after").unwrap_or("");
    match store
        .instrument_rows(day, head.as_ref().map(|h| h.rev), after, limit)
        .await
    {
        Ok(rows) => json_response(
            StatusCode::OK,
            &json!({ "trading_day": day, "day": head_json, "rows": rows.iter().map(row_json).collect::<Vec<_>>() }),
        ),
        Err(e) => json_error_response(StatusCode::SERVICE_UNAVAILABLE, &e.replace('"', "'")),
    }
}

async fn industries(ctx: &AdminContext) -> Response<Body> {
    let Some(job) = &ctx.instruments else {
        return json_error_response(StatusCode::CONFLICT, "instruments disabled");
    };
    info!("quote.instruments: admin.industries");
    match job.read_industries().await {
        Ok(r) => json_response(StatusCode::OK, &json!({ "industries": r })),
        Err(e) => json_error_response(StatusCode::BAD_GATEWAY, &e.replace('"', "'")),
    }
}

async fn fetch(ctx: &AdminContext, params: &[(String, String)]) -> Response<Body> {
    let Some(job) = &ctx.instruments else {
        return json_error_response(StatusCode::CONFLICT, "instruments disabled");
    };
    match param(params, "market") {
        None | Some("cna") => {}
        Some(m) if Market::parse(m) == Some(Market::CnA) => {}
        Some(m) => {
            return bad(&format!("market {m:?} has no instrument master; only cna"));
        }
    }
    let confirm = match param(params, "phase") {
        None | Some("preopen") => false,
        Some("confirm") => true,
        Some(p) => {
            return bad(&format!("phase {p:?} must be preopen or confirm"));
        }
    };
    let force = matches!(param(params, "force"), Some("1" | "true"));
    info!(
        "quote.instruments: admin.fetch phase={} force={force}",
        if confirm { "confirm" } else { "preopen" }
    );
    match job.fetch_now(confirm, force).await {
        Ok(p) => json_response(StatusCode::OK, &json!({ "published": p })),
        Err(FetchRefused::NotTradingDay(d)) => json_error_response(
            StatusCode::CONFLICT,
            &format!("{d} is not a trading day; add force=1 to fetch anyway"),
        ),
        Err(FetchRefused::Failed(e)) => json_error_response(StatusCode::BAD_GATEWAY, &e.replace('"', "'")),
    }
}
