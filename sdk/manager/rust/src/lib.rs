//! kunlun manager SDK (`kunlun-manager-client`).
//!
//! Connects to kunlun-system's manager listener (K24), through the gateway over TLS (the first
//! frame `0x02` makes the gateway relay the connection to kunlun-system) or directly over TCP on
//! the proxy host, logs in with a username and password, and runs the manager operations of
//! [`kunlun_common::manager`]. The SDK does the work the protocol leaves to clients:
//!
//! - **Correlation**: every request gets a non-zero `u32` correlation number on the connection;
//!   answers longer than one frame are assembled before they are handed back.
//! - **Heartbeats**: sent when the line is quiet (every 15 s by default), well under
//!   kunlun-system's 60-second idle limit; no downstream traffic for twice the interval counts as
//!   a disconnect.
//! - **Reconnect**: with the trading SDK's [`kunlun_client::ReconnectPolicy`] (0.5 s doubling
//!   to 30 s, ±20 %), logging in again with the session's resume token; when kunlun-system
//!   refuses the token, [`ManagerEvent::LoginRequired`] asks for the password
//!   ([`ManagerClient::relogin`]).
//! - **Backup ports**: [`Endpoint::Gateway`] names the gateway's backup ports on the host of its
//!   address (none: an empty list); every dial, the first login's included, tries the address and
//!   then each backup port while they cannot be connected to, exactly as the trading SDK does
//!   ([`kunlun_client::TlsDialer`]). [`Endpoint::addr`] stays the primary address, whichever port
//!   a session ends up on; the session's log line and [`ManagerClient::connected_addr`] name the
//!   address it logged in on. A setting of backup ports such as `KUNLUN_GATEWAY_BACKUP_PORTS` is
//!   read with [`parse_backup_ports`] (unset: [`DEFAULT_BACKUP_PORTS`]).
//! - **Retry queue** ([`queue`]): writes answered with a retriable code (E6100
//!   `store_unavailable` while kunlun-data is down or starting, E6102, …) or whose answer was
//!   lost are sent again with the same `request_id` on the [`RetryPolicy`] schedule, on the
//!   current session only, for at most ten minutes, at most twenty at once. The queue is
//!   observable ([`ManagerClient::subscribe_queue`], [`ManagerEvent::Queue`]), can be stopped,
//!   resubmitted and discarded entry by entry, and serializes ([`QueueSnapshot`]) without
//!   passwords so the manager-app can keep it across restarts ([`ManagerClient::restore_queue`]).
//! - **Events**: [`ManagerEvent`] carries kunlun-system's pushed events (`store.mode`,
//!   `transfer.state`, `session.revoked`, `announcement`, …) with the connection and queue
//!   changes, all serializable for a Tauri `ipc::Channel`.
//! - **System announcements**: an `announcement` event
//!   ([`kunlun_common::manager::event::AnnouncementEvent`]) arrives when one for managers opens,
//!   is sent as an instant one or ends early; [`ManagerClient::announcement_list`] reads the ones
//!   kept (what stands at login, and the history). Both are read only.
//!
//! ```no_run
//! # async fn demo() -> Result<(), kunlun_manager_client::Error> {
//! use kunlun_manager_client::{ Endpoint, ManagerClient, TrustAnchor };
//! use kunlun_common::manager::ops::AccountCreate;
//!
//! let endpoint = Endpoint::Gateway {
//!     addr: "gw.example.com:8888".into(),
//!     trust: TrustAnchor::CaPemFile("ca.pem".into()),
//!     backup_ports: vec![8889, 8890],
//! };
//! let (client, mut events) = ManagerClient::builder(endpoint, "mgr01", "a-long-password").connect().await?;
//! let created = client
//!     .account_create(AccountCreate { fund_code: "B001".into(), name: "Client".into(), markets: vec![], password: None })
//!     .await?;
//! println!("{} {:?}", created.account.full_account, created.temp_password.map(|p| p.expose().to_string()));
//! while let Some(ev) = events.recv().await {
//!     println!("{ev:?}");
//! }
//! # Ok(()) }
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`config`] | [`Endpoint`], [`ManagerOptions`], [`ManagerClientBuilder`] |
//! | [`retry`] | [`RetryPolicy`] (environment overrides), [`Clock`], [`Jitter`] |
//! | [`queue`] | The retry queue: [`QueueEntry`], [`EntryState`], [`QueueSnapshot`], [`QueueChange`], [`Answer`] |
//! | [`event`] | [`ManagerEvent`], [`ConnState`], [`DisconnectReason`], [`Events`] |
//! | [`error`] | [`Error`] |
//! | `testkit` (feature `testkit`) | A scriptable stand-in for kunlun-system's manager listener |

#![warn(missing_docs)]

mod client;
pub mod config;
pub mod error;
pub mod event;
pub mod queue;
pub mod retry;
mod session;
mod supervisor;
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

pub use client::{new_request_id, ManagerClient, TaskHistoryPage};
pub use config::{Endpoint, ManagerClientBuilder, ManagerOptions, DEFAULT_HEARTBEAT_INTERVAL, DEFAULT_REQUEST_TIMEOUT};
pub use error::Error;
pub use event::{ConnState, DisconnectReason, Events, ManagerEvent};
pub use queue::{Answer, EntryState, QueueChange, QueueEntry, QueueSnapshot, QUEUE_SNAPSHOT_VERSION};
pub use retry::{
    Clock, FixedJitter, Jitter, ManualClock, RandomJitter, RetryPolicy, SystemClock, ENV_RETRY_CAP_MS,
    ENV_RETRY_MAX_MS, ENV_RETRY_QUEUE,
};

pub use kunlun_client::{parse_backup_ports, ReconnectPolicy, TrustAnchor, DEFAULT_BACKUP_PORTS, MAX_BACKUP_PORTS};
pub use kunlun_common as common;
