//! Checksum computation: FIX message checksum and quote-envelope XOR.
//!
//! Both are pure computations that "scan a span of bytes and produce a check value". How packets
//! are framed, whether an error should bail or degrade to a warning, and how the stripped slice
//! is passed on all stay in their respective codecs; only value computation lives here.

/// Computes the FIX checksum (public function, for Gateway use)
///
/// # Checksum computation rules
///
/// The checksum is the sum of all bytes from BeginString (tag 8) up to just before the CheckSum
/// tag (tag 10), taken modulo 256 and formatted as a 3-digit string.
///
/// # Parameters
/// - `data`: the complete FIX message bytes
///
/// # Returns
/// - A 3-digit string, e.g. "123", "001"
pub fn compute_checksum(data: &[u8]) -> String {
    // Find the position of "10=" (start of the CheckSum tag)
    let end = data.windows(3).position(|w| w == b"10=").unwrap_or(data.len());

    // Compute the sum
    let sum: u32 = data[..end].iter().map(|&b| b as u32).sum();

    // Modulo 256, formatted as 3 digits
    format!("{:03}", sum % 256)
}

/// XOR checksum (consistent with the specification's definition): cumulative XOR of all bytes.
///
/// The caller is responsible for slicing out "the 2nd byte through the last byte of BODY",
/// **excluding** ESC, excluding the XOR byte itself, and excluding the TERMINAL CRLF.
pub fn xor_checksum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |acc, b| acc ^ *b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fix_checksum_is_the_byte_sum_modulo_256() {
        assert_eq!(compute_checksum(b""), "000");
        assert_eq!(compute_checksum(&[1u8, 2, 3]), "006");
        // 255 + 1 = 256 → 0
        assert_eq!(compute_checksum(&[255u8, 1]), "000");
    }

    #[test]
    fn fix_checksum_is_always_three_digits() {
        for data in [&b""[..], &[0u8][..], &[255u8; 4][..], &[255u8; 300][..]] {
            let s = compute_checksum(data);
            assert_eq!(s.len(), 3, "data_len={}", data.len());
            assert!(s.chars().all(|c| c.is_ascii_digit()));
        }
    }

    #[test]
    fn fix_checksum_stops_at_the_checksum_tag() {
        // Bytes after "10=" are not included in the sum -- the checksum field must not
        // participate in its own computation
        let with_tag = b"8=FIX\x0110=999\x01";
        let without_tag = b"8=FIX\x01";
        assert_eq!(compute_checksum(with_tag), compute_checksum(without_tag));
    }

    #[test]
    fn xor_checksum_folds_every_byte() {
        assert_eq!(xor_checksum(b""), 0);
        assert_eq!(xor_checksum(&[0x0fu8]), 0x0f);
        assert_eq!(xor_checksum(&[0x0fu8, 0xf0]), 0xff);
        // The same byte appearing twice cancels itself out
        assert_eq!(xor_checksum(&[0xabu8, 0xab]), 0);
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        /// Without a CheckSum tag, the checksum equals the sum of all bytes modulo 256.
        #[test]
        fn fix_checksum_is_the_byte_sum_modulo_256(
            data in prop::collection::vec(0u8..=0x2f, 0..64)
        ) {
            // The 0x2f upper bound of the value domain guarantees the bytes can never
            // assemble into ASCII "10=" (0x31 0x30 0x3d)
            let sum: u32 = data.iter().map(|b| u32::from(*b)).sum();
            prop_assert_eq!(compute_checksum(&data), format!("{:03}", sum % 256));
        }

        /// The checksum string is always 3 digits; no input panics.
        #[test]
        fn fix_checksum_is_always_three_digits(data in prop::collection::vec(any::<u8>(), 0..256)) {
            let s = compute_checksum(&data);
            prop_assert_eq!(s.len(), 3);
            prop_assert!(s.chars().all(|c| c.is_ascii_digit()));
        }

        /// The XOR envelope check equals byte-by-byte folding, and any data concatenated with
        /// itself must yield 0.
        #[test]
        fn xor_checksum_folds_every_byte(data in prop::collection::vec(any::<u8>(), 0..256)) {
            let expect = data.iter().fold(0u8, |acc, b| acc ^ *b);
            prop_assert_eq!(xor_checksum(&data), expect);
            let mut doubled = data.clone();
            doubled.extend_from_slice(&data);
            prop_assert_eq!(xor_checksum(&doubled), 0);
        }
    }
}
