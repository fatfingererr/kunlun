//! kunlun-common: base library shared by all kunlun services.
//!
//! # Module groups
//!
//! | Group | Modules |
//! |---|---|
//! | Accounts, markets, products | [`account_id`], [`market`], [`product`], [`customer`], [`order_types`] |
//! | Positions and PnL | [`position`] (fixed-point money, fee and tax charges, currencies, mark prices, keys of the five PnL levels) |
//! | Order identifiers | [`clordid`] (server-assigned ClOrdID format; codec with the `clordid` feature), `feistel` (format-preserving permutation; `clordid` feature) |
//! | Wire protocols | [`wire`] (client frame v1, manager frames, dispatch<->account envelope, account->order order), [`ver11_protocol`], [`heartbeat_protocol`], [`data_log`] (log and audit intake of the data service), [`data_query`] (queries to the data service: bar pages, system store reads), [`quote`] (quote queries, subscriptions and pushed market events, A-share bars, the shared subscription client, mark price of a quote) |
//! | Manager domain | [`manager`] (manager protocol JSON: operations, results, events, error codes E2300–E9204), [`directory`] (daily directory snapshots: auth, trading and funding views, push and acknowledgment), [`system_store`] (K28 write sets to the data service's system store) |
//! | Risk control | [`risk`] (risk settings of the `trading` view, the daily baseline request of K7, the risk plan answer of query kind 10 and its change notification) |
//! | Tasks | [`task`] (goals, revisions and daily judgements of the managers' tasks, the `tasks` field of the `trading` view, the answer of query kind 11 and its change notification) |
//! | System announcements | [`announce`] (the announcement codes and their texts, time rules, the client notification kind 8, the K25 push and acknowledgment between kunlun-system and kunlun-dispatch, the views of the administration interface and the manager protocol) |
//! | Instrument master | [`instrument`] (the daily A-share instrument master: boards, flags, price limits and reference prices, rows and day headers, the client wire rows of `0xA4`, the text `名称 (代码)`) |
//! | Reports | [`fix_protocol`] (FIX 4.4 parsing, construction, kunlun report dialect, decimal prices) |
//! | Matching engine interface | [`engine`] |
//! | Reliable channels | [`redundant_channel`], [`redundant_tcp_server`], [`redundant_server`], [`transport_tcp`], [`uds_mux_protocol`], [`redundant_envelope_tcp`] |
//! | Inter-service coordination | [`system_client_singleton`], [`system_redundant_client`] |
//! | Account framework | [`risk_management`] (sharding, account keys, change events), [`order_routing`], [`cache_wal`] |
//! | Runtime infrastructure | [`config`], [`logging`], [`graceful_shutdown`], [`error`], [`audit`], [`ip_defense`] |
//! | Certificates | `tls_inspect` (what the certificates of a PEM file say, for clients checking their CA file; `tls-inspect` feature), `tls_cert` (private CA, server certificates, certificate inspection; `tls-cert` feature) |
//! | Trading-App updates | `client_update` (strict app versions, update manifests, protected paths, minisign signature verification, version-directory checks; `client-update` feature), `wire::update` (update connection frames and JSON; `client-update` feature) |
//!
//! # Features
//!
//! | feature | default | contents |
//! |---|---|---|
//! | `http` | yes | Response construction for the HTTP admin interface (hyper) |
//! | `concurrency` | yes | Sharded dispatcher, RedundantChannel server side, connection defense |
//! | `logging-init` | yes | tracing initialization |
//! | `timezone` | yes | IANA timezone database (trading-date conversion, session checks) |
//! | `fix-protocol` | yes | FIX 4.4 and the report dialect |
//! | `ip-defense` | via `concurrency` | Blacklist, connection gate, handshake timeout |
//! | `dev-stub` | no | Development-only allow-all authenticator `customer::AllowAll` |
//! | `tls-inspect` | via `tls-cert` | `tls_inspect`: certificate inspection of PEM text (x509-parser, no rcgen) |
//! | `tls-cert` | no | `tls_cert`: private CA and server certificate generation (rcgen) and inspection; includes `tls-inspect` |
//! | `clordid` | no | `clordid::ClOrdIdCodec` and `feistel`: ClOrdID encoding and decoding (Blake3) |
//! | `client-update` | no | `client_update`: trading-App update manifests and their minisign signatures (minisign-verify); `wire::update`: the update connection (K29) |

