//! Store contract: one set of checks that every backend must pass.
//!
//! Each check takes an open, migrated pool, empties both tables first, and exercises
//! `SqlLogStore` and `SqlAuditStore` through their traits. `tests/store_contract.rs` runs them on
//! SQLite in memory; `tests/mysql.rs` runs the same functions on MySQL.

pub mod position;

use kunlun_common::account_id::FullAccount;
use kunlun_common::data_log::LogLevel;
use kunlun_data::config::DbBackend;
use kunlun_data::db::pool::{DbPool, PoolHandle};
use kunlun_data::store::audit::{AuditRow, AuditStore, SqlAuditStore};
use kunlun_data::store::log::{LogRow, LogStore, SqlLogStore};
use kunlun_data::store::{from_db_u32, from_db_u64, InsertOutcome};
use sqlx::{AssertSqlSafe, Row};

const LOG_SELECT: &str =
    "SELECT boot_id, seq, ts_us, received_us, service, instance_id, source, level, text, context, truncated, full_account, session_id, order_id FROM log_event ORDER BY id";
const AUDIT_SELECT: &str =
    "SELECT boot_id, seq, ts_us, received_us, service, kind, full_account, session_id, order_id, detail_json FROM audit_event ORDER BY id";

/// Empty both tables.
pub async fn reset(db: &DbPool) {
    for table in ["log_event", "audit_event"] {
        let sql = match db.backend() {
            DbBackend::MySql => format!("TRUNCATE TABLE {table}"),
            DbBackend::Sqlite => format!("DELETE FROM {table}"),
        };
        sqlx::raw_sql(AssertSqlSafe(sql)).execute(db.pool()).await.unwrap();
    }
}

fn stores(db: &DbPool, dedup: bool) -> (SqlLogStore, SqlAuditStore) {
    let handle = PoolHandle::fixed(db.clone());
    (
        SqlLogStore::new(handle.clone(), dedup),
        SqlAuditStore::new(handle, dedup),
    )
}

fn account() -> FullAccount {
    "A0010000001".parse().unwrap()
}

fn log_row(boot_id: u64, seq: u64) -> LogRow {
    LogRow {
        boot_id,
        seq,
        ts_us: 1_767_600_000_000_000 + (seq % 1_000_000) as i64,
        received_us: 1_767_600_000_500_000,
        service: "account".into(),
        instance_id: None,
        source: "account_order".into(),
        level: LogLevel::Info,
        text: format!("order.accepted seq={seq}"),
        context: None,
        truncated: false,
        full_account: None,
        session_id: None,
        order_id: None,
    }
}

fn audit_row(boot_id: u64, seq: u64) -> AuditRow {
    AuditRow {
        boot_id,
        seq,
        ts_us: 1_767_600_000_000_000 + (seq % 1_000_000) as i64,
        received_us: 1_767_600_000_500_000,
        service: "account".into(),
        kind: "order_accepted".into(),
        full_account: None,
        session_id: None,
        order_id: None,
        detail_json: None,
    }
}

