//! Routing code in the first byte of a business payload.
//!
//! When one RedundantChannel carries multiple business message types, prefix the envelope
//! payload with a one-byte `PayloadKind`. The receiver routes on byte 0; business content
//! starts at byte 1. Messages on dedicated channels, such as K4 [`crate::wire::link`]
//! and K5 [`crate::wire::order`], already carry a type and need no additional prefix.
//!
//! | Value | Name | Connection | Content |
//! |---|---|---|---|
//! | `0x01` | `FixReport` | K6a order → reply | One FIX 4.4 35=8 or 35=9 message |
//! | `0x06` | `Ver11Reply` | K6b reply → dispatch | Ver=11 frame (see [`crate::ver11_protocol`]) |
//! | `0x10` | `LogBatch` | K11 service → data | JSON log and audit batch (see [`crate::data_log`]) |
//! | `0x11` | `DataQuery` | K12 service → data, K23 gateway → data | JSON query to the data service (see [`crate::data_query`]); answered with the JSON result as reply bytes; shares the K11 listener |
//! | `0x12` | `PositionQuery` | K15 dispatch → position | Client position query: `[u64 session_id][client Query payload]` (see [`crate::position::wire`]); answered with the client `QueryResponse` frames as reply bytes; shares the K14 listener |
//! | `0x13` | `PositionBatch` | K17 position → data | JSON batch of position records (see [`crate::position::data`]); shares the K11 listener |
//! | `0x14` | `QuoteQuery` | K18 position → quote | JSON quote request (see [`crate::quote`]); answered with the JSON response as reply bytes |
//! | `0x15` | `QuoteControl` | K18 position, K19 order, K22 gateway, K30 account → quote | JSON subscription control (see [`crate::quote::sub`]); answered with the JSON acknowledgment as reply bytes; shares the quote listener |
//! | `0x16` | `QuoteEvent` | quote → K18, K19, K22, K30 subscribers (server push) | JSON batch of market events with the session's push sequence number (see [`crate::quote::sub`]) |
//! | `0x17` | `PositionAdminQuery` | K27 system → position | JSON PnL or lot query within a fund scope (see [`crate::position::admin`]); answered with the JSON answer as reply bytes; shares the K14 listener |
//! | `0x18` | `SystemStore` | K28 system → data | JSON `open`, `write` (one write set) or `status` of the system store (see [`crate::system_store`]); answered with the JSON reply as reply bytes after the transaction committed; shares the K11 listener |
//! | `0x19` | `PositionTarget` | K15 dispatch → position | Client target change: `[u64 session_id][client TargetSet payload]` (see [`crate::position::wire`]); answered with one client `QueryResponse` frame as reply bytes; shares the K14 listener |
//! | `0x1A` | `QuoteAdminQuery` | K31 system → quote | JSON read-only admin query, such as the trading calendar status (see [`crate::quote::admin`]); answered with the JSON answer as reply bytes; shares the quote listener |
//!
//! Value ranges: `0x01..=0x7F` are defined types, `0x80..=0xFE` are reserved,
//! and `0xFF` is prohibited.

use anyhow::{anyhow, Result};

/// First byte of a business payload.
#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PayloadKind {
    /// FIX report from order to reply.
    FixReport = 0x01,
    /// Ver=11 report from reply to dispatch.
    Ver11Reply = 0x06,
    /// Log and audit batch from a service to data.
    LogBatch = 0x10,
    /// Query from a service to data.
    DataQuery = 0x11,
    /// Client position query from dispatch to position.
    PositionQuery = 0x12,
    /// Position records from position to data.
    PositionBatch = 0x13,
    /// Quote request from position to the quote service.
    QuoteQuery = 0x14,
    /// Subscription control from a subscriber to the quote service.
    QuoteControl = 0x15,
    /// Market events pushed by the quote service to a subscriber.
    QuoteEvent = 0x16,
    /// PnL query from system to position for the manager-app.
    PositionAdminQuery = 0x17,
    /// System store request from system to data.
    SystemStore = 0x18,
    /// Client target change from dispatch to position.
    PositionTarget = 0x19,
    /// Read-only admin query from system to the quote service for the manager-app.
    QuoteAdminQuery = 0x1A,
}

