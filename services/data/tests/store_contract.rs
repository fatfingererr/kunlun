//! Store contract on SQLite: every check of `tests/contract` (log, audit, and the position
//! tables) against a fresh named in-memory database with the embedded migrations applied.
//! `tests/mysql.rs` runs the same checks on MySQL.

mod contract;

use kunlun_data::config::{DatabaseConfig, DbBackend};
use kunlun_data::db::migrate;
use kunlun_data::db::pool::{DbHealth, DbPool};
use kunlun_data::db::{DbTarget, SqliteLocation};
use kunlun_data::store::log::{LogStore, SqlLogStore};

async fn sqlite(name: &str) -> DbPool {
    let target = DbTarget::sqlite(SqliteLocation::Memory(format!("contract-{name}"))).unwrap();
    let db = DbPool::open(&target, &DatabaseConfig::default()).await.unwrap();
    migrate::prepare(db.pool(), DbBackend::Sqlite, true).await.unwrap();
    db
}

macro_rules! sqlite_contract {
    ($($name:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                let db = sqlite(stringify!($name)).await;
                contract::$name(&db).await;
                db.close().await;
            }
        )*
    };
}

macro_rules! sqlite_position_contract {
    ($($name:ident),* $(,)?) => {
        $(
            #[tokio::test]
            async fn $name() {
                let db = sqlite(stringify!($name)).await;
                contract::position::$name(&db).await;
                db.close().await;
            }
        )*
    };
}

sqlite_position_contract!(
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

sqlite_contract!(
    batch_insert_round_trips,
    large_batches_are_split_into_statements,
    duplicates_are_skipped_or_rejected,
    truncated_rows_keep_their_text_and_flag,
    unicode_round_trips,
    nulls_round_trip,
    unsigned_values_round_trip,
    purge_deletes_old_rows_in_batches,
);

#[tokio::test]
async fn stores_report_a_transient_error_until_the_database_is_ready() {
    let target = DbTarget::sqlite(SqliteLocation::Memory("contract-not-ready".into())).unwrap();
    let health = DbHealth::new(&target);
    let store = SqlLogStore::new(health.pool_handle(), true);
    let err = store.purge_before(1, 1).await.unwrap_err();
    assert!(err.is_transient(), "{err}");
    assert!(err.to_string().contains("not ready"), "{err}");
}
