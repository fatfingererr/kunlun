//! Loopback-only administration interface.
//!
//! | Method | Path | Description |
//! |---|---|---|
//! | GET | `/health` | Process liveness; 200 whenever the process runs |
//! | GET | `/ready` | 200 only while the database is connected with every migration applied, the K11 listener accepts connections, and the writer is neither stopped nor holding; otherwise 503 with the states and the reason |
//! | GET | `/metrics` | Prometheus counters and live gauges |
//!
//! `/ready` also reports kunlun-position's records apart from logs and audits (`position`:
//! payloads and records received, rows stored and skipped as duplicates per table, dead-letter
//! records), the store of bar queries (`bars`: the source, whether it was last found usable,
//! its schema version or why not), the store of the instrument master queries (`instruments`,
//! the same fields), and the system store of kunlun-system (`system_store`: mode, NAS
//! reachability, writer epoch, head sequence, buffered write sets and rows, the last replay and
//! storage check). Neither an unusable bar or instrument store nor a starting or buffering system
//! store makes the service unready. `/ready` body (`state`, `reason`, `since_us`, and `migration` describe the database; `reason`
//! falls back to the listener or writer cause when the database is fine). While the database is
//! unavailable the writer is `spooling` (batches go to the spool and are acknowledged); `holding`
//! means the spool cannot take them either (`spool.full`), so acknowledgments are held:
//!
//! ```json
//! { "ready": false, "state": "connecting", "backend": "mysql",
//!   "target": "mysql://kunlun:***@127.0.0.1:3306/kunlun?ssl-mode=required",
//!   "reason": "error communicating with database: … (hint: …)", "since_us": 1761700000000000,
//!   "migration": null,
//!   "ingest": { "listening": true, "addr": "127.0.0.1:9110" },
//!   "writer": { "state": "spooling", "reason": "transient database error: …",
//!               "queue_rows": 0, "queue_capacity_rows": 65536 },
//!   "spool": { "enabled": true, "dir": "./data/data/spool", "bytes": 1048576,
//!              "max_bytes": 1073741824, "files": 1, "full": false, "replaying": false,
//!              "reason": null },
//!   "position": { "payloads": 12, "received": 340, "inserted": 300, "duplicates": 40,
//!                 "dead_letters": 0,
//!                 "tables": { "position_fill": { "inserted": 20, "duplicates": 0 }, … } },
//!   "bars": { "source": "sqlite_file", "ok": true, "schema_version": 2, "reason": null },
//!   "instruments": { "source": "sqlite_file", "ok": true, "schema_version": 4, "reason": null },
//!   "system_store": { "enabled": true, "mode": "buffered", "nas": "down", "backend": "mysql",
//!                     "target": "mysql://kunlun_sys:***@…/kunlun_system?ssl-mode=required",
//!                     "buffer_path": "./data/data/system-buffer.sqlite3", "since_us": 1762308000000000,
//!                     "reason": "the NAS connection was lost", "epoch": 44, "head_seq": 239,
//!                     "publication_head": 10, "buffer_sets": 2, "buffer_rows": 9,
//!                     "buffer_oldest_us": 1762308001000000, "last_replay_us": null,
//!                     "replayed_to_seq": null, "last_check": "ok" } }
//! ```

use std::convert::Infallible;
use std::sync::Arc;

use hyper::service::{make_service_fn, service_fn};
use hyper::{Body, Method, Request, Response, Server, StatusCode};
use kunlun_common::http_helpers::{json_error_response, json_response, text_response};
use serde_json::json;
use tokio::sync::watch;
use tracing::info;

use crate::db::pool::{DbHealth, DbState};
use crate::log::spool::SpoolStatus;
use crate::log::{LogStatus, WriterState};
use crate::metrics::DataMetrics;
use crate::query::bars::StoreStatus;
use crate::query::{BarStore, InstrumentStore};
use crate::system_store::SystemStore;

/// State shared with the handlers.
#[derive(Debug, Clone)]
pub struct AdminContext {
    /// Database connection state.
    pub health: DbHealth,
    /// K11 listener and writer state.
    pub log: Arc<LogStatus>,
    /// Spool state.
    pub spool: Arc<SpoolStatus>,
    /// Counters.
    pub metrics: Arc<DataMetrics>,
    /// The store of bar queries.
    pub bars: Option<Arc<BarStore>>,
    /// The store of the instrument master queries.
    pub instruments: Option<Arc<InstrumentStore>>,
    /// The system store.
    pub system_store: Option<SystemStore>,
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
                async move { Ok::<_, Infallible>(route(&ctx, &req)) }
            }))
        }
    });
    info!("data.admin: listen addr=\"{local}\"");
    Server::from_tcp(listener)?
        .serve(make)
        .with_graceful_shutdown(async move {
            let _ = stop.wait_for(|s| *s).await;
        })
        .await?;
    Ok(())
}

