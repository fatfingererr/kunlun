//! kunlun-system: system coordination service (co-located with dispatch, account, and reply).
//!
//! Responsibilities:
//!
//! | Responsibility | Module |
//! |---|---|
//! | Single inbound listener (default `127.0.0.1:7777`), dispatching by the payload's first byte | [`tcp_listener`], [`listener_workers`] |
//! | order_id / reply_seq range allocation with a distribution log, persisted across restarts without reuse | [`range_allocator`] |
//! | Control channel: subscription, per-market stop/resume push, ready collection | [`account_registry`], [`control`] |
//! | order heartbeat (Alive every 25 seconds after Start; halt all markets when order returns Stop) | [`order_heartbeat`] |
//! | Trigger stop/resume from each market's session schedule | [`schedule`] |
//! | Local child-service launcher: data -> position -> account -> dispatch -> reply; kunlun-data restarted after a crash (`restart = "on-failure"`) | [`launcher`] |
//! | Users, funds, managers and accounts in memory, persisted through kunlun-data (K28 writes, K12 loads); modes, write sets in doubt, idempotency; the one-time `clients.toml` import; emergency suspensions while kunlun-data is down | [`store`] |
//! | Fund banks and the append-only ledger: funding, allocations and recalls of cash and shares, their postings and cost batches, the business reconciliation | [`ledger`] |
//! | Daily directory publication to dispatch (K25), account (K7) and position (K26): views, generations, schedule, subscribers, acknowledgments, position's transfer results | [`directory`] |
//! | Manager listener (K24, default `0.0.0.0:7778`): login, sessions, authorization, operations | [`manager`] |
//! | PnL of the funds from kunlun-position (K27, `127.0.0.1:9120`), limited to the session's funds | [`position_link`] |
//! | Risk settings of the accounts (`risk.*`), the daily risk baseline (K7 `risk_baseline`, read through K27), risk publications of the `trading` view, intraday funding adjustments | [`risk`] |
//! | Tasks of the funds (`task.*`): revisions, assignments, the daily 08:00 evaluation through K27, task publications of the `trading` view | [`tasks`] |
//! | Status of kunlun-quote's A-share trading calendar and of its bar fetching (K31, kunlun-quote's listener on the order host) for `calendar.status` and `quote.fetch_status`, read only | [`quote_link`] |
//! | Client-update listener (K29, default `0.0.0.0:7780`): trading-App releases from `[client_update] root`, their manifests and files, no login | [`client_update`] |
//! | Loopback administration interface (default `127.0.0.1:7779`): `/health`, `/ready`, `/metrics`, `/admin/store`, `/admin/directory`, `/admin/launcher`, `/admin/emergency/*`, `/admin/client-update`, `/admin/tasks`, `/admin/announcements*` | [`admin_http`] |
//! | System announcements (`[announcements]`): created and ended only on this host through the administration interface (`kunlun-system announce`), a local journal, the set and instant pushes to dispatch (K25 `0x08`, acknowledged with `0x09`), `announcement` events to the manager-app, `announcement.list` | [`announce`] |
//!
//! Protocol details are in `services/system/PROTOCOL.md`; JSON types are in [`protocol`]; the
//! manager protocol is [`kunlun_common::manager`].

pub mod account_registry;
pub mod admin_http;
pub mod announce;
pub mod bootstrap;
pub mod client_update;
pub mod config;
pub mod control;
pub mod directory;
pub mod error;
pub mod launcher;
pub mod ledger;
pub mod listener_workers;
pub mod manager;
pub mod metrics;
pub mod order_heartbeat;
pub mod position_link;
pub mod protocol;
pub mod quote_link;
pub mod range_allocator;
pub mod risk;
pub mod schedule;
pub mod store;
pub mod tasks;
pub mod tcp_listener;

/// Role label this service uses in the envelope handshake (8 characters).
pub const ROLE: &str = "system  ";
