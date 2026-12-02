//! The service with its store: a killed service starts again with every subscription and the
//! bars it had, fetches at once without waiting for a subscriber, and pushes nothing it already
//! pushed; with the primary database away the service runs on the local buffer and replays it.
//! The source is scripted (synthetic answers of the K-line endpoint).

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use common::*;
use kunlun_common::quote::sub::ControlOp;
use kunlun_db::pool::{DbPool, PoolHandle};
use kunlun_db::{DbBackend, DbTarget};
use kunlun_quote::config::QUOTE_DB;
use kunlun_quote::core::clock::Clock;
use kunlun_quote::markets::cna::source::scripted::ScriptedBars;
use kunlun_quote::store::{schema, sql, Primary};
use tokio::sync::watch;

fn source(clock: &Clock) -> Arc<ScriptedBars> {
    Arc::new(ScriptedBars::new(clock.clone(), synthetic))
}

async fn metric(admin: std::net::SocketAddr, needle: &str) -> bool {
    get(admin, "/metrics").await.1.contains(needle)
}

/// Kill -9 and start again: subscriptions come back from the store, fetching resumes at once
/// asking only for the missing bars, and no bar is pushed twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_killed_service_resumes_without_pushing_again() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path());
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let mut first = Killable::start(cfg.clone(), clock.clone(), source(&clock));
    let mut raw = Raw::connect(first.listener);
    let ack = raw
        .control(
            "order-cna",
            1,
            ControlOp::Sync,
            vec![item("600519", None), item("000001", None)],
        )
        .await;
    assert_eq!(ack.active, vec![sym("000001"), sym("600519")]);
    let mut seen: BTreeSet<(String, i64, u32, bool)> = BTreeSet::new();
    while seen.iter().map(|k| k.0.clone()).collect::<BTreeSet<_>>().len() < 2 {
        seen.extend(bar_keys(&raw.next_push().await.events));
    }
    assert_eq!(seen.len(), 96, "48 bars of each symbol");
    let admin = first.admin;
    eventually("the bars to be stored", || async move {
        metric(
            admin,
            "kunlun_quote_db_writes_total{kind=\"bars\",target=\"primary\"} 2",
        )
        .await
    })
    .await;
    eventually("the subscriptions to be stored", || async move {
        metric(
            admin,
            "kunlun_quote_db_writes_total{kind=\"subscriptions\",target=\"primary\"} 1",
        )
        .await
    })
    .await;
    first.kill();
    drop(raw);
    // Bars of an older day, stored but beyond what the next start keeps in memory.
    let old_day: Vec<i64> = (0..3).map(|i| sh(2026, 10, 29, 14, 50, 0) + i * P).collect();
    {
        let c = cfg.database.connection();
        let pool = DbPool::open_existing(&DbTarget::from_config(&c).unwrap(), &c)
            .await
            .unwrap();
        let mut conn = pool.pool().acquire().await.unwrap();
        for end in &old_day {
            let bar = kunlun_common::quote::cna::CnaBar {
                bar_end_us: *end,
                open: "9.00".into(),
                high: "9.10".into(),
                low: "8.90".into(),
                close: "9.05".into(),
                volume: 7,
                is_final: true,
                rev: 2,
            };
            let row = kunlun_quote::store::rows::BarRow {
                symbol: "600519".into(),
                period_s: 300,
                trading_day: 20261029,
                bar,
                source: "scripted".into(),
                first_seen_us: *end,
                updated_us: *end,
            };
            sql::upsert_bar(&mut conn, pool.dialect(), &row).await.unwrap();
        }
        drop(conn);
        pool.close().await;
    }

    // The next start, before any subscriber reconnects.
    let svc = start(cfg.clone(), clock.clone(), source(&clock)).await;
    let subs = get_json(svc.admin, "/admin/subscriptions").await;
    let me = subs["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "order-cna")
        .unwrap()
        .clone();
    assert_eq!(
        (me["count"].clone(), me["online"].clone()),
        (serde_json::json!(2), serde_json::json!(false)),
        "restored, offline until it reconnects"
    );
    let sched = get_json(svc.admin, "/admin/schedule").await;
    assert_eq!(sched["active"], 2);
    let src = svc.source.clone();
    eventually("fetching to resume without a subscriber", || {
        let src = src.clone();
        async move { !src.calls_for("600519").is_empty() && !src.calls_for("000001").is_empty() }
    })
    .await;
    for s in ["600519", "000001"] {
        let datalen = svc.source.calls_for(s)[0].req.datalen;
        assert!(
            datalen < 48,
            "{s}: only the missing bars are asked for (datalen {datalen})"
        );
    }
    // The stored bars seeded memory: the fetched ones are all known.
    let a = svc.admin;
    eventually("both first fetches to be applied", || async move {
        metric(a, "kunlun_quote_fetch_total{market=\"cna\",outcome=\"ok\"} 2").await
    })
    .await;
    let (_, metrics) = get(svc.admin, "/metrics").await;
    assert!(metrics.contains("kunlun_quote_bars_new_total 0"), "{metrics}");
    assert!(metrics.contains("kunlun_quote_bars_changed_total 0"), "{metrics}");
    let bars = get_json(svc.admin, "/admin/bars?symbol=600519&day=20261102").await;
    assert_eq!(
        bars["bars"].as_array().unwrap().len(),
        7,
        "today's bars came back from the store"
    );
    // The subscriber reconnects (a new instance) from the newest bar it had: nothing new.
    let newest = seen.iter().filter(|k| k.0 == "600519").map(|k| k.1).max().unwrap();
    let mut raw = Raw::connect(svc.listener);
    let ack = raw
        .control(
            "order-cna",
            2,
            ControlOp::Sync,
            vec![item("600519", Some(newest - P)), item("000001", Some(newest))],
        )
        .await;
    assert!(ack.removed.is_empty());
    let catch_up = bar_keys(&ack.catch_up);
    assert_eq!(catch_up.len(), 1, "only the bar after since");
    assert!(
        seen.contains(&catch_up[0]),
        "with the revision it already had: {:?}",
        catch_up[0]
    );
    // Nothing is pushed: the next round is minutes away and the first fetches changed nothing.
    tokio::time::sleep(std::time::Duration::from_millis(800)).await;
    while let Ok(batch) = raw.pushes.try_recv() {
        assert!(
            bar_keys(&batch.events).is_empty(),
            "no push of bars already pushed: {:?}",
            batch.events
        );
    }
    let subs = get_json(svc.admin, "/admin/subscriptions").await;
    let me = subs["subscribers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["name"] == "order-cna")
        .unwrap()
        .clone();
    assert_eq!(me["online"], true);
    // A catch-up older than memory is completed from the store, oldest first.
    let ack = raw
        .control(
            "position",
            1,
            ControlOp::Add,
            vec![item("600519", Some(old_day[0] - P))],
        )
        .await;
    let keys = bar_keys(&ack.catch_up);
    assert_eq!(
        keys[..3].iter().map(|k| (k.1, k.2)).collect::<Vec<_>>(),
        old_day.iter().map(|e| (*e, 2)).collect::<Vec<_>>(),
        "the stored bars with their revision"
    );
    assert_eq!(
        keys.len(),
        3 + 48,
        "then the previous trading day and today from memory"
    );
    assert!(!ack.truncated);
    svc.stop().await;
}

/// MySQL away at start: the service starts on the local buffer, pushes go on, and the buffer is
/// replayed once MySQL is back.
#[tokio::test]
async fn pushes_go_on_while_the_primary_is_away() {
    let dir = tempfile::tempdir().unwrap();
    let mut cfg = config(dir.path());
    cfg.database.buffer.buffer_after_ms = 200;
    let pcfg = kunlun_db::DatabaseConfig {
        backend: DbBackend::Sqlite,
        sqlite_path: dir.path().join("primary.sqlite3"),
        ..kunlun_db::DatabaseConfig::default()
    };
    let pool = DbPool::open(&DbTarget::from_config(&pcfg).unwrap().with_names(&QUOTE_DB), &pcfg)
        .await
        .unwrap();
    kunlun_db::migrate::prepare(
        pool.pool(),
        DbBackend::Sqlite,
        &schema::schema("_quote_migrations"),
        true,
    )
    .await
    .unwrap();
    let (switch, rx) = watch::channel(None);
    let clock = Clock::starting_at(sh(2026, 11, 2, 10, 1, 0));
    let svc = start_with_primary(
        cfg,
        clock.clone(),
        source(&clock),
        Primary::Remote(PoolHandle::watching(rx)),
    )
    .await;
    let db = get_json(svc.admin, "/admin/db").await;
    assert_eq!(
        (db["backend"].clone(), db["mode"].clone()),
        (serde_json::json!("mysql"), serde_json::json!("buffer"))
    );
    assert_eq!(
        get_json(svc.admin, "/ready").await["ready"],
        true,
        "buffering is a working store"
    );
    let mut raw = Raw::connect(svc.listener);
    raw.control("gateway", 1, ControlOp::Sync, vec![item("600519", None)])
        .await;
    let pushed = bar_keys(&raw.next_push().await.events);
    assert_eq!(pushed.len(), 48, "the push did not wait for the store");
    let a = svc.admin;
    eventually("the bars in the buffer", || async move {
        metric(a, "kunlun_quote_db_writes_total{kind=\"bars\",target=\"buffer\"} 1").await
    })
    .await;
    assert!(metric(a, "kunlun_quote_db_mode{mode=\"buffer\"} 1").await);
    // MySQL is back.
    switch.send_replace(Some(pool.clone()));
    eventually("the replay", || async move {
        get_json(a, "/admin/db").await["mode"] == "mysql"
    })
    .await;
    let mut c = pool.pool().acquire().await.unwrap();
    let subs = sql::subscriptions(&mut c).await.unwrap();
    assert_eq!(
        subs.iter()
            .map(|r| (r.subscriber.as_str(), r.symbol.as_str()))
            .collect::<Vec<_>>(),
        [("gateway", "600519")]
    );
    assert_eq!(sql::bars_from_day(&mut c, "600519", 300, 0).await.unwrap().len(), 48);
    drop(c);
    assert!(
        !metric(a, "kunlun_quote_db_replayed_rows_total 0\n").await,
        "rows were replayed"
    );
    let report = svc.stop().await;
    assert!(report.store_flushed);
    pool.close().await;
}
