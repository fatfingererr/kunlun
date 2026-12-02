//! MySQL tests: migrations, dialect statements, `db-check`, the store contract (log, audit, and
//! the position tables, including the conditional upserts), spool replay, retention, and the
//! system store (`kunlun_system` tables in the same database: writes, reads, an outage replayed
//! into MySQL) against a real server.
//!
//! Skipped by default. Point `KUNLUN_TEST_MYSQL_URL` at a disposable database (the tests create
//! and empty tables in it), then include the ignored tests:
//!
//! ```text
//! KUNLUN_TEST_MYSQL_URL='mysql://kunlun_test:<password>@<host>:3306/kunlun_test?ssl-mode=required'
//! cargo test -p kunlun-data --test mysql -- --include-ignored mysql
//! ```
//!
//! The tests share the tables, so they run one at a time (`serial`), and each store contract
//! check empties both tables before it starts.

mod contract;
mod retention_check;
mod system_fixture;

use std::sync::Arc;

use kunlun_common::data_log::LogLevel;
use kunlun_data::config::{DatabaseConfig, DbBackend};
use kunlun_data::db::check;
use kunlun_data::db::migrate;
use kunlun_data::db::pool::{DbPool, PoolHandle};
use kunlun_data::db::DbTarget;
use kunlun_data::log::dead_letter::DeadLetterWriter;
use kunlun_data::log::replay::Replayer;
use kunlun_data::log::spool::{encode_rows, Spool, SpoolSettings};
use kunlun_data::log::writer::DbTurn;
use kunlun_data::log::Stores;
use kunlun_data::metrics::DataMetrics;
use kunlun_data::store::log::LogRow;
use serial_test::serial;
use sqlx::AssertSqlSafe;
use tokio::sync::watch;

const URL_VAR: &str = "KUNLUN_TEST_MYSQL_URL";

/// Connected and migrated pool, or `None` when the URL variable is unset.
async fn mysql() -> Option<DbPool> {
    let Ok(url) = std::env::var(URL_VAR) else {
        eprintln!("{URL_VAR} is not set; skipping the MySQL tests");
        return None;
    };
    let target = DbTarget::from_url(&url).expect("valid MySQL URL");
    assert_eq!(target.backend(), DbBackend::MySql);
    let db = DbPool::open(&target, &DatabaseConfig::default())
        .await
        .unwrap_or_else(|e| panic!("connect {}: {}", target.redacted(), e.describe(DbBackend::MySql)));
    migrate::prepare(db.pool(), DbBackend::MySql, true).await.unwrap();
    Some(db)
}

mod mysql_store_contract {
    use super::*;

    macro_rules! mysql_contract {
        ($($name:ident),* $(,)?) => {
            $(
                #[tokio::test]
                #[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
                #[serial]
                async fn $name() {
                    let Some(db) = mysql().await else {
                        return;
                    };
                    contract::$name(&db).await;
                    contract::reset(&db).await;
                    db.close().await;
                }
            )*
        };
    }

    mysql_contract!(
        batch_insert_round_trips,
        large_batches_are_split_into_statements,
        duplicates_are_skipped_or_rejected,
        truncated_rows_keep_their_text_and_flag,
        unicode_round_trips,
        nulls_round_trip,
        unsigned_values_round_trip,
        purge_deletes_old_rows_in_batches,
    );
}

mod mysql_position_contract {
    use super::*;

    macro_rules! mysql_position_contract {
        ($($name:ident),* $(,)?) => {
            $(
                #[tokio::test]
                #[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
                #[serial]
                async fn $name() {
                    let Some(db) = mysql().await else {
                        return;
                    };
                    contract::position::$name(&db).await;
                    contract::position::reset(&db).await;
                    db.close().await;
                }
            )*
        };
    }