fn route(ctx: &AdminContext, req: &Request<Body>) -> Response<Body> {
    match (req.method(), req.uri().path()) {
        (&Method::GET, "/health") => text_response(StatusCode::OK, "ok\n"),
        (&Method::GET, "/ready") => ready(ctx),
        (&Method::GET, "/metrics") => metrics(ctx),
        _ => json_error_response(StatusCode::NOT_FOUND, "not found"),
    }
}

fn ready(ctx: &AdminContext) -> Response<Body> {
    let s = ctx.health.status();
    let log = ctx.log.snapshot();
    let db_ready = s.is_ready();
    let ready = db_ready && ctx.log.is_ready();
    let reason = if db_ready {
        ctx.log.not_ready_reason()
    } else {
        s.reason.clone()
    };
    let body = json!({
        "ready": ready,
        "state": s.state,
        "backend": s.backend,
        "target": s.target,
        "reason": reason,
        "since_us": s.since_us,
        "migration": s.migration,
        "ingest": log.ingest,
        "writer": log.writer,
        "spool": ctx.spool.snapshot(),
        "position": position(&ctx.metrics),
        "bars": ctx.bars.as_ref().map(|b| source_json(b.source().as_str(), b.status())),
        "instruments": ctx.instruments.as_ref().map(|i| source_json(i.source().as_str(), i.status())),
        "system_store": ctx.system_store.as_ref().map(SystemStore::snapshot),
    });
    let status = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(status, &body)
}

/// `bars` and `instruments` objects of `/ready`.
fn source_json(source: &str, st: StoreStatus) -> serde_json::Value {
    json!({ "source": source, "ok": st.ok, "schema_version": st.version, "reason": st.reason })
}

/// `position` object of `/ready`.
fn position(m: &DataMetrics) -> serde_json::Value {
    let (inserted, duplicates) = m.position_totals();
    let tables: serde_json::Map<String, serde_json::Value> = m
        .position_by_table()
        .into_iter()
        .map(|(t, ins, dup)| (t.to_string(), json!({ "inserted": ins, "duplicates": dup })))
        .collect();
    json!({
        "payloads": DataMetrics::get(&m.position_payloads),
        "received": DataMetrics::get(&m.position_received),
        "inserted": inserted,
        "duplicates": duplicates,
        "dead_letters": DataMetrics::get(&m.position_dead_letter),
        "tables": tables,
    })
}

