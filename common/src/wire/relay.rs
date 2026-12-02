//! Initial header for gateway → dispatch relay connections (K2).
//!
//! For each Internet client, the gateway opens a TCP connection to the dispatch relay
//! listener. It first writes a fixed 32-byte header containing the client's actual
//! address and the gateway accept time, then relays client frame v1 traffic in both
//! directions. The first frame must be Login.
//!
//! ```text
//! offset  size  field
//! 0       4     magic = "KLRH"
//! 4       1     version = 1
//! 5       1     ip_family: 4 = IPv4, 6 = IPv6
//! 6       16    client IP (IPv4 uses the first 4 bytes, then 12 zero bytes; IPv6 uses all 16)
//! 22      2     client port (big-endian u16)
//! 24      8     gateway accept time (Unix milliseconds, big-endian u64)
//! ```
//!
//! Design:
//! - Fixed length lets the receiver use one `read_exact` without parsing a length field.
//! - Magic and version come first so a wrong connection or format can be rejected early.
//! - IPv4-mapped addresses (`::ffff:a.b.c.d`) from a dual-stack listener are normalized
//!   to IPv4 before encoding.
//! - Uses only the standard library. The gateway encoder and dispatch decoder share
//!   this implementation and golden-vector tests.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Magic bytes at the start of the header.
pub const RELAY_HEADER_MAGIC: [u8; 4] = *b"KLRH";
/// Current header version.
pub const RELAY_HEADER_VERSION: u8 = 1;
/// Total header length in bytes.
pub const RELAY_HEADER_LEN: usize = 32;

const FAMILY_V4: u8 = 4;
const FAMILY_V6: u8 = 6;

/// Relay header contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayHeader {
    /// Client IP as observed by the gateway on accept.
    pub client_ip: IpAddr,
    /// Client port.
    pub client_port: u16,
    /// Gateway accept time in Unix milliseconds.
    pub accept_ts_ms: u64,
}

/// Header parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayHeaderError {
    /// Magic mismatch, usually a wrong port or a peer other than the gateway.
    BadMagic([u8; 4]),
    /// Unsupported version.
    UnsupportedVersion(u8),
    /// Unknown address family.
    BadFamily(u8),
    /// Nonzero padding after an IPv4 address.
    NonZeroPadding,
}

impl fmt::Display for RelayHeaderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RelayHeaderError::BadMagic(m) => write!(f, "relay header magic mismatch: {m:02x?}"),
            RelayHeaderError::UnsupportedVersion(v) => write!(f, "unsupported relay header version {v}"),
            RelayHeaderError::BadFamily(v) => write!(f, "unknown address family {v}"),
            RelayHeaderError::NonZeroPadding => write!(f, "nonzero padding after IPv4 address"),
        }
    }
}

impl std::error::Error for RelayHeaderError {}

impl RelayHeader {
    /// Creates a header from the client address and accept time, normalizing IPv4-mapped addresses.
    pub fn new(client: SocketAddr, accept_ts_ms: u64) -> Self {
        Self {
            client_ip: client.ip().to_canonical(),
            client_port: client.port(),
            accept_ts_ms,
        }
    }

    /// Client socket address.
    pub fn client_addr(&self) -> SocketAddr {
        SocketAddr::new(self.client_ip, self.client_port)
    }

    /// Encodes as exactly 32 bytes.
    pub fn encode(&self) -> [u8; RELAY_HEADER_LEN] {
        let mut out = [0u8; RELAY_HEADER_LEN];
        out[0..4].copy_from_slice(&RELAY_HEADER_MAGIC);
        out[4] = RELAY_HEADER_VERSION;
        match self.client_ip.to_canonical() {
            IpAddr::V4(ip) => {
                out[5] = FAMILY_V4;
                out[6..10].copy_from_slice(&ip.octets());
            }
            IpAddr::V6(ip) => {
                out[5] = FAMILY_V6;
                out[6..22].copy_from_slice(&ip.octets());
            }
        }
        out[22..24].copy_from_slice(&self.client_port.to_be_bytes());
        out[24..32].copy_from_slice(&self.accept_ts_ms.to_be_bytes());
        out
    }

