//! Inbound path of the shared listener: K14 report copies from reply and K15 client queries and
//! target changes from dispatch.
//!
//! - [`server`]: `redundant_tcp_server` listener, source allow-list, payload-kind routing, and
//!   one sequential worker that commits a report only after the engine has it in the WAL; client
//!   queries go to [`crate::query::client`], client target changes to [`crate::targets::server`].
//! - [`decode`]: Ver=11 frame → [`decode::Report`] (fill, order event, or no effect) with the
//!   trading day and (49,56,34) key used for deduplication.
//!
//! Payload formats: K14 `[0x06 PayloadKind::Ver11Reply][Ver=11 frame]`, byte for byte the frame
//! reply sends to dispatch; K15 `[0x12 PayloadKind::PositionQuery][u64 session_id][client Query]`
//! and `[0x19 PayloadKind::PositionTarget][u64 session_id][client TargetSet]`.

pub mod decode;
pub mod server;

pub use server::{peer_allowed, IntakeWorker};
