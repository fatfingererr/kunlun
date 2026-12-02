//! FixStreamParser: zero-framing stream parser.

use super::*;
use anyhow::{anyhow, Result};

/// FIX stream parser for the zero-framing core.
///
/// Incrementally parses multiple FIX messages from a TCP stream, relying on FIX's
/// own BodyLength field instead of an external length prefix.
///
pub struct FixStreamParser {
    /// Internal buffer.
    buffer: Vec<u8>,
}

impl FixStreamParser {
    /// Creates a new stream parser.
    pub fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(4096),
        }
    }

    /// Appends data to the buffer.
    pub fn append(&mut self, data: &[u8]) {
        self.buffer.extend_from_slice(data);
    }

    /// Returns the number of bytes remaining in the buffer.
    pub fn remaining_len(&self) -> usize {
        self.buffer.len()
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    /// Attempts to parse the next complete FIX message from the buffer.
    ///
    /// # Returns
    /// - `Ok(Some(FixMessage))`: Parsed a complete message.
    /// - `Ok(None)`: More data is needed.
    /// - `Err`: Malformed message.
    ///
    /// # Zero-framing procedure
    ///
    /// 1. Verify the `"8="` prefix.
    /// 2. Parse BeginString: `8=FIX.4.4\x01`.
    /// 3. Parse BodyLength: `9=XXX\x01`.
    /// 4. Calculate total length: BeginString + BodyLength + body length + seven bytes.
    /// 5. Check that enough data is buffered.
    /// 6. Verify the CheckSum position.
    /// 7. Extract and remove the complete message.
    pub fn try_parse_next(&mut self) -> Result<Option<FixMessage>> {
        if self.buffer.len() < 2 {
            return Ok(None); // More data needed.
        }

        // 1. Verify the "8=" prefix.
        if !is_fix_packet(&self.buffer) {
            return Err(anyhow!(
                "invalid FIX prefix: expected '8=', got '{}{}'",
                self.buffer[0] as char,
                self.buffer.get(1).map(|&b| b as char).unwrap_or('?')
            ));
        }

        // 2. Parse BeginString: 8=FIX.4.4\x01.
        let begin_end = match find_soh(&self.buffer, 0) {
            Some(pos) => pos,
            None => return Ok(None), // Incomplete data.
        };

        // 3. Parse BodyLength: 9=XXX\x01.
        let body_length_start = begin_end;
        let body_length_end = match find_soh(&self.buffer, body_length_start) {
            Some(pos) => pos,
            None => return Ok(None), // Incomplete data.
        };

        // 4. Extract and parse BodyLength. body_length_field contains "9=XXX" without SOH.
        let body_length_field = &self.buffer[body_length_start..body_length_end - 1];
        let body_length = parse_body_length(body_length_field)?;

        // 5. Calculate total length: BeginString and BodyLength (including SOH),
        // body, and seven-byte CheckSum trailer.
        // CheckSum: "10=XXX\x01" = 7 bytes
        let total_expected = body_length_end + body_length + 7;

        if self.buffer.len() < total_expected {
            return Ok(None); // Incomplete data; wait for more.
        }

        // 6. Verify CheckSum position (expected "10=XXX\x01").
        let checksum_start = body_length_end + body_length;
        if !is_checksum_tag(&self.buffer[checksum_start..]) {
            return Err(anyhow!(
                "invalid CheckSum position (offset {}): expected '10='",
                checksum_start
            ));
        }

        // 7. Extract the complete message and remove it from the buffer.
        let message_bytes: Vec<u8> = self.buffer.drain(..total_expected).collect();

        // Parse the complete message with FixMessage::parse().
        let message = FixMessage::parse(&message_bytes)?;

        Ok(Some(message))
    }

    /// Parses all available messages.
    ///
    /// Calls `try_parse_next()` until no complete message remains in the buffer.
    ///
    /// # Returns
    /// - `Ok(Vec<FixMessage>)`: All parsed messages.
    /// - `Err`: Parse error.
    pub fn parse_all_available(&mut self) -> Result<Vec<FixMessage>> {
        let mut messages = Vec::new();
        while let Some(msg) = self.try_parse_next()? {
            messages.push(msg);
        }
        Ok(messages)
    }
}

impl Default for FixStreamParser {
    fn default() -> Self {
        Self::new()
    }
}
