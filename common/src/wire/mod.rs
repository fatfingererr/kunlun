//! Kunlun's custom binary wire protocol.
//!
//! | Module | Link | Contents |
//! |---|---|---|
//! | [`client`] | K1 (Internet client -> gateway -> dispatch), K3 (DMA client -> dispatch) | Client frame v1: login, new order, cancel/replace, query, and downstream reports |
//! | [`manager`] | K1 (kunlun-manager-app -> gateway), K24 (gateway -> kunlun-system) | Manager frames on client frame v1: login `0x02`, request `0x30`, login response `0x82`, response `0xB0`, event `0xB1` |
//! | [`link`] | K4 (dispatch <-> account) | Upstream envelopes for session events, orders, and report forwarding; downstream envelopes fanned out by session / account / all |
//! | [`order`] | K5 (account -> order) | New order, cancel, and replace carrying an `order_id` and the server-assigned ClOrdIDs |
//! | [`relay`] | K2 (gateway -> dispatch relay), K24 (gateway -> kunlun-system manager listener), K29 (gateway -> kunlun-system client-update listener) | Fixed 32-byte header carrying the client's real address and the accept time |
//! | `update` | K1 (kunlun-trading-app -> gateway), K29 (gateway -> kunlun-system) | Update frames on client frame v1: hello `0x03`, request `0x40`, hello response `0x83`, response `0xC0`, file data `0xC1`; `client-update` feature |
//!
//! Common rules (see [`codec`]): integers are big-endian; variable-length fields carry a length prefix; accounts are fixed at 11 bytes;
//! a price is `i64 mantissa + u8 scale`.

pub mod client;
pub mod codec;
pub mod link;
pub mod manager;
pub mod order;
pub mod relay;
// Its JSON carries the strict versions and release notes of `client_update`.
#[cfg(feature = "client-update")]
pub mod update;

pub use codec::{ReplaceChange, WireError};