fn metrics(ctx: &AdminContext) -> Response<Body> {
    let s = ctx.health.status();
    let connected = matches!(s.state, DbState::Migrating | DbState::Ready);
    let version = |v: Option<i64>| v.unwrap_or(-1);
    let log = &ctx.log;
    let spool = &ctx.spool;
    let as_gauge = |n: usize| i64::try_from(n).unwrap_or(i64::MAX);
    let as_gauge64 = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    let gauges = [
        ("ready", i64::from(s.is_ready() && log.is_ready())),
        ("db_ready", i64::from(s.is_ready())),
        ("db_connected", i64::from(connected)),
        (
            "db_migration_version",
            version(s.migration.as_ref().and_then(|m| m.applied_version())),
        ),
        (
            "db_migration_expected_version",
            version(s.migration.as_ref().and_then(|m| m.expected_version())),
        ),
        ("ingest_listening", i64::from(log.is_listening())),
        ("writer_holding", i64::from(log.writer_state() == WriterState::Holding)),
        ("writer_queue_rows", as_gauge(log.queue_rows())),
        ("writer_queue_capacity_rows", as_gauge(log.queue_capacity_rows())),
        (
            "writer_spooling",
            i64::from(log.writer_state() == WriterState::Spooling),
        ),
        ("spool_enabled", i64::from(spool.enabled())),
        ("spool_bytes", as_gauge64(spool.bytes())),
        ("spool_max_bytes", as_gauge64(spool.max_bytes())),
        ("spool_files", as_gauge64(spool.files())),
        ("spool_full", i64::from(spool.is_full())),
        ("spool_replaying", i64::from(spool.is_replaying())),
    ];
    let mut gauges = gauges.to_vec();
    if let Some(ss) = ctx.system_store.as_ref().map(SystemStore::snapshot) {
        use kunlun_common::system_store::{CheckState, DataStoreMode, NasState};
        gauges.extend([
            ("system_store_enabled", i64::from(ss.enabled)),
            ("system_store_open", i64::from(ss.is_open())),
            (
                "system_store_buffering",
                i64::from(matches!(ss.mode, DataStoreMode::Buffered | DataStoreMode::Replaying)),
            ),
            ("system_store_replaying", i64::from(ss.mode == DataStoreMode::Replaying)),
            ("system_store_nas_up", i64::from(ss.nas == NasState::Up)),
            ("system_store_epoch", as_gauge64(ss.epoch)),
            ("system_store_head_seq", as_gauge64(ss.head_seq)),
            ("system_store_buffer_sets", as_gauge64(ss.buffer_sets)),
            ("system_store_buffer_rows", as_gauge64(ss.buffer_rows)),
            (
                "system_store_check_mismatch",
                i64::from(ss.last_check == Some(CheckState::Mismatch)),
            ),
        ]);
    }
    let text = ctx.metrics.render(&gauges);
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; version=0.0.4")
        .body(Body::from(text))
        .unwrap_or_else(|_| text_response(StatusCode::INTERNAL_SERVER_ERROR, "render failed"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{DbTarget, SqliteLocation};
    use crate::log::spool::{Spool, SpoolSettings};

    fn ctx(dir: &std::path::Path) -> AdminContext {
        let target = DbTarget::sqlite(SqliteLocation::Memory("admin".into())).unwrap();
        let metrics = Arc::new(DataMetrics::default());
        let settings = SpoolSettings {
            dir: dir.join("spool"),
            enabled: true,
            max_bytes: 1 << 20,
        };
        let spool = Spool::open(settings, metrics.clone()).unwrap();
        AdminContext {
            health: DbHealth::new(&target),
            log: LogStatus::new(100),
            spool: spool.status().clone(),
            metrics: metrics.clone(),
            bars: None,
            instruments: None,
            system_store: Some(SystemStore::disabled(metrics)),
        }
    }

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

    #[tokio::test]
    async fn routes_answer() {
        let dir = tempfile::tempdir().unwrap();
        let ctx = ctx(dir.path());
        let resp = route(&ctx, &get("/health"));
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(body(resp).await, "ok\n");

        let resp = route(&ctx, &get("/ready"));
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let v: serde_json::Value = serde_json::from_str(&body(resp).await).unwrap();
        assert_eq!(v["ready"], false);
        assert_eq!(v["state"], "connecting");
        assert_eq!(v["backend"], "sqlite");
        assert_eq!(v["ingest"]["listening"], false);
        assert_eq!(v["writer"]["state"], "stopped");
        assert_eq!(v["writer"]["queue_capacity_rows"], 100);
        assert_eq!(v["spool"]["enabled"], true);
        assert_eq!(v["spool"]["files"], 0);
        assert_eq!(v["spool"]["max_bytes"], 1 << 20);
        assert_eq!(v["spool"]["full"], false);
        assert_eq!(v["spool"]["replaying"], false);
        assert_eq!(v["position"]["inserted"], 0);
        assert_eq!(v["position"]["dead_letters"], 0);
        assert_eq!(v["position"]["tables"]["position_pnl"]["duplicates"], 0);
        assert_eq!(v["position"]["tables"].as_object().unwrap().len(), 7);
        assert_eq!(v["system_store"]["enabled"], false);
        assert_eq!(v["system_store"]["mode"], "starting");

        let resp = route(&ctx, &get("/metrics"));
        assert_eq!(resp.status(), StatusCode::OK);
        let text = body(resp).await;
        assert!(text.contains("kunlun_data_db_ready 0"), "{text}");
        assert!(text.contains("kunlun_data_db_migration_version -1"), "{text}");
        assert!(text.contains("kunlun_data_ingest_listening 0"), "{text}");
        assert!(text.contains("kunlun_data_writer_queue_capacity_rows 100"), "{text}");
        assert!(text.contains("kunlun_data_ingest_received_total 0"), "{text}");
        assert!(text.contains("kunlun_data_spool_enabled 1"), "{text}");
        assert!(text.contains("kunlun_data_spool_max_bytes 1048576"), "{text}");
        assert!(text.contains("kunlun_data_spool_files 0"), "{text}");
        assert!(text.contains("kunlun_data_writer_spooling 0"), "{text}");
        assert!(text.contains("kunlun_data_system_store_enabled 0"), "{text}");
        assert!(
            text.contains("kunlun_data_system_store_requests_total{op=\"write\",result=\"committed\"} 0"),
            "{text}"
        );

        assert_eq!(route(&ctx, &get("/nope")).status(), StatusCode::NOT_FOUND);
        let post = Request::builder()
            .method(Method::POST)
            .uri("/ready")
            .body(Body::empty())
            .unwrap();
        assert_eq!(route(&ctx, &post).status(), StatusCode::NOT_FOUND);
    }
}