async fn count(db: &DbPool, table: &str) -> i64 {
    sqlx::query_scalar(AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
        .fetch_one(db.pool())
        .await
        .unwrap()
}

async fn fetch_logs(db: &DbPool) -> Vec<LogRow> {
    let rows = sqlx::query(LOG_SELECT).fetch_all(db.pool()).await.unwrap();
    rows.iter()
        .map(|r| LogRow {
            boot_id: from_db_u64(r.get("boot_id")),
            seq: from_db_u64(r.get("seq")),
            ts_us: r.get("ts_us"),
            received_us: r.get("received_us"),
            service: r.get("service"),
            instance_id: r
                .get::<Option<i64>, _>("instance_id")
                .map(|v| from_db_u32(i32::try_from(v).unwrap())),
            source: r.get("source"),
            level: LogLevel::from_u8(u8::try_from(r.get::<i64, _>("level")).unwrap()).unwrap(),
            text: r.get("text"),
            context: r.get("context"),
            truncated: r.get::<i64, _>("truncated") != 0,
            full_account: r.get::<Option<String>, _>("full_account").map(|s| s.parse().unwrap()),
            session_id: r.get::<Option<i64>, _>("session_id").map(from_db_u64),
            order_id: r.get::<Option<i64>, _>("order_id").map(from_db_u64),
        })
        .collect()
}

async fn fetch_audits(db: &DbPool) -> Vec<AuditRow> {
    let rows = sqlx::query(AUDIT_SELECT).fetch_all(db.pool()).await.unwrap();
    rows.iter()
        .map(|r| AuditRow {
            boot_id: from_db_u64(r.get("boot_id")),
            seq: from_db_u64(r.get("seq")),
            ts_us: r.get("ts_us"),
            received_us: r.get("received_us"),
            service: r.get("service"),
            kind: r.get("kind"),
            full_account: r.get::<Option<String>, _>("full_account").map(|s| s.parse().unwrap()),
            session_id: r.get::<Option<i64>, _>("session_id").map(from_db_u64),
            order_id: r.get::<Option<i64>, _>("order_id").map(from_db_u64),
            detail_json: r.get("detail_json"),
        })
        .collect()
}

/// Rows with every field set come back exactly as written.
pub async fn batch_insert_round_trips(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let mut full = log_row(11, 1);
    full.instance_id = Some(3);
    full.level = LogLevel::Fatal;
    full.context = Some("{\"limit\":100}".into());
    full.full_account = Some(account());
    full.session_id = Some(1_793_000_000 << 24);
    full.order_id = Some(100_001);
    let written = vec![full, log_row(11, 2), log_row(12, 1)];
    assert_eq!(
        logs.insert_batch(&written).await.unwrap(),
        InsertOutcome {
            inserted: 3,
            duplicates: 0
        }
    );
    assert_eq!(fetch_logs(db).await, written);

    let mut a = audit_row(11, 3);
    a.full_account = Some(account());
    a.session_id = Some(9);
    a.order_id = Some(100_001);
    a.detail_json = Some("{\"qty\":100,\"side\":\"buy\"}".into());
    let written = vec![a, audit_row(11, 4)];
    assert_eq!(
        audits.insert_batch(&written).await.unwrap(),
        InsertOutcome {
            inserted: 2,
            duplicates: 0
        }
    );
    assert_eq!(fetch_audits(db).await, written);
    // An empty call touches nothing.
    assert_eq!(logs.insert_batch(&[]).await.unwrap(), InsertOutcome::default());
    assert_eq!(audits.insert_batch(&[]).await.unwrap(), InsertOutcome::default());
}

/// More rows than one statement may carry are split into several statements of one call.
pub async fn large_batches_are_split_into_statements(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let rows: Vec<LogRow> = (1..=5_000).map(|s| log_row(21, s)).collect();
    assert!(rows.len() > db.dialect().batch_rows(14));
    assert_eq!(logs.insert_batch(&rows).await.unwrap().inserted, 5_000);
    let rows: Vec<AuditRow> = (1..=3_500).map(|s| audit_row(21, s)).collect();
    assert!(rows.len() > db.dialect().batch_rows(10));
    assert_eq!(audits.insert_batch(&rows).await.unwrap().inserted, 3_500);
    assert_eq!(count(db, "log_event").await, 5_000);
    assert_eq!(count(db, "audit_event").await, 3_500);
    let fetched = fetch_logs(db).await;
    assert_eq!(fetched.first().unwrap().seq, 1);
    assert_eq!(fetched.last().unwrap().seq, 5_000);
}

/// With deduplication on, rows whose (boot_id, seq) is stored are skipped and counted; with it
/// off, such a row rejects the whole call.
pub async fn duplicates_are_skipped_or_rejected(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let first: Vec<LogRow> = (1..=10).map(|s| log_row(31, s)).collect();
    assert_eq!(
        logs.insert_batch(&first).await.unwrap(),
        InsertOutcome {
            inserted: 10,
            duplicates: 0
        }
    );
    let overlap: Vec<LogRow> = (5..=15).map(|s| log_row(31, s)).collect();
    assert_eq!(
        logs.insert_batch(&overlap).await.unwrap(),
        InsertOutcome {
            inserted: 5,
            duplicates: 6
        }
    );
    // The same key twice in one call, and the same seq under another boot_id.
    let mixed = vec![log_row(31, 16), log_row(31, 16), log_row(32, 1)];
    assert_eq!(
        logs.insert_batch(&mixed).await.unwrap(),
        InsertOutcome {
            inserted: 2,
            duplicates: 1
        }
    );
    assert_eq!(count(db, "log_event").await, 17);
    // The tables have separate keys.
    assert_eq!(
        audits
            .insert_batch(&[audit_row(31, 1), audit_row(31, 1)])
            .await
            .unwrap(),
        InsertOutcome {
            inserted: 1,
            duplicates: 1
        }
    );

    let (strict_logs, strict_audits) = stores(db, false);
    let err = strict_logs
        .insert_batch(&[log_row(31, 100), log_row(31, 1)])
        .await
        .unwrap_err();
    assert!(!err.is_transient(), "{err}");
    assert_eq!(
        count(db, "log_event").await,
        17,
        "nothing of the rejected call is stored"
    );
    assert!(fetch_logs(db).await.iter().all(|r| r.seq != 100));
    assert!(!strict_audits
        .insert_batch(&[audit_row(31, 1)])
        .await
        .unwrap_err()
        .is_transient());
    assert_eq!(strict_logs.insert_batch(&[log_row(31, 100)]).await.unwrap().inserted, 1);
}

/// Text cut to the intake limit is stored at full length with its flag.
pub async fn truncated_rows_keep_their_text_and_flag(db: &DbPool) {
    reset(db).await;
    let (logs, _) = stores(db, true);
    // 65,536 bytes: 21,845 three-byte characters plus one ASCII byte.
    let text = format!("{}x", "\u{59d4}".repeat(21_845));
    assert_eq!(text.len(), 65_536);
    let mut cut = log_row(41, 1);
    cut.text = text.clone();
    cut.context = Some(text.clone());
    cut.truncated = true;
    let written = vec![cut, log_row(41, 2)];
    logs.insert_batch(&written).await.unwrap();
    let back = fetch_logs(db).await;
    assert_eq!(back, written);
    assert_eq!(back[0].text.len(), 65_536);
    assert!(back[0].truncated);
    assert!(!back[1].truncated);
}

/// Non-ASCII text survives in every text column, and identifiers compare case-sensitively.
pub async fn unicode_round_trips(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let mut row = log_row(51, 1);
    row.service = "\u{5e33}\u{52d9}".into();
    row.source = "account_\u{59d4}\u{8a17}".into();
    row.text = "\u{59d4}\u{8a17}\u{6210}\u{529f} \u{1f680} caf\u{e9} e\u{301} \"quoted\" \\ end".into();
    row.context = Some("\u{8108}\u{7d61} \u{1f4c8}".into());
    let mut audit = audit_row(51, 2);
    audit.kind = "\u{767b}\u{5165}".into();
    audit.detail_json = Some("{\"note\":\"\u{5099}\u{8a3b} \u{1f512}\"}".into());
    logs.insert_batch(std::slice::from_ref(&row)).await.unwrap();
    audits.insert_batch(std::slice::from_ref(&audit)).await.unwrap();
    assert_eq!(fetch_logs(db).await, vec![row]);
    assert_eq!(fetch_audits(db).await, vec![audit]);

    let mut upper = log_row(51, 3);
    upper.service = "Account".into();
    logs.insert_batch(&[upper]).await.unwrap();
    let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM log_event WHERE service = 'account'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(n, 0, "identifier columns compare case-sensitively");
}

/// Every optional column stores NULL and reads back as `None`.
pub async fn nulls_round_trip(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let row = log_row(61, 1);
    let audit = audit_row(61, 2);
    logs.insert_batch(std::slice::from_ref(&row)).await.unwrap();
    audits.insert_batch(std::slice::from_ref(&audit)).await.unwrap();
    let back = fetch_logs(db).await;
    assert_eq!(back, vec![row]);
    let r = &back[0];
    assert!(
        r.instance_id.is_none()
            && r.context.is_none()
            && r.full_account.is_none()
            && r.session_id.is_none()
            && r.order_id.is_none()
    );
    let back = fetch_audits(db).await;
    assert_eq!(back, vec![audit]);
    assert!(back[0].detail_json.is_none());
    let nulls: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM log_event WHERE instance_id IS NULL AND context IS NULL AND full_account IS NULL AND session_id IS NULL AND order_id IS NULL"
    )
        .fetch_one(db.pool()).await
        .unwrap();
    assert_eq!(nulls, 1);
}