    mysql_position_contract!(
        position_rows_round_trip_and_resends_are_duplicates,
        pnl_nodes_keep_the_newest_version,
        marks_keep_the_newest_time,
        amounts_keep_every_decimal,
        symbol_rows_keep_their_round,
        running_rounds_reconcile_with_the_fifo_matches,
        pnl_rows_keep_their_drawdown,
        pnl_rows_keep_their_day_summary,
        drawdown_columns_reconcile_with_the_closes,
        history_purge_deletes_old_samples,
        spooled_position_rows_land_like_direct_writes,
        target_events_keep_every_revision_and_read_back_exactly,
        fill_history_pages_follow_the_account_symbol_and_cursor,
        fund_days_pages_complete_the_days_without_a_summary,
        account_days_pages_complete_the_days_from_the_accounts_own_rows,
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
#[serial]
async fn mysql_retention_purges_in_batches_while_inserts_keep_flowing() {
    let Some(db) = mysql().await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let report = retention_check::purge_while_inserting(&db, dir.path()).await;
    assert!(!report.vacuumed, "InnoDB reuses freed space; no vacuum step");
    retention_check::reset(&db).await;
    db.close().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
#[serial]
async fn mysql_spool_replay_lands_exactly_once() {
    let Some(db) = mysql().await else {
        return;
    };
    retention_check::reset(&db).await;
    let dir = tempfile::tempdir().unwrap();
    let metrics = Arc::new(DataMetrics::default());
    let spool = Spool::open(
        SpoolSettings {
            dir: dir.path().join("spool"),
            enabled: true,
            max_bytes: 1 << 30,
        },
        metrics.clone(),
    )
    .unwrap();
    let rows: Vec<LogRow> = (1..=5_000u64)
        .map(|seq| LogRow {
            boot_id: 99,
            seq,
            ts_us: 1_767_600_000_000_000 + seq as i64,
            received_us: 1_767_600_000_500_000,
            service: "account".into(),
            instance_id: None,
            source: "account_order".into(),
            level: LogLevel::Info,
            text: format!("spooled seq={seq} \u{59d4}\u{8a17}"),
            context: None,
            truncated: false,
            full_account: None,
            session_id: Some(u64::MAX),
            order_id: Some(seq),
        })
        .collect();
    // The same rows twice (as after a resend): the second copy turns into duplicates.
    for _ in 0..2 {
        let lines = encode_rows(&rows, &[]).unwrap();
        spool.append_blocking(&lines, rows.len() as u64).unwrap();
        spool.seal();
    }
    let stores = Stores::sql(PoolHandle::fixed(db.clone()), true);
    let dead_letter = Arc::new(DeadLetterWriter::new(dir.path().join("dead-letter")));
    let (_ready, ready_rx) = watch::channel(true);
    let mut replayer = Replayer::new(
        spool.clone(),
        stores,
        DbTurn::default(),
        dead_letter,
        ready_rx,
        1_000,
        metrics.clone(),
    );
    let (_stop, mut stop) = watch::channel(false);
    assert_eq!(replayer.pass(&mut stop).await, Ok(true));
    assert_eq!(spool.status().files(), 0);
    assert_eq!(DataMetrics::get(&metrics.log_inserted), 5_000);
    assert_eq!(DataMetrics::get(&metrics.log_duplicates), 5_000);
    let (n, distinct, max_session): (i64, i64, i64) =
        sqlx::query_as("SELECT COUNT(*), COUNT(DISTINCT seq), MAX(session_id) FROM log_event WHERE boot_id = 99")
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(
        (n, distinct, max_session),
        (5_000, 5_000, -1),
        "u64::MAX keeps its bit pattern"
    );
    retention_check::reset(&db).await;
    db.close().await;
}

#[tokio::test]
#[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
#[serial]
async fn mysql_migrations_dialect_and_db_check() {
    let Ok(url) = std::env::var(URL_VAR) else {
        eprintln!("{URL_VAR} is not set; skipping the MySQL tests");
        return;
    };
    let target = DbTarget::from_url(&url).expect("valid MySQL URL");
    assert_eq!(target.backend(), DbBackend::MySql);
    let cfg = DatabaseConfig::default();
    let db = DbPool::open(&target, &cfg)
        .await
        .unwrap_or_else(|e| panic!("connect {}: {}", target.redacted(), e.describe(DbBackend::MySql)));

    // Migrations apply, are idempotent, and pass the verify-only check.
    let status = migrate::prepare(db.pool(), DbBackend::MySql, true).await.unwrap();
    assert!(status.is_current(), "{}", status.summary());
    assert_eq!(status.applied, status.expected);
    assert_eq!(
        migrate::prepare(db.pool(), DbBackend::MySql, true).await.unwrap(),
        status
    );
    assert_eq!(
        migrate::prepare(db.pool(), DbBackend::MySql, false).await.unwrap(),
        status
    );
    for table in ["log_event", "audit_event"]
        .into_iter()
        .chain(kunlun_data::store::position::TABLES)
    {
        let n: i64 = sqlx::query_scalar(db.dialect().table_exists_sql())
            .bind(table)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(n, 1, "{table}");
    }
    // The target table has the collations of the other position tables.
    let table_collation =
        "SELECT TABLE_COLLATION FROM information_schema.TABLES WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ?";
    for table in ["position_fill", "position_target_event"] {
        let c: String = sqlx::query_scalar(table_collation)
            .bind(table)
            .fetch_one(db.pool())
            .await
            .unwrap();
        assert_eq!(c, "utf8mb4_0900_ai_ci", "{table}");
    }
    let c: String = sqlx
        ::query_scalar(
            "SELECT COLLATION_NAME FROM information_schema.COLUMNS WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = 'position_target_event' AND COLUMN_NAME = 'full_account'"
        )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(c, "utf8mb4_bin");
    // Both PnL tables have the round columns of the symbol rows, the drawdown columns, and the
    // day summary columns, nullable.
    let column_type = "SELECT CAST(CONCAT(COLUMN_TYPE, ' ', IS_NULLABLE) AS CHAR) FROM information_schema.COLUMNS \
         WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND COLUMN_NAME = ?";
    for table in ["position_pnl", "position_pnl_history"] {
        for (column, want) in [
            ("round_since_day", "int YES"),
            ("lc", "decimal(38,10) YES"),
            ("lc_qty", "bigint YES"),
            ("lc_amt", "decimal(38,10) YES"),
            ("lc_fee", "decimal(38,10) YES"),
            ("lc_tax", "decimal(38,10) YES"),
            ("ended_lc", "decimal(38,10) YES"),
            ("ended_qty", "bigint YES"),
            ("dd_since_day", "int YES"),
            ("dd_base", "decimal(38,10) YES"),
            ("dd_peak", "decimal(38,10) YES"),
            ("mdd", "decimal(38,10) YES"),
            ("mdd_capital", "decimal(38,10) YES"),
            ("ended_mdd", "decimal(38,10) YES"),
            ("ended_round_pnl", "decimal(38,10) YES"),
            ("market_value", "decimal(38,10) YES"),
            ("cash_transfers", "decimal(38,10) YES"),
            ("cash_flows", "decimal(38,10) YES"),
            ("cash", "decimal(38,10) YES"),
            ("intraday_realized", "decimal(38,10) YES"),
            ("intraday_unrealized", "decimal(38,10) YES"),
            ("intraday_partial", "smallint YES"),
            ("session_open", "smallint YES"),
        ] {
            let t: String = sqlx::query_scalar(column_type)
                .bind(table)
                .bind(column)
                .fetch_one(db.pool())
                .await
                .unwrap();
            assert_eq!(t, want, "{table}.{column}");
        }
    }

    // Dialect statements run on the real schema.
    sqlx::raw_sql("TRUNCATE TABLE log_event")
        .execute(db.pool())
        .await
        .unwrap();
    let insert = format!(
        "{} INTO log_event (boot_id, seq, ts_us, received_us, service, source, level, text) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        db.dialect().insert_ignore()
    );
    for (seq, ts) in [(1_i64, 100_i64), (2, 200), (1, 300)] {
        sqlx::query(AssertSqlSafe(insert.clone()))
            .bind(7_i64)
            .bind(seq)
            .bind(ts)
            .bind(ts)
            .bind("account")
            .bind("account_order")
            .bind(2_i16)
            .bind("text")
            .execute(db.pool())
            .await
            .unwrap();
    }
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 2, "the duplicate (boot_id, seq) is skipped");
    let purged = sqlx::query(AssertSqlSafe(db.dialect().purge_sql("log_event")))
        .bind(150_i64)
        .bind(10_i64)
        .execute(db.pool())
        .await
        .unwrap()
        .rows_affected();
    assert_eq!(purged, 1);
    // Identifier columns compare case-sensitively, as on SQLite.
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event WHERE service = 'ACCOUNT'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0);
    sqlx::raw_sql("TRUNCATE TABLE log_event")
        .execute(db.pool())
        .await
        .unwrap();
    db.close().await;

    // db-check sees a usable database.
    let report = check::run_with(&target, &cfg).await;
    eprintln!("{}", report.render());
    assert!(report.ok, "{}", report.render());
    for item in [
        "server_version",
        "character_set_server",
        "collation_server",
        "time_zone",
        "require_secure_transport",
        "tls",
    ] {
        assert!(report.get(item).is_some(), "{item} missing:\n{}", report.render());
    }
    assert!(
        report.get("migrations").unwrap().starts_with("current"),
        "{}",
        report.render()
    );
}

mod mysql_system_store {
    use std::time::Duration;

