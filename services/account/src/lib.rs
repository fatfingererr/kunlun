//! `kunlun-account`: account service.
//!
//! ```text
//! K4 (127.0.0.1:9101): dispatch <-> link -> ingress -> shard workers -> forwarding -> order (K5 RESEND).
//! Uplink carries orders, queries, and `ReplyForward`; downlink pushes `OrderStatus`,
//! `QueryResponse`, `Reject`, and `Notification`. Ingress gates orders, allocates IDs, writes
//! caches, and deduplicates reports. Shard workers run `RiskEngine` and emit `RiskCleared`.
//! `OrderCache` and `ReplyCache` persist through mmap WAL files.
//! K7 (127.0.0.1:7777): system supplies order ID ranges and per-market trading halt controls.
//! K30 (quote host:9130): kunlun-quote pushes the A-share trading calendar of the off-hours queue.
//! ```
//!
//! | Module | Responsibility |
//! |---|---|
//! | [`app`] | Startup sequence and shutdown |
//! | [`config`] | `account.toml` |
//! | [`link`] | K4 listener and downlink push |
//! | [`ingress`] | New, cancel, and replace orders; queries; report ingestion |
//! | [`gate`] | Order admission, per-market trading halts, and signature verification |
//! | [`order_id`] | Order ID ranges |
//! | [`clordid`] | Server-assigned ClOrdIDs of new orders, cancels, and replaces |
//! | [`risk`] | Risk engine interface, `PassThroughRisk`, and shard workers |
//! | [`forward`] | K5 routing, connections, monitoring, and downstream rejection handling |
//! | [`notify`] | Acceptance and rejection notices |
//! | [`queue`] | Off-hours order queue: market schedule and trading calendar, persistent store, book, and release task |
//! | [`calendar_link`] | K30: kunlun-quote's trading calendar for the off-hours queue, and its cache |
//! | [`order_cache`], [`reply_cache`], [`wal`], [`dedup`](kunlun_common::fix_protocol::dedup), [`fsync`] | Caching, persistence, deduplication, flushing, and rollover |
//! | [`control`] | K7 control channel |
//! | [`admin`] | `/healthz`, `/ready`, and `/admin/query` |

pub mod admin;
pub mod app;
pub mod calendar_link;
pub mod clordid;
pub mod config;
pub mod control;
pub mod directory;
pub mod forward;
pub mod fsync;
pub mod gate;
pub mod ingress;
pub mod link;
pub mod metrics;
pub mod notify;
pub mod order_cache;
pub mod order_id;
pub mod queue;
pub mod reply_cache;
pub mod risk;
pub mod util;
pub mod wal;
