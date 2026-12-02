//! K17 intake end to end: a test client sends `PositionBatch` payloads over the shared listener,
//! the whole service stores them on a SQLite file (target events, the rounds of symbol rows, and
//! the drawdowns of the nodes included), and bad payloads and records go to the dead-letter file
//! while the channel keeps flowing.

mod client;

use std::time::Duration;

use client::{channel, free_addr, http_get, metric, open_sqlite, send, wait_acked, wait_ready};
use kunlun_common::position::PositionBatch;
use kunlun_data::app::{self, DataError, ShutdownReport};
use kunlun_data::config::{DataConfig, DbBackend};
use kunlun_data::log::dead_letter::{read_all, DeadLetterKind, DEAD_LETTER_DIR};
use sqlx::Row;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

fn sqlite_config(dir: &std::path::Path) -> DataConfig {
    let mut cfg = DataConfig::default();
    cfg.data.data_dir = dir.join("data");
    cfg.data.metrics_interval_ms = 0;
    cfg.database.backend = DbBackend::Sqlite;
    cfg.database.sqlite_path = dir.join("db").join("kunlun.sqlite3");
    cfg.database.health_check_interval_ms = 200;
    cfg.ingest.bind = free_addr();
    cfg.admin.bind = free_addr();
    cfg.writer.flush_interval_ms = 20;
    cfg.shutdown.grace_ms = 5_000;
    cfg
}

fn start(cfg: DataConfig) -> (oneshot::Sender<()>, JoinHandle<Result<ShutdownReport, DataError>>) {
    let (tx, rx) = oneshot::channel::<()>();
    let handle = tokio::spawn(app::run(cfg, async move {
        let _ = rx.await;
    }));
    (tx, handle)
}

/// One batch with records of every table and one PnL record with an unknown market code.
fn batch(boot_id: u64, batch_seq: u64, version: u64, day_net: &str) -> PositionBatch {
    let pnl = |level: u8, node: &str, extra: serde_json::Value| {
        let mut v = serde_json::json!({
            "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": level, "node_key": node,
            "version": version, "mark_kind": "none", "carry": "0", "trading": "2000", "day_pnl": "2000",
            "fee": "511", "tax": "0", "day_net": day_net, "realized": "659", "unrealized": "830",
            "cum_realized": "659", "cum_fee": "511", "cum_tax": "0"
        });
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        v
    };
    // The symbol row: 200 bought and 100 sold at 1710 with a fee of 171 on the day, so the round
    // that started on the day has a liquidation cost of (171000 - 171) / 100; its drawdown window
    // started at a P&L to date of 0, and the row's own point (659 + 830) is its high.
    let symbol = pnl(
        3,
        "S|A0010000001|600519|0",
        serde_json::json!({ "fund": "A001", "full_account": "A0010000001",
        "symbol": "600519", "trade_class": 0, "q_open": 0, "qty": 100, "cost": "170170", "avg_cost": "1701.7",
        "avg_px": "1700", "mark": "1710", "mark_kind": "last_trade", "mark_ts_us": 3,
        "round": { "since_day": 20261030, "lc": "1708.290000", "lc_qty": 100, "lc_amt": "171000", "lc_fee": "171",
            "lc_tax": "0", "ended_qty": 0 },
        "drawdown": { "since_day": 20261030, "base": "0", "peak": "1489", "mdd": "340.00", "capital": "1000000" } }),
    );
    let mut sample = symbol.clone();
    sample["as_of_us"] = serde_json::json!(60);
    let v = serde_json::json!({
        "boot_id": boot_id, "service": "position", "batch_seq": batch_seq,
        "fills": [
            { "exec_id": "A20261030000000001", "trading_day": 20261030, "market": 2, "full_account": "A0010000001",
              "fund": "A001", "symbol": "600519", "trade_class": 0, "order_id": 1, "side": 1, "qty": 200,
              "px": "1700.00", "amount": "340000", "fee": "340", "tax": "0", "ch_source": "config", "ccy": "CNY",
              "transact_us": 1, "applied_us": 2, "source": "live" },
            { "exec_id": "A20261030000000002", "trading_day": 20261030, "market": 2, "full_account": "A0010000001",
              "fund": "A001", "symbol": "600519", "trade_class": 0, "order_id": 2, "side": 2, "qty": 100,
              "px": "1710.00", "amount": "171000", "fee": "171", "tax": "0", "ch_source": "config", "ccy": "CNY",
              "transact_us": 3, "applied_us": 4, "source": "live" }
        ],
        "matches": [
            { "close_exec_id": "A20261030000000002", "open_exec_id": "A20261030000000001", "trading_day": 20261030,
              "market": 2, "full_account": "A0010000001", "symbol": "600519", "trade_class": 0, "close_order_id": 2,
              "open_order_id": 1, "open_day": 20261030, "qty": 100, "open_px": "1700", "close_px": "1710",
              "open_fee": "170", "open_tax": "0", "close_fee": "171", "close_tax": "0", "cost": "170170", "realized": "659" }
        ],
        "pnl": [
            pnl(0, "T", serde_json::json!({ "accounts": 1, "drawdown": { "since_day": 20261029, "base": "-25.5",
                "peak": "1489", "mdd": "0", "capital": "1000000" } })),
            symbol,
            pnl(2, "A|A0010000001", serde_json::json!({ "market": 9, "full_account": "A0010000001", "fund": "A001" }))
        ],
        "history": [ { "as_of_us": 60, "trading_day": 20261030, "market": 2, "ccy": "CNY", "level": 0, "node_key": "T",
            "version": version, "mark_kind": "none", "carry": "0", "trading": "2000", "day_pnl": "2000", "fee": "511",
            "tax": "0", "day_net": "1489", "realized": "659", "unrealized": "830", "cum_realized": "659",
            "cum_fee": "511", "cum_tax": "0" }, sample ],
        "marks": [ { "trading_day": 20261030, "market": 2, "symbol": "600519", "mark": "1710", "kind": "last_trade", "ts_us": 3 } ],
        "lots": [ { "trading_day": 20261030, "market": 2, "full_account": "A0010000001", "symbol": "600519",
            "trade_class": 0, "open_exec_id": "A20261030000000001", "open_day": 20261030, "open_order_id": 1,
            "qty": 100, "open_px": "1700", "open_fee": "170", "open_tax": "0", "close_mark": "1710" } ]
    });
    serde_json::from_value(v).unwrap()
}