// ========== Accounts, markets, products, and customers ==========
pub mod account_id;
pub mod customer;
pub mod market;
#[cfg(feature = "timezone")]
pub mod market_session;
pub mod order_types;
pub mod product;

// ========== Positions and PnL ==========
pub mod position;

// ========== Order identifiers ==========
pub mod clordid;
#[cfg(feature = "clordid")]
pub mod feistel;

// ========== Wire protocols ==========
pub mod data_log;
pub mod data_query;
pub mod directory;
pub mod heartbeat_protocol;
pub mod manager;
pub mod payload_kind;
pub mod quote;
pub mod ver11_protocol;
pub mod wire;

pub use payload_kind::PayloadKind;

// ========== Matching engine interface ==========
pub mod engine;

// ========== FIX 4.4 ==========
#[cfg(feature = "fix-protocol")]
pub mod fix_protocol;

// ========== Reliable channels ==========
pub mod backoff;
pub mod log_format;
pub mod peer_down_throttle;
pub mod redundant_channel;
pub mod redundant_channel_config;
pub mod redundant_envelope_tcp;
#[cfg(feature = "concurrency")]
pub mod redundant_server;
#[cfg(feature = "concurrency")]
pub mod redundant_tcp_server;
#[cfg(all(unix, feature = "concurrency"))]
pub mod redundant_uds_server;
pub mod sharding;
pub mod transport_tcp;
#[cfg(unix)]
pub mod transport_uds;
pub mod uds_mux_protocol;
pub mod uds_path;

pub use redundant_channel::{
    AckModel, ChannelSequencer, ChannelSnapshot, FallbackState, HttpFallback, RedundantChannel, RedundantConfig,
    RedundantMetrics, RejectNotifier, SequencerDecision, ServerPushHandler, SlotSnapshot, SlotState, Transport,
};
pub use transport_tcp::TcpTransport;
#[cfg(unix)]
pub use transport_uds::UdsTransport;

// ========== Inter-service coordination ==========
pub mod system_client_singleton;
pub mod system_redundant_client;
pub mod system_store;

// ========== Account framework ==========
pub mod cache_wal;
pub mod order_routing;
pub mod risk_management;

// ========== Risk control ==========
pub mod risk;

// ========== Tasks ==========
pub mod task;

// ========== System announcements ==========
pub mod announce;

// ========== Instrument master ==========
pub mod instrument;

// ========== Pure arithmetic core ==========
pub mod calc;

// ========== Runtime infrastructure ==========
pub mod audit;
pub mod config;
pub mod config_helpers;
pub mod crypto_utils;
pub mod csv_log_parser;
pub mod error;
pub mod error_catalog;
pub mod graceful_shutdown;
#[cfg(feature = "http")]
pub mod http_helpers;
pub mod instance_id;
#[cfg(feature = "ip-defense")]
pub mod ip_defense;
#[cfg(feature = "logging-init")]
pub mod logging;
pub mod path_helpers;
pub mod port_manager;
pub mod process_exit_codes;
pub mod runtime;
pub mod runtime_identity;
pub mod socket_opts;
pub mod socket_tuning;
pub mod system;
pub mod tcp_probe;
pub mod thread_priority;
pub mod time_helpers;
#[cfg(feature = "tls-cert")]
pub mod tls_cert;
#[cfg(feature = "tls-inspect")]
pub mod tls_inspect;

// ========== Trading-App updates ==========
#[cfg(feature = "client-update")]
pub mod client_update;
pub mod utils;

pub use error::{KunlunError, RejectCode, Result};
pub use error_catalog::{
    audience_of, category_of, is_retriable, lookup as lookup_error_code, CodeStatus, ErrorAudience, ErrorCatalogEntry,
    ErrorCategory, ErrorDomain, ERROR_CATALOG,
};
pub use graceful_shutdown::{wait_for_shutdown_signal, ShutdownCoordinator, ShutdownToken};
pub use port_manager::PortManager;