    /// Decodes from 32 bytes.
    pub fn decode(buf: &[u8; RELAY_HEADER_LEN]) -> Result<Self, RelayHeaderError> {
        let magic = [buf[0], buf[1], buf[2], buf[3]];
        if magic != RELAY_HEADER_MAGIC {
            return Err(RelayHeaderError::BadMagic(magic));
        }
        if buf[4] != RELAY_HEADER_VERSION {
            return Err(RelayHeaderError::UnsupportedVersion(buf[4]));
        }
        let client_ip = match buf[5] {
            FAMILY_V4 => {
                if buf[10..22].iter().any(|b| *b != 0) {
                    return Err(RelayHeaderError::NonZeroPadding);
                }
                IpAddr::V4(Ipv4Addr::new(buf[6], buf[7], buf[8], buf[9]))
            }
            FAMILY_V6 => {
                let mut octets = [0u8; 16];
                octets.copy_from_slice(&buf[6..22]);
                IpAddr::V6(Ipv6Addr::from(octets))
            }
            other => {
                return Err(RelayHeaderError::BadFamily(other));
            }
        };
        let client_port = u16::from_be_bytes([buf[22], buf[23]]);
        let mut ts = [0u8; 8];
        ts.copy_from_slice(&buf[24..32]);
        Ok(Self {
            client_ip,
            client_port,
            accept_ts_ms: u64::from_be_bytes(ts),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden vector that fails if the wire encoding changes.
    const GOLDEN_V4: [u8; RELAY_HEADER_LEN] = [
        b'K', b'L', b'R', b'H', 1, 4, 127, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x30, 0x39, 0, 0, 0x01, 0x8f,
        0x3c, 0x2a, 0x1b, 0x00,
    ];

    #[test]
    fn golden_vector_v4() {
        let h = RelayHeader {
            client_ip: IpAddr::V4(Ipv4Addr::LOCALHOST),
            client_port: 12345,
            accept_ts_ms: 0x0000_018f_3c2a_1b00,
        };
        assert_eq!(h.encode(), GOLDEN_V4);
        assert_eq!(RelayHeader::decode(&GOLDEN_V4).unwrap(), h);
    }

    #[test]
    fn round_trip_v6() {
        let addr: SocketAddr = "[2001:db8::7]:4000".parse().unwrap();
        let h = RelayHeader::new(addr, 1_700_000_000_123);
        let bytes = h.encode();
        assert_eq!(bytes[5], 6);
        let back = RelayHeader::decode(&bytes).unwrap();
        assert_eq!(back, h);
        assert_eq!(back.client_addr(), addr);
    }

    #[test]
    fn mapped_v4_is_canonicalized() {
        let addr: SocketAddr = "[::ffff:127.0.0.1]:9000".parse().unwrap();
        let h = RelayHeader::new(addr, 1);
        assert_eq!(h.client_ip, IpAddr::V4(Ipv4Addr::LOCALHOST));
        assert_eq!(h.encode()[5], 4);
    }

    #[test]
    fn rejects_bad_magic_version_family_padding() {
        let good = RelayHeader::new("127.0.0.1:1".parse().unwrap(), 5).encode();

        let mut b = good;
        b[0] = b'X';
        assert!(matches!(RelayHeader::decode(&b), Err(RelayHeaderError::BadMagic(_))));

        let mut b = good;
        b[4] = 2;
        assert_eq!(RelayHeader::decode(&b), Err(RelayHeaderError::UnsupportedVersion(2)));

        let mut b = good;
        b[5] = 9;
        assert_eq!(RelayHeader::decode(&b), Err(RelayHeaderError::BadFamily(9)));

        let mut b = good;
        b[15] = 1;
        assert_eq!(RelayHeader::decode(&b), Err(RelayHeaderError::NonZeroPadding));
    }
}
