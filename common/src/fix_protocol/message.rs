//! FIX message and packet structures (`FixMessage` and `FixPacket`).

use super::*;
use anyhow::{anyhow, Result};
use std::collections::HashMap;

/// FIX message structure.
///
/// Represents one FIX 4.4 message.
#[derive(Debug, Clone)]
pub struct FixMessage {
    /// BeginString (tag 8), such as "FIX.4.4".
    pub begin_string: String,
    /// BodyLength (tag 9)
    pub body_length: usize,
    /// MsgType (tag 35)
    pub msg_type: FixMsgType,
    /// Tag-value pairs for all fields.
    pub fields: HashMap<u32, String>,
    /// CheckSum (tag 10)
    pub checksum: String,
    /// Raw message bytes for validation and debugging.
    pub raw_bytes: Vec<u8>,
}

impl FixMessage {
    /// Returns a field value.
    ///
    /// # Arguments
    /// - `tag`: Field tag number.
    ///
    /// # Returns
    /// - `Some(&str)`: Field value.
    /// - `None`: Field is absent.
    pub fn get_field(&self, tag: u32) -> Option<&str> {
        self.fields.get(&tag).map(|s| s.as_str())
    }

    /// Parses a FIX message.
    ///
    /// # Arguments
    /// - `data`: Complete FIX message bytes.
    ///
    /// # Returns
    /// - `Ok(FixMessage)`: Parsed message.
    /// - `Err`: Parse failure.
    ///
    /// # Parsing procedure
    ///
    /// 1. Parse BeginString (tag 8).
    /// 2. Parse BodyLength (tag 9).
    /// 3. Parse tag-value pairs, including MsgType.
    /// 4. Extract CheckSum (tag 10).
    /// 5. Construct `FixMessage`.
    pub fn parse(data: &[u8]) -> Result<Self> {
        if data.len() < 20 {
            return Err(anyhow!("FIX message is too short (< 20 bytes)"));
        }

        // Validate the prefix.
        if !is_fix_packet(data) {
            return Err(anyhow!("invalid FIX message (does not start with '8=')"));
        }

        let mut fields = HashMap::new();
        let mut cursor = 0;
        let mut begin_string = String::new();
        let mut body_length = 0usize;
        let mut msg_type = FixMsgType::Unknown(String::new());

        // Parse all fields until CheckSum.
        while let Some(soh_pos) = find_soh(data, cursor) {
            // Extract tag=value.
            let field_bytes = &data[cursor..soh_pos - 1]; // Excludes SOH.

            // Find the '=' delimiter.
            let eq_pos = match field_bytes.iter().position(|&b| b == b'=') {
                Some(pos) => pos,
                None => {
                    cursor = soh_pos;
                    continue; // Skip malformed fields.
                }
            };

            let tag_str = std::str::from_utf8(&field_bytes[..eq_pos]).map_err(|_| anyhow!("tag is not valid UTF-8"))?;
            let value_str =
                std::str::from_utf8(&field_bytes[eq_pos + 1..]).map_err(|_| anyhow!("value is not valid UTF-8"))?;

            let tag = tag_str
                .parse::<u32>()
                .map_err(|_| anyhow!("tag '{}' is not a valid number", tag_str))?;

            // Handle key fields specially.
            match tag {
                tags::BEGIN_STRING => {
                    begin_string = value_str.to_string();
                }
                tags::BODY_LENGTH => {
                    body_length = value_str
                        .parse::<usize>()
                        .map_err(|_| anyhow!("BodyLength '{}' is not a valid number", value_str))?;
                }
                tags::MSG_TYPE => {
                    msg_type = FixMsgType::parse_msg_type(value_str);
                }
                tags::CHECK_SUM => {
                    // Stop parsing at CheckSum.
                    break;
                }
                _ => {
                    // Store other fields.
                    fields.insert(tag, value_str.to_string());
                }
            }

            cursor = soh_pos;
        }

        // Extract the checksum.
        let checksum = extract_checksum(data)?;

        // Validate required fields.
        if begin_string.is_empty() {
            return Err(anyhow!("missing BeginString (tag 8)"));
        }
        if body_length == 0 {
            return Err(anyhow!("missing BodyLength (tag 9)"));
        }

        Ok(FixMessage {
            begin_string,
            body_length,
            msg_type,
            fields,
            checksum,
            raw_bytes: data.to_vec(),
        })
    }

    /// Validates the checksum.
    ///
    /// # Returns
    /// - `true`: Checksum is correct.
    /// - `false`: Checksum is incorrect.
    pub fn verify_checksum(&self) -> bool {
        let computed = compute_checksum(&self.raw_bytes);
        computed == self.checksum
    }

    /// Serializes to FIX format.
    ///
    /// # Returns
    /// Complete FIX message bytes.
    pub fn serialize(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(256);

        // 1. BeginString (tag 8)
        buf.extend_from_slice(format!("8={}\x01", self.begin_string).as_bytes());

        // 2. Build the body; calculate its length later.
        let mut body = Vec::with_capacity(128);

        // MsgType (tag 35) must be the first body field.
        body.extend_from_slice(format!("35={}\x01", self.msg_type.as_str()).as_bytes());

        // Other fields sorted by tag number.
        let mut sorted_fields: Vec<_> = self.fields.iter().collect();
        sorted_fields.sort_by_key(|(tag, _)| *tag);

        for (tag, value) in sorted_fields {
            // Skip special tags already handled.
            if *tag == tags::BEGIN_STRING
                || *tag == tags::BODY_LENGTH
                || *tag == tags::MSG_TYPE
                || *tag == tags::CHECK_SUM
            {
                continue;
            }
            body.extend_from_slice(format!("{}={}\x01", tag, value).as_bytes());
        }

        // 3. BodyLength (tag 9)
        let body_length = body.len();
        buf.extend_from_slice(format!("9={}\x01", body_length).as_bytes());

        // 4. Body
        buf.extend_from_slice(&body);

        // 5. Calculate CheckSum (tag 10) from all preceding bytes.
        let checksum = compute_checksum(&buf);
        buf.extend_from_slice(format!("10={}\x01", checksum).as_bytes());

        buf
    }
}

/// FIX packet structure.
///
/// Represents a packet that may contain multiple FIX messages.
#[derive(Debug, Clone)]
pub struct FixPacket {
    /// All FIX messages in the packet.
    pub messages: Vec<FixMessage>,
    /// Raw packet bytes.
    pub raw_bytes: Vec<u8>,
}

impl FixPacket {
    /// Returns the number of messages.
    pub fn message_count(&self) -> usize {
        self.messages.len()
    }

    /// Parses a FIX packet from complete bytes, supporting multiple messages.
    ///
    /// Uses FixStreamParser for zero-framing parsing.
    ///
    /// # Arguments
    /// - `data`: Complete packet data.
    ///
    /// # Returns
    /// - `Ok(FixPacket)`: Parsed packet.
    /// - `Err`: Parse failure or unparsed trailing data.
    pub fn parse(data: &[u8]) -> Result<Self> {
        let mut parser = FixStreamParser::new();
        parser.append(data);

        let messages = parser.parse_all_available()?;

        if messages.is_empty() {
            return Err(anyhow!("no valid FIX messages found in packet"));
        }

        // Check for unparsed trailing data.
        if !parser.is_empty() {
            return Err(anyhow!(
                "packet has {} unparsed bytes at the end",
                parser.remaining_len()
            ));
        }

        Ok(FixPacket {
            messages,
            raw_bytes: data.to_vec(),
        })
    }
}
