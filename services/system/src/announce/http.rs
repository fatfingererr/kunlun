//! `/admin/announcements*` on the loopback administration interface.
//!
//! | Method | Path | Answer |
//! |---|---|---|
//! | POST | `/admin/announcements` | [`super::CreateBody`] → the announcement with its delivery ([`kunlun_common::announce::AnnouncementResult`]) |
//! | GET | `/admin/announcements[?all=1]` | `{"items": [AnnouncementView…]}`: scheduled and active ones, with `all=1` every one kept |
//! | GET | `/admin/announcements/{id}` | One announcement with its changes ([`kunlun_common::announce::AnnouncementDetail`]) |
//! | POST | `/admin/announcements/{id}/end` | [`super::EndBody`] → the announcement ended, with its delivery |
//! | GET | `/admin/announcements/catalog` | The codes: `{"items": [{code, code_text, slug, category, severity, params, texts}], "timezone": "Asia/Shanghai"}` |
//!
//! Every answer is the manager protocol's reply JSON (`{"result": …}`, `{"result": …, "replayed":
//! true}`, `{"error": {code, slug, reason, …}}`). Status codes:
//!
//! | Case | Status, error |
//! |---|---|
//! | the caller is not on a loopback address | 403, E2300 `not_loopback` |
//! | `[announcements]` disabled | 404, E4004 `not_available` |
//! | a body that is not the expected JSON or over 64 KiB | 400, E4005 |
//! | a request the rules refuse (code, parameters, texts, schedule, limits, already ended) | 409, E4005 with its `reason` |
//! | no such announcement | 404, E9002 |
//! | the hourly or per-second creation rate | 503, E6001 `rate_limited` with `retry_after_ms` |
//! | the journal cannot be read or written | 500, E9204 `journal` |
//!
//! Members are only ever added to these JSON forms (optional ones), so a newer
//! `kunlun-system announce` works against an older kunlun-system that has the endpoints.

use std::net::SocketAddr;

use hyper::{Body, Method, Request, Response, StatusCode};
use kunlun_common::http_helpers::{json_error_response, json_response};
use kunlun_common::manager::{ManagerError, Reply};
use serde_json::{json, Value};
use tracing::warn;

use super::{Announcements, CreateBody, EndBody};

/// Largest request body.
const MAX_BODY: usize = 64 * 1024;

/// The path prefix of the endpoints.
pub const PREFIX: &str = "/admin/announcements";

fn status_of(e: &ManagerError) -> StatusCode {
    match e.code {
        2300 => StatusCode::FORBIDDEN,
        4004 | 9002 => StatusCode::NOT_FOUND,
        c if c / 1000 == 6 => StatusCode::SERVICE_UNAVAILABLE,
        c if c / 1000 == 9 => StatusCode::INTERNAL_SERVER_ERROR,
        _ => StatusCode::CONFLICT,
    }
}

fn error(e: ManagerError) -> Response<Body> {
    json_response(status_of(&e), &Reply::<Value>::err(e))
}

fn answer(r: Result<(Value, bool), ManagerError>) -> Response<Body> {
    match r {
        Ok((v, true)) => json_response(StatusCode::OK, &Reply::replayed(v)),
        Ok((v, false)) => json_response(StatusCode::OK, &Reply::ok(v)),
        Err(e) => error(e),
    }
}

fn bad_request(msg: impl Into<String>) -> Response<Body> {
    json_response(
        StatusCode::BAD_REQUEST,
        &Reply::<Value>::err(ManagerError::from_code(4005, msg)),
    )
}

async fn body_json<T: serde::de::DeserializeOwned + Default>(
    req: Request<Body>,
    empty_ok: bool,
) -> Result<T, Response<Body>> {
    let bytes = hyper::body::to_bytes(req.into_body())
        .await
        .map_err(|e| bad_request(format!("cannot read the body: {e}")))?;
    if bytes.len() > MAX_BODY {
        return Err(bad_request(format!(
            "the body has {} bytes; at most {MAX_BODY} are read",
            bytes.len()
        )));
    }
    if empty_ok && bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(T::default());
    }
    serde_json::from_slice(&bytes).map_err(|e| bad_request(format!("the body is not the expected JSON: {e}")))
}

/// Whether `query` sets `all` (`all`, `all=1`, `all=true`).
fn wants_all(query: Option<&str>) -> bool {
    query.is_some_and(|q| q.split('&').any(|kv| matches!(kv, "all" | "all=1" | "all=true")))
}