impl PayloadKind {
    /// Decodes a wire byte; unknown values return `Err`.
    pub fn from_u8(v: u8) -> Result<Self> {
        match v {
            0x01 => Ok(Self::FixReport),
            0x06 => Ok(Self::Ver11Reply),
            0x10 => Ok(Self::LogBatch),
            0x11 => Ok(Self::DataQuery),
            0x12 => Ok(Self::PositionQuery),
            0x13 => Ok(Self::PositionBatch),
            0x14 => Ok(Self::QuoteQuery),
            0x15 => Ok(Self::QuoteControl),
            0x16 => Ok(Self::QuoteEvent),
            0x17 => Ok(Self::PositionAdminQuery),
            0x18 => Ok(Self::SystemStore),
            0x19 => Ok(Self::PositionTarget),
            0x1a => Ok(Self::QuoteAdminQuery),
            other => Err(anyhow!("unknown PayloadKind: {:#04x}", other)),
        }
    }

    /// Wire byte.
    pub const fn as_u8(self) -> u8 {
        self as u8
    }

    /// Prefixes `body` with the routing code.
    pub fn prepend(self, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(body.len() + 1);
        out.push(self.as_u8());
        out.extend_from_slice(body);
        out
    }

    /// Splits the routing code from the business content.
    pub fn split(payload: &[u8]) -> Result<(Self, &[u8])> {
        let (&first, rest) = payload.split_first().ok_or_else(|| anyhow!("empty payload"))?;
        Ok((Self::from_u8(first)?, rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_all_known() {
        for k in [
            PayloadKind::FixReport,
            PayloadKind::Ver11Reply,
            PayloadKind::LogBatch,
            PayloadKind::DataQuery,
            PayloadKind::PositionQuery,
            PayloadKind::PositionBatch,
            PayloadKind::QuoteQuery,
            PayloadKind::QuoteControl,
            PayloadKind::QuoteEvent,
            PayloadKind::PositionAdminQuery,
            PayloadKind::SystemStore,
            PayloadKind::PositionTarget,
            PayloadKind::QuoteAdminQuery,
        ] {
            assert_eq!(PayloadKind::from_u8(k.as_u8()).unwrap(), k);
            let framed = k.prepend(b"body");
            let (kind, body) = PayloadKind::split(&framed).unwrap();
            assert_eq!(kind, k);
            assert_eq!(body, b"body");
        }
    }

    #[test]
    fn manager_kinds_have_their_values() {
        assert_eq!(PayloadKind::PositionAdminQuery.as_u8(), 0x17);
        assert_eq!(PayloadKind::SystemStore.as_u8(), 0x18);
        assert_eq!(PayloadKind::QuoteAdminQuery.as_u8(), 0x1A);
    }

    #[test]
    fn position_kinds_have_their_values() {
        assert_eq!(PayloadKind::PositionQuery.as_u8(), 0x12);
        assert_eq!(PayloadKind::PositionTarget.as_u8(), 0x19);
        assert_eq!(PayloadKind::from_u8(0x19).unwrap(), PayloadKind::PositionTarget);
    }

    #[test]
    fn unknown_byte_returns_err() {
        assert!(PayloadKind::from_u8(0x00).is_err());
        assert!(PayloadKind::from_u8(0x07).is_err());
        assert!(PayloadKind::from_u8(0x09).is_err());
        assert!(PayloadKind::from_u8(0x1B).is_err());
        assert!(PayloadKind::from_u8(0xff).is_err());
        assert!(PayloadKind::split(&[]).is_err());
    }
}
