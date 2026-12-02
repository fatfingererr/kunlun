//! kunlun-dispatch: client session ingress and reply fanout.
//!
//! ```text
//! gateway ──K2 relay :8080──┐                        ┌──K4 account_link 127.0.0.1:9101──► account
//!                           ├─► session table ─ upstream ───┤
//! DMA clients ──K3 :8081 ───┘        ▲               ├──◄ server push (OrderStatus, query responses...)
//! (only with [dma] enabled)          │               │
//!                                    │               └──K15 position_query 127.0.0.1:9120──► position
//!                                    │                     (query kinds 5–9, TargetSet; answers come back as reply bytes)
//!                           fanout ◄── reply ingress 127.0.0.1:9102 ◄──K6b Ver=11── reply
//! ```
//!
//! | Module | Contents |
//! |---|---|
//! | [`announce`] | K25: system announcements of kunlun-system, sent to every session (`Notification` kind 8) and again at login while they last |
//! | [`bootstrap`] | component construction, listener binding, startup/shutdown |
//! | [`config`] | `dispatch.toml` |
//! | [`session`] | session table: id allocation, RAII cleanup, per-account index, downstream queue and slow-consumer handling |
//! | [`account_link`] | K4: RedundantChannel client, Hello/HelloAck, downstream server push |
//! | [`reply_ingress`] | K6b: Ver=11 replies pushed to clients and forwarded to account; commit only after account acks |
//! | [`router`] | account -> account link |
//! | [`position_link`] | K15: client position queries (kinds 5–9) and target changes to kunlun-position, answers delivered to the session |
//! | [`fanout`] | downstream fanout (Session/Account/All) |
//! | [`dma_login`], [`dma_loop`] | DMA login authentication and connection handling (TLS optional), with `[dma] enabled` |
//! | [`login_backoff`] | account-level backoff of password logins after repeated failures |
//! | [`rate_limiter`] | per-account token bucket |
//! | [`metrics`] | counters and `/metrics` output |
//! | [`audit`] | audit events of client sessions (login, failed login, session close), sent to kunlun-data when `[data_log]` is enabled |
//! | [`relay_header`] | gateway -> dispatch relay header (`kunlun_common::wire::relay`, shared with gateway) |
//! | [`tcp`] | accept gate, login, upstream handling, connection lifecycle |
//! | [`http`] | `/health`, `/ready`, `/metrics`, `/admin/*` |

pub mod account_link;
pub mod announce;
pub mod audit;
pub mod bootstrap;
pub mod config;
pub mod directory;
pub mod dma_login;
pub mod dma_loop;
pub mod fanout;
pub mod http;
pub mod login_backoff;
pub mod metrics;
pub mod position_link;
pub mod rate_limiter;
pub use kunlun_common::wire::relay as relay_header;
pub mod reply_ingress;
pub mod router;
pub mod session;
pub mod tcp;