    use kunlun_common::data_query::system::{
        AuditPage, AuditQuery, DigestAnswer, DigestQuery, PublicationAnswer, PublicationQuery, SystemStatePage,
        SystemStateQuery,
    };
    use kunlun_common::data_query::DataQuery;
    use kunlun_common::directory::DirectoryView;
    use kunlun_common::position::FundScope;
    use kunlun_common::system_store::{CheckState, DataStoreMode, Durability};
    use kunlun_data::system_store::sql;
    use kunlun_db::pool::PoolHandle;
    use tokio::sync::watch;

    use super::system_fixture::*;
    use super::*;

    async fn empty(db: &DbPool) {
        let mut c = db.pool().acquire().await.unwrap();
        sql::clear_buffer(&mut c).await.unwrap();
    }

    #[tokio::test]
    #[ignore = "needs a MySQL server; set KUNLUN_TEST_MYSQL_URL and pass --include-ignored"]
    #[serial]
    async fn system_store_writes_reads_and_replays_on_mysql() {
        let Ok(url) = std::env::var(URL_VAR) else {
            eprintln!("{URL_VAR} is not set; skipping the MySQL tests");
            return;
        };
        let target = DbTarget::from_url(&url).expect("valid MySQL URL");
        let nas = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
        let migrated = kunlun_db::migrate::prepare(
            nas.pool(),
            DbBackend::MySql,
            &kunlun_system_schema::migrations::schema(),
            true,
        )
        .await
        .unwrap();
        assert!(migrated.is_current(), "{}", migrated.summary());
        empty(&nas).await;
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = watch::channel(Some(nas.clone()));
        let (store, rt) = nas_store(dir.path(), PoolHandle::watching(rx), settings(dir.path()));
        let wait = Duration::from_secs(20);
        wait_mode(&store, DataStoreMode::Direct, wait).await;
        assert_eq!(open(&store, "mysql").await.epoch, 1);
        assert_eq!(
            write(&store, &first(1)).await.stored().unwrap().durable,
            Durability::Nas
        );
        // A resend and a database refusal.
        assert_eq!(
            write(&store, &first(1)).await.stored().unwrap().durable,
            Durability::Nas
        );
        let mut bad = third(1, 10);
        bad.inserts.get_mut("ledger_txn").unwrap()[0].insert("txn_uid".into(), serde_json::json!(txn_uid(1)));
        assert!(
            matches!(write(&store, &bad).await, kunlun_common::system_store::WriteReply::Rejected(r) if r.code == 9203)
        );

        // Types survive MySQL: booleans, JSON, NULLs, decimals (DECIMAL(38,10) read in their
        // shortest form), the reserved column names.
        let p: SystemStatePage = ask(
            &store,
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "sys_user".into(),
                cursor: None,
                limit: 0,
                as_of_seq: None,
            }),
        )
        .await;
        assert_eq!(
            (p.rows.len(), p.rows[1]["must_change_password"].clone(), p.complete),
            (2, serde_json::json!(true), true)
        );
        let p: SystemStatePage = ask(
            &store,
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "bank_lot".into(),
                cursor: None,
                limit: 0,
                as_of_seq: None,
            }),
        )
        .await;
        assert_eq!(p.rows[0]["px"], "1500");
        let p: SystemStatePage = ask(
            &store,
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "sys_fund".into(),
                cursor: Some(r#"["B001"]"#.into()),
                limit: 0,
                as_of_seq: None,
            }),
        )
        .await;
        assert_eq!(
            p.rows.iter().map(|r| r["code"].clone()).collect::<Vec<_>>(),
            [serde_json::json!(B2)]
        );
        let a: AuditPage = ask(
            &store,
            DataQuery::SystemAudit(AuditQuery {
                request_id: 2,
                funds: FundScope::All,
                actor: None,
                op: None,
                from_us: None,
                to_us: None,
                cursor: None,
                limit: 0,
            }),
        )
        .await;
        assert_eq!(
            a.rows[0].after,
            Some(serde_json::json!({"status": "suspended", "version": 2}))
        );
        let a: PublicationAnswer = ask(
            &store,
            DataQuery::SystemPublication(PublicationQuery {
                request_id: 3,
                generation: 1,
                views: vec![DirectoryView::Auth],
            }),
        )
        .await;
        assert_eq!((a.pushes.len(), a.acks.len()), (1, 1));
        assert_eq!(a.pushes[0], auth_push(1));
        let d: DigestAnswer = ask(&store, DataQuery::SystemDigest(DigestQuery { request_id: 4 })).await;
        assert!(
            d.balances
                .iter()
                .any(|b| b.holder.to_string() == "B:B002" && b.sum_qty == Some(3_000_000)),
            "{d:?}"
        );

        // An outage: buffered, then replayed into MySQL in order and checked.
        tx.send_replace(None);
        wait_mode(&store, DataStoreMode::Buffered, wait).await;
        assert_eq!(
            write(&store, &second(1, 10)).await.stored().unwrap().durable,
            Durability::Buffer
        );
        assert_eq!(
            write(&store, &third(1, 13)).await.stored().unwrap().durable,
            Durability::Buffer
        );
        assert_eq!(
            write(&store, &fourth(1, 16)).await.stored().unwrap().durable,
            Durability::Buffer
        );
        tx.send_replace(Some(nas.clone()));
        wait_mode(&store, DataStoreMode::Direct, wait).await;
        assert_eq!(status(&store).await.last_check, Some(CheckState::Ok));
        let v: i64 = sqlx::query_scalar("SELECT version FROM sys_account")
            .fetch_one(nas.pool())
            .await
            .unwrap();
        assert_eq!(v, 3);
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM sys_user_fund")
            .fetch_one(nas.pool())
            .await
            .unwrap();
        assert_eq!(n, 1);
        // The cost basis and the (negative) transfer PnL replayed into DECIMAL(38,10) columns.
        let column_type = "SELECT CAST(CONCAT(COLUMN_TYPE, ' ', IS_NULLABLE) AS CHAR) FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = DATABASE() AND TABLE_NAME = ? AND COLUMN_NAME = ?";
        for (table, column) in [
            ("ledger_txn", "basis_px"),
            ("ledger_event", "transfer_pnl"),
            ("ledger_txn_state", "transfer_pnl"),
        ] {
            let t: String = sqlx::query_scalar(column_type)
                .bind(table)
                .bind(column)
                .fetch_one(nas.pool())
                .await
                .unwrap();
            assert_eq!(t, "decimal(38,10) YES", "{table}.{column}");
        }
        let basis: Option<String> =
            sqlx::query_scalar("SELECT CAST(basis_px AS CHAR) FROM ledger_txn WHERE txn_seq = 4")
                .fetch_one(nas.pool())
                .await
                .unwrap();
        let pnl: Option<String> =
            sqlx::query_scalar("SELECT CAST(transfer_pnl AS CHAR) FROM ledger_event WHERE event_seq = 5")
                .fetch_one(nas.pool())
                .await
                .unwrap();
        let state_pnl: Option<String> =
            sqlx::query_scalar("SELECT CAST(transfer_pnl AS CHAR) FROM ledger_txn_state WHERE last_event_seq = 5")
                .fetch_one(nas.pool())
                .await
                .unwrap();
        assert_eq!(
            (basis.as_deref(), pnl.as_deref(), state_pnl.as_deref()),
            (
                Some("1499.9975000000"),
                Some("-1250.0000000000"),
                Some("-1250.0000000000")
            )
        );
        let p: SystemStatePage = ask(
            &store,
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "ledger_event".into(),
                cursor: None,
                limit: 0,
                as_of_seq: None,
            }),
        )
        .await;
        let applied = p.rows.iter().find(|r| r["event_seq"] == 5).unwrap();
        assert_eq!(applied["transfer_pnl"], "-1250", "read back in its shortest form");
        let p: SystemStatePage = ask(
            &store,
            DataQuery::SystemState(SystemStateQuery {
                request_id: 1,
                table: "ledger_txn_state".into(),
                cursor: None,
                limit: 0,
                as_of_seq: None,
            }),
        )
        .await;
        let state = p.rows.iter().find(|r| r["last_event_seq"] == 5).unwrap();
        assert_eq!(state["transfer_pnl"], "-1250", "the state's too");
        rt.close(Duration::from_secs(5)).await;
        empty(&nas).await;
        nas.close().await;
    }
}