/// Answers a request under [`PREFIX`] from `peer`.
pub async fn handle(ann: Option<&Announcements>, req: Request<Body>, peer: SocketAddr) -> Response<Body> {
    if !peer.ip().to_canonical().is_loopback() {
        warn!(
            "system.announce: refused reason=not_loopback peer=\"{peer}\" path=\"{}\"",
            req.uri().path()
        );
        return error(
            ManagerError::from_code(
                2300,
                "announcements are created and ended only on kunlun-system's own host",
            )
            .with_reason("not_loopback"),
        );
    }
    let Some(ann) = ann else {
        return error(
            ManagerError::from_code(4004, "announcements are not enabled ([announcements] enabled = false)")
                .with_reason("not_available"),
        );
    };
    let method = req.method().clone();
    let path = req.uri().path().trim_end_matches('/').to_string();
    let rest = path.strip_prefix(PREFIX).unwrap_or("");
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    match (&method, parts.as_slice()) {
        (&Method::GET, []) => match ann.list(wants_all(req.uri().query())) {
            Ok(items) => json_response(StatusCode::OK, &Reply::ok(json!({ "items": items }))),
            Err(e) => error(e),
        },
        (&Method::POST, []) => {
            let body: CreateBody = match body_json::<Option<CreateBody>>(req, false).await {
                Ok(Some(b)) => b,
                Ok(None) => return bad_request("the body is empty"),
                Err(r) => return r,
            };
            answer(ann.create(body, peer.ip()).await)
        }
        (&Method::GET, ["catalog"]) => json_response(StatusCode::OK, &Reply::ok(ann.catalog())),
        (&Method::GET, [id]) => match id.parse::<u64>() {
            Ok(id) => match ann.detail(id) {
                Ok(d) => json_response(StatusCode::OK, &Reply::ok(d)),
                Err(e) => error(e),
            },
            Err(_) => bad_request(format!("{id:?} is not an announcement id")),
        },
        (&Method::POST, [id, "end"]) => {
            let Ok(id) = id.parse::<u64>() else {
                return bad_request(format!("{id:?} is not an announcement id"));
            };
            let body: EndBody = match body_json(req, true).await {
                Ok(b) => b,
                Err(r) => return r,
            };
            answer(ann.end(id, body, peer.ip()).await)
        }
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::announce::Settings;
    use crate::config::SystemConfig;

    async fn body_of(r: Response<Body>) -> (StatusCode, Value) {
        let status = r.status();
        let bytes = hyper::body::to_bytes(r.into_body()).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    fn req(method: Method, path: &str, body: String) -> Request<Body> {
        Request::builder()
            .method(method)
            .uri(path)
            .body(Body::from(body))
            .unwrap()
    }

    #[tokio::test]
    async fn callers_off_loopback_are_refused_and_a_disabled_service_is_not_available() {
        let dir = tempfile::tempdir().unwrap();
        let mut cfg = SystemConfig::default();
        cfg.system.data_dir = dir.path().to_path_buf();
        cfg.admin_http.enabled = true;
        cfg.announcements.enabled = true;
        cfg.validate().unwrap();
        let ann = Announcements::open(
            Settings::from_config(&cfg).unwrap(),
            crate::tasks::clock::system_clock(),
            None,
        );
        let outside: SocketAddr = "192.0.2.7:5000".parse().unwrap();
        for (m, p) in [
            (Method::POST, "/admin/announcements"),
            (Method::GET, "/admin/announcements"),
            (Method::POST, "/admin/announcements/1/end"),
            (Method::GET, "/admin/announcements/catalog"),
        ] {
            let (status, v) = body_of(handle(Some(&ann), req(m, p, "{}".into()), outside).await).await;
            assert_eq!(
                (
                    status,
                    v["error"]["code"].clone(),
                    v["error"]["slug"].clone(),
                    v["error"]["reason"].clone()
                ),
                (
                    StatusCode::FORBIDDEN,
                    json!(2300),
                    json!("manager_permission_denied"),
                    json!("not_loopback")
                ),
                "{p}"
            );
        }
        // Loopback, also as an IPv4-mapped IPv6 address.
        let mapped: SocketAddr = "[::ffff:127.0.0.1]:5000".parse().unwrap();
        let (status, v) = body_of(
            handle(
                Some(&ann),
                req(Method::GET, "/admin/announcements", String::new()),
                mapped,
            )
            .await,
        )
        .await;
        assert_eq!((status, v["result"]["items"].clone()), (StatusCode::OK, json!([])));
        let local: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let (status, v) =
            body_of(handle(None, req(Method::GET, "/admin/announcements", String::new()), local).await).await;
        assert_eq!(
            (status, v["error"]["code"].clone(), v["error"]["reason"].clone()),
            (StatusCode::NOT_FOUND, json!(4004), json!("not_available"))
        );
        let big = format!(
            "{{\"code\":\"custom\",\"texts\":{{\"en\":\"{}\"}}}}",
            "x".repeat(MAX_BODY)
        );
        let (status, v) =
            body_of(handle(Some(&ann), req(Method::POST, "/admin/announcements", big), local).await).await;
        assert_eq!(
            (status, v["error"]["code"].clone()),
            (StatusCode::BAD_REQUEST, json!(4005))
        );
        let (status, _) = body_of(
            handle(
                Some(&ann),
                req(Method::DELETE, "/admin/announcements/1", String::new()),
                local,
            )
            .await,
        )
        .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    #[test]
    fn errors_map_to_their_status() {
        let s = |code: u32| status_of(&ManagerError::from_code(code, "x"));
        assert_eq!(
            (s(2300), s(4004), s(9002), s(4005), s(6001), s(9204)),
            (
                StatusCode::FORBIDDEN,
                StatusCode::NOT_FOUND,
                StatusCode::NOT_FOUND,
                StatusCode::CONFLICT,
                StatusCode::SERVICE_UNAVAILABLE,
                StatusCode::INTERNAL_SERVER_ERROR
            )
        );
        assert!(
            wants_all(Some("all=1")) && wants_all(Some("x=2&all")) && !wants_all(Some("all=0")) && !wants_all(None)
        );
    }
}