/// Target events of one target: a client's set and its expiry with the day's totals, and a set
/// with a revision, which breaks the rules.
fn targets(boot_id: u64, batch_seq: u64) -> PositionBatch {
    let v = serde_json::json!({
        "boot_id": boot_id, "service": "position", "batch_seq": batch_seq,
        "target_events": [
            { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
              "rev": 1, "base_rev": 0, "trading_day": 20261030, "action": "set", "side": 1, "amount": "3000000",
              "source": "client", "session_id": 77, "request_id": 12, "note": "\u{5206}\u{4e09}\u{5929}\u{5efa}\u{4ed3}", "ts_us": 1 },
            { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
              "rev": 2, "base_rev": 1, "trading_day": 20261030, "action": "expire", "prev_side": 1,
              "prev_amount": "3000000", "source": "rollover", "ts_us": 2, "day_buy_qty": 1800,
              "day_buy_amt": "3072600.00", "day_sell_qty": 200, "day_sell_amt": "342400.5" },
            { "full_account": "A0010000001", "fund": "A001", "market": 2, "symbol": "600519", "ccy": "CNY",
              "rev": 3, "revision": 1, "base_rev": 2, "trading_day": 20261030, "action": "set", "side": 2,
              "amount": "1", "source": "client", "ts_us": 3 }
        ]
    });
    serde_json::from_value(v).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn position_batches_land_in_their_tables_and_bad_input_is_dead_lettered() {
    let dir = tempfile::tempdir().unwrap();
    let cfg = sqlite_config(dir.path());
    let (ingest, admin, db_file) = (
        cfg.ingest.bind.clone(),
        cfg.admin.bind.clone(),
        cfg.database.sqlite_path.clone(),
    );
    let dead_letter_dir = cfg.data.data_dir.join(DEAD_LETTER_DIR);
    let (stop_tx, handle) = start(cfg);
    wait_ready(&admin, Duration::from_secs(20)).await;
    let ch = channel(&ingest).await;

    send(&ch, batch(7, 1, 100, "1489").encode().unwrap()).await;
    send(&ch, b"\x13not json".to_vec()).await;
    send(&ch, PositionBatch::new(0, "position", 2).encode().unwrap()).await;
    // A resend of the first batch, then newer figures of the same nodes.
    send(&ch, batch(7, 1, 100, "1489").encode().unwrap()).await;
    send(&ch, batch(7, 3, 200, "1500").encode().unwrap()).await;
    // Older figures arriving late change nothing.
    send(&ch, batch(7, 4, 150, "-1").encode().unwrap()).await;
    // Target events, sent twice: stored once.
    send(&ch, targets(7, 5).encode().unwrap()).await;
    send(&ch, targets(7, 6).encode().unwrap()).await;
    wait_acked(&ch, Duration::from_secs(30)).await;

    let (_, body) = http_get(&admin, "/ready").await.unwrap();
    let ready: serde_json::Value = serde_json::from_str(&body).unwrap();
    let pos = &ready["position"];
    assert_eq!(pos["payloads"], 6, "{pos}");
    assert_eq!(pos["received"], 4 * 10 + 2 * 3);
    assert_eq!(pos["tables"]["position_fill"]["inserted"], 2);
    assert_eq!(pos["tables"]["position_fill"]["duplicates"], 6);
    assert_eq!(
        pos["tables"]["position_pnl"]["inserted"], 4,
        "two nodes inserted, then replaced by version 200"
    );
    assert_eq!(pos["tables"]["position_pnl"]["duplicates"], 4);
    assert_eq!(pos["tables"]["position_pnl_history"]["inserted"], 2);
    assert_eq!(pos["tables"]["position_target_event"]["inserted"], 2);
    assert_eq!(pos["tables"]["position_target_event"]["duplicates"], 2);
    assert_eq!(pos["dead_letters"], 8, "two bad payloads and six invalid records");
    let (_, metrics) = http_get(&admin, "/metrics").await.unwrap();
    assert_eq!(metric(&metrics, "position_payloads_total"), Some(6), "{metrics}");
    assert_eq!(metric(&metrics, "ingest_committed_total"), Some(8));
    assert_eq!(metric(&metrics, "log_inserted_total"), Some(0));

    let dead = read_all(&dead_letter_dir).unwrap();
    let reasons: Vec<&str> = dead.iter().map(|d| d.reason.as_str()).collect();
    assert_eq!(
        reasons,
        [
            "invalid_position_row",
            "bad_json",
            "invalid_batch",
            "invalid_position_row",
            "invalid_position_row",
            "invalid_position_row",
            "invalid_position_row",
            "invalid_position_row",
        ]
    );
    assert_eq!(dead[0].kind, DeadLetterKind::PositionPnl);
    assert_eq!(dead[0].item.as_ref().unwrap()["node_key"], "A|A0010000001");
    assert!(dead[0].detail.starts_with("market"), "{}", dead[0].detail);
    assert_eq!(dead[1].kind, DeadLetterKind::Payload);
    assert_eq!(
        (dead[6].kind, dead[7].kind),
        (DeadLetterKind::PositionTargetEvent, DeadLetterKind::PositionTargetEvent)
    );
    assert!(dead[6].detail.starts_with("revision"), "{}", dead[6].detail);
    assert_eq!(dead[6].item.as_ref().unwrap()["rev"], 3);
    stop_tx.send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(20), handle)
        .await
        .unwrap()
        .unwrap()
        .unwrap();

    let db = open_sqlite(&db_file).await;
    for (table, n) in [
        ("position_fill", 2),
        ("position_fifo_match", 1),
        ("position_pnl", 2),
        ("position_pnl_history", 2),
        ("position_mark", 1),
        ("position_lot_eod", 1),
        ("position_target_event", 2),
    ] {
        let got: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(got, n, "{table}");
    }
    let rows =
        sqlx::query("SELECT node_key, version, CAST(day_net AS CHAR) AS day_net FROM position_pnl ORDER BY level")
            .fetch_all(db.pool())
            .await
            .unwrap();
    for r in &rows {
        assert_eq!(r.get::<i64, _>("version"), 200, "{}", r.get::<String, _>("node_key"));
        assert_eq!(r.get::<String, _>("day_net"), "1500");
    }
    let px: String =
        sqlx::query_scalar("SELECT CAST(px AS CHAR) FROM position_fill WHERE exec_id = 'A20261030000000002'")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(px, "1710", "amounts are stored in their shortest exact form");
    // The drawdown of the total and of the symbol row and its sample; the total's sample has none.
    for (table, want) in [
        (
            "position_pnl",
            [
                Some("20261029 -25.5 1489 0 1000000 NULL NULL"),
                Some("20261030 0 1489 340 1000000 NULL NULL"),
            ],
        ),
        (
            "position_pnl_history",
            [None, Some("20261030 0 1489 340 1000000 NULL NULL")],
        ),
    ] {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT level, dd_since_day, dd_base, dd_peak, mdd, mdd_capital, ended_mdd, ended_round_pnl FROM {table} ORDER BY level"
        )))
            .fetch_all(db.pool()).await
            .unwrap();
        let shown: Vec<Option<String>> = rows
            .iter()
            .map(|r| {
                let since = r.get::<Option<i64>, _>("dd_since_day")?;
                let cols = [
                    "dd_base",
                    "dd_peak",
                    "mdd",
                    "mdd_capital",
                    "ended_mdd",
                    "ended_round_pnl",
                ]
                .map(|c| r.get::<Option<String>, _>(c).unwrap_or_else(|| "NULL".into()));
                Some(format!("{since} {}", cols.join(" ")))
            })
            .collect();
        assert_eq!(shown, want.map(|w| w.map(str::to_string)), "{table}");
    }
    // The round of the symbol row and of its sample; the other rows have none.
    for table in ["position_pnl", "position_pnl_history"] {
        let rounds = sqlx::query(sqlx::AssertSqlSafe(format!(
            "SELECT level, round_since_day, lc, lc_qty, lc_amt, lc_fee, lc_tax, ended_lc, ended_qty FROM {table} ORDER BY level"
        )))
            .fetch_all(db.pool()).await
            .unwrap();
        let text = |r: &sqlx::any::AnyRow, c: &str| r.get::<Option<String>, _>(c);
        let int = |r: &sqlx::any::AnyRow, c: &str| r.get::<Option<i64>, _>(c);
        let shown: Vec<_> = rounds
            .iter()
            .map(|r| {
                (
                    int(r, "level"),
                    int(r, "round_since_day"),
                    [
                        text(r, "lc"),
                        text(r, "lc_amt"),
                        text(r, "lc_fee"),
                        text(r, "lc_tax"),
                        text(r, "ended_lc"),
                    ],
                    [int(r, "lc_qty"), int(r, "ended_qty")],
                )
            })
            .collect();
        let some = |s: &str| Some(s.to_string());
        assert_eq!(
            shown,
            vec![
                (Some(0), None, [None, None, None, None, None], [None, None]),
                (
                    Some(3),
                    Some(20261030),
                    [some("1708.29"), some("171000"), some("171"), some("0"), None],
                    [Some(100), Some(0)]
                )
            ],
            "{table}"
        );
    }
    let ended = sqlx::query(
        "SELECT rev, revision, side, prev_side, CAST(prev_amount AS CHAR) AS prev_amount, CAST(day_buy_amt AS CHAR) AS day_buy_amt, \
         CAST(day_sell_amt AS CHAR) AS day_sell_amt, day_buy_qty, session_id, note FROM position_target_event WHERE action = 'expire'"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(
        (
            ended.get::<i64, _>("rev"),
            ended.get::<i64, _>("revision"),
            ended.get::<Option<i64>, _>("side")
        ),
        (2, 0, None)
    );
    assert_eq!(
        (
            ended.get::<Option<i64>, _>("prev_side"),
            ended.get::<String, _>("prev_amount")
        ),
        (Some(1), "3000000".to_string())
    );
    assert_eq!(
        (
            ended.get::<String, _>("day_buy_amt"),
            ended.get::<String, _>("day_sell_amt")
        ),
        ("3072600".to_string(), "342400.5".to_string())
    );
    assert_eq!(
        (
            ended.get::<i64, _>("day_buy_qty"),
            ended.get::<Option<i64>, _>("session_id"),
            ended.get::<Option<String>, _>("note")
        ),
        (1800, None, None)
    );
    let note: String = sqlx::query_scalar("SELECT note FROM position_target_event WHERE action = 'set'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(note, "\u{5206}\u{4e09}\u{5929}\u{5efa}\u{4ed3}");
    db.close().await;
}
