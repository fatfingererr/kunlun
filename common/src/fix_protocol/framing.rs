//! Public FIX framing utilities: frame detection and SOH, length, and checksum parsing.
//!
//! Parsing lives in [`crate::calc::framing`], where failures return the specific
//! [`crate::calc::framing::FramingError`]. This module is the `fix_protocol` boundary
//! and converts that error to the `anyhow::Error` used by its parsers, preserving `?`.
//!
//! Conversion stays at this boundary because framing validation tools need to enumerate
//! specific failure branches, while parsers need to combine errors from multiple sources
//! through `?`.

use anyhow::{anyhow, Result};

/// Re-exports frame detection and checksum calculations from [`crate::calc`].
pub use crate::calc::checksum::compute_checksum;
pub use crate::calc::framing::is_fix_packet;

/// Finds the SOH (0x01) delimiter.
///
/// # Arguments
/// - `data`: Data to search.
/// - `start`: Starting position.
///
/// # Returns
/// - `Some(pos)`: Position after SOH (the start of the next field).
/// - `None`: No SOH found.
pub(crate) fn find_soh(data: &[u8], start: usize) -> Option<usize> {
    crate::calc::framing::find_soh(data, start)
}

/// Parses the BodyLength field value.
///
/// # Input format
/// "9=123" (without SOH).
///
/// # Arguments
/// - `field`: BodyLength field bytes without the trailing SOH.
///
/// # Returns
/// - `Ok(usize)`: Parsed body length.
/// - `Err`: Invalid format.
pub(crate) fn parse_body_length(field: &[u8]) -> Result<usize> {
    crate::calc::framing::parse_body_length(field).map_err(|e| anyhow!("{}", e))
}

/// Checks whether data begins with a CheckSum tag.
///
/// CheckSum format: "10=XXX\x01" (seven fixed bytes).
///
/// # Arguments
/// - `data`: Data to inspect.
///
/// # Returns
/// - `true`: Starts with a CheckSum tag.
/// - `false`: Does not.
pub(crate) fn is_checksum_tag(data: &[u8]) -> bool {
    crate::calc::framing::is_checksum_tag(data)
}

/// Extracts the checksum value from a FIX message.
///
/// # Arguments
/// - `data`: Complete FIX message bytes.
///
/// # Returns
/// - `Ok(String)`: Three-digit checksum value.
/// - `Err`: Missing or malformed checksum.
pub(crate) fn extract_checksum(data: &[u8]) -> Result<String> {
    crate::calc::framing::extract_checksum(data).map_err(|e| anyhow!("{}", e))
}
