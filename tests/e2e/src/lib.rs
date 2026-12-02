//! Kunlun end-to-end test harness.
//!
//! Each test generates service configurations in a temporary directory using dynamically
//! allocated ports, starts the actual data, system, account, dispatch, reply, and order binaries
//! (and gateway, and kunlun-quote on its file source, when needed), then submits orders over the client protocol through direct DMA
//! or gateway TLS and checks reports, account state, and the audit records stored by data
//! (SQLite in the temporary directory).
//!
//! | Module | Purpose |
//! |---|---|
//! | [`cluster`] | Build and locate binaries, generate configuration, manage processes, await readiness, and query account administration |
//! | [`client`] | Test client for login, new/cancel/replace orders, downlink collection, and conditional waits |
//! | [`fake_quote`] | Stand-in quote service (control and push protocol on loopback) whose bars the test decides |
//! | [`fake_exchange`] | Stand-in exchange sites (the SSE holiday list and notices, the SZSE month calendar over HTTP on loopback) whose publications the test decides |
//!
//! With [`ClusterOptions::manager`], kunlun-system runs its store (through the cluster's
//! kunlun-data) and its manager listener, and the gateway relays manager-app connections to it;
//! [`Cluster::manager_client`] logs in with `kunlun-manager-client` and
//! [`Cluster::system_rows`] reads what kunlun-data stored. With [`ClusterOptions::launcher_data`],
//! kunlun-system's launcher starts kunlun-data and starts it again after a crash
//! ([`Cluster::crash_launched_data`]); with [`ClusterOptions::emergency`], kunlun-system keeps its
//! emergency journal ([`Cluster::emergency_journal`]).
//!
//! With [`ClusterOptions::offhours_queue`], account's off-hours queue reads its time from a file
//! the test writes ([`Cluster::set_queue_clock`]), so a test moves the queue from queueing to its
//! release while the other services keep the system clock.
//!
//! With [`ClusterOptions::calendar`], kunlun-quote keeps its trading calendar, crawled from
//! [`fake_exchange`] ([`Cluster::quote_post`] runs `POST /admin/calendar/check`), and account's
//! off-hours queue follows it over K30 (order too, over K19, with [`CalendarOptions::order`]);
//! [`Cluster::calendar_dir`] is where each service caches it.
//!
//! kunlun-position keeps the clients' trading targets unless [`ClusterOptions::position_targets`]
//! is off; with [`ClusterOptions::position_all_day_cna`], every day is an A-share trading day
//! without sessions for it, so the target day of a change is the Shanghai date at any time.
//!
//! With [`ClusterOptions::risk`], account runs its risk engine with the modes of
//! [`RiskOptions`]: the risk day starts with the directory's publication, its baseline comes from
//! kunlun-system (which reads kunlun-position), and the manager's `risk.*` settings reach the
//! engine with `risk` publications. [`Cluster::set_risk`] changes the engine for account's next
//! start, so a test can fund an account before the baseline is taken; with
//! [`ClusterOptions::share_transfers_all_day`], shares moved to an account at any time of day
//! open its position.
//!
//! With [`ClusterOptions::tasks_clock`], kunlun-system serves the funds' tasks (`[tasks]`) and
//! reads their time from a file the test writes ([`Cluster::set_tasks_clock`]), so a test moves
//! the daily 08:00 evaluation through its days while the other services keep the system clock;
//! [`Cluster::system_post`] runs `POST /admin/tasks/evaluate`.
//!
//! With [`ClusterOptions::instruments`], kunlun-quote builds the daily instrument master from
//! recorded lists on a schedule whose time comes from a file the test writes
//! ([`Cluster::set_instruments_clock`]), kunlun-data reads it from kunlun-quote's SQLite file, and
//! the gateway serves its pages and tells every logged-in connection of each version.
//!
//! [`cluster::binaries`] runs `cargo build --bins` on first use, sharing the test target directory.
//! `KUNLUN_E2E_SKIP_BUILD` uses existing binaries instead. Child output goes under each test's
//! temporary `logs/`; failed tests retain the directory and print its path.

pub mod client;
pub mod cluster;
pub mod fake_exchange;
pub mod fake_quote;

use tokio::sync::{Mutex, MutexGuard};

pub use client::{ExecView, TestClient};
pub use cluster::{
    CalendarOptions, Cluster, ClusterOptions, InstrumentOptions, QueueOptions, QuoteFiles, RiskEngineKind, RiskOptions,
    Svc,
};

static SERIAL: Mutex<()> = Mutex::const_new(());

/// Run end-to-end tests sequentially; each cluster starts six or seven processes, and parallel runs slow one another.
pub async fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().await
}