/// Unsigned values round-trip over their whole range; values up to the signed maximum are stored
/// as themselves.
pub async fn unsigned_values_round_trip(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let max_boot = i64::MAX as u64;
    let mut high = log_row(max_boot, u64::MAX);
    high.instance_id = Some(u32::MAX);
    high.session_id = Some(u64::MAX);
    high.order_id = Some(i64::MAX as u64 + 1);
    let mut edge = log_row(max_boot, i64::MAX as u64);
    edge.instance_id = Some(i32::MAX as u32);
    edge.session_id = Some(i64::MAX as u64);
    edge.order_id = Some(0);
    let mut low = log_row(1, 0);
    low.instance_id = Some(0);
    low.session_id = Some(0);
    low.order_id = Some(i64::MAX as u64);
    let written = vec![high, edge, low];
    logs.insert_batch(&written).await.unwrap();
    assert_eq!(fetch_logs(db).await, written);

    let mut a = audit_row(max_boot, u64::MAX);
    a.session_id = Some(u64::MAX);
    a.order_id = Some(i64::MAX as u64);
    audits.insert_batch(std::slice::from_ref(&a)).await.unwrap();
    assert_eq!(fetch_audits(db).await, vec![a]);

    // Stored values: unchanged up to i64::MAX, bit pattern above it.
    let session: i64 = sqlx::query_scalar(AssertSqlSafe(format!(
        "SELECT session_id FROM log_event WHERE seq = {}",
        i64::MAX
    )))
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(session, i64::MAX);
    let session: i64 = sqlx::query_scalar("SELECT session_id FROM log_event WHERE seq = -1")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(session, -1);
    let boot: i64 = sqlx::query_scalar("SELECT MAX(boot_id) FROM log_event")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(boot, i64::MAX);
}

/// Purging deletes the oldest rows below the cutoff, at most `limit` per call.
pub async fn purge_deletes_old_rows_in_batches(db: &DbPool) {
    reset(db).await;
    let (logs, audits) = stores(db, true);
    let mut rows: Vec<LogRow> = (1..=25).map(|s| log_row(71, s)).collect();
    for r in &mut rows {
        r.ts_us = r.seq as i64;
    }
    logs.insert_batch(&rows).await.unwrap();
    let mut deleted = Vec::new();
    loop {
        let n = logs.purge_before(11, 4).await.unwrap();
        deleted.push(n);
        if n < 4 {
            break;
        }
    }
    assert_eq!(deleted, vec![4, 4, 2]);
    let left = fetch_logs(db).await;
    assert_eq!(left.len(), 15);
    assert_eq!(left.first().unwrap().ts_us, 11);
    assert_eq!(logs.purge_before(11, 4).await.unwrap(), 0);

    let mut audit_rows: Vec<AuditRow> = (1..=6).map(|s| audit_row(71, s)).collect();
    for r in &mut audit_rows {
        r.ts_us = r.seq as i64 * 100;
    }
    audits.insert_batch(&audit_rows).await.unwrap();
    assert_eq!(audits.purge_before(350, 10).await.unwrap(), 3);
    assert_eq!(count(db, "audit_event").await, 3);
    assert_eq!(
        count(db, "log_event").await,
        15,
        "purging one table leaves the other alone"
    );
}
