//! Shared helpers for low-level TCP socket options.
//!
//! Includes:
//! - `set_so_linger_force_rst`: Sets SO_LINGER to `(l_onoff=1, l_linger=0)` so dropping
//!   the socket sends RST and avoids TIME_WAIT.
//! - `libc_eaddrnotavail`: Cross-platform EADDRNOTAVAIL errno abstraction.
//! - `recv_queue_len` / `socket_queue_stats`: Read-only snapshots of unread receive
//!   bytes and kernel buffer limits, useful for checking fixed-frame read sizes.
//!
//! Rationale: when a peer requires a fixed `(src_ip, src_port)`, an ephemeral port is
//! unavailable. Reusing the same four-tuple during the roughly 60-second TIME_WAIT
//! period can make connect fail with EADDRNOTAVAIL. Zero-linger close sends RST rather
//! than FIN, avoiding TIME_WAIT and allowing immediate reconnect.
//!
//! Side effect: unsent kernel-buffered bytes are discarded. Callers should drain the
//! application channel before dropping the socket to minimize data loss.

#[cfg(unix)]
use tokio::net::TcpStream;
#[cfg(windows)]
use tokio::net::TcpStream;

/// Cross-platform errno value for EADDRNOTAVAIL.
///
/// Errno values differ by platform:
/// - Linux: 99
/// - macOS / BSD: 49
/// - Windows: WSAEADDRNOTAVAIL = 10049
///
/// Uses libc constants instead of hardcoded values.
#[cfg(unix)]
#[inline]
pub fn libc_eaddrnotavail() -> i32 {
    libc::EADDRNOTAVAIL
}

/// On Windows, EADDRNOTAVAIL corresponds to WSAEADDRNOTAVAIL (10049).
#[cfg(windows)]
#[inline]
pub fn libc_eaddrnotavail() -> i32 {
    10049
}

/// Sets SO_LINGER to `l_onoff=1, l_linger=0` so close sends RST and avoids TIME_WAIT.
///
/// Use only when avoiding TIME_WAIT is required and dropping unsent kernel bytes is
/// acceptable, such as a FIX broker that requires a fixed source port.
///
/// On Windows this currently returns Ok without changing the socket: Windows TCPSocket
/// does not provide an exact equivalent to Unix zero-linger RST behavior, and the OS
/// handles TIME_WAIT for reconnects in this case.
#[cfg(unix)]
pub fn set_so_linger_force_rst(stream: &TcpStream) -> std::io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let fd = stream.as_raw_fd();
    let l = libc::linger {
        l_onoff: 1,
        l_linger: 0,
    };
    let r = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_LINGER,
            &l as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::linger>() as libc::socklen_t,
        )
    };
    if r != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// Non-Unix fallback: returns Ok without changing caller behavior.
#[cfg(not(unix))]
pub fn set_so_linger_force_rst(_stream: &TcpStream) -> std::io::Result<()> {
    Ok(())
}

/// Buffer state snapshot for one connection, used to assess whether the application
/// reads as quickly as the peer sends.
///
/// `recv_queue` counts bytes received by the kernel but **not yet read by the
/// application**. If a fixed-frame protocol under-reads each response, leftover
/// bytes accumulate here; sustained growth indicates a read-size mismatch.
/// `rcv_buf` and `snd_buf` are kernel buffer limits. A receive queue approaching
/// its buffer limit indicates that the TCP receive window may close.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SocketQueueStats {
    /// Received bytes not yet read by the application; `None` if unavailable.
    pub recv_queue: Option<u32>,
    /// Actual SO_RCVBUF value; `None` if unavailable.
    pub rcv_buf: Option<usize>,
    /// Actual SO_SNDBUF value; `None` if unavailable.
    pub snd_buf: Option<usize>,
}

impl SocketQueueStats {
    /// Display value for `recv_queue`, using `-1` when unavailable to keep logs numeric.
    pub fn recv_queue_or_unknown(&self) -> i64 {
        self.recv_queue.map(i64::from).unwrap_or(-1)
    }

    /// Display value for `rcv_buf`, or `-1` when unavailable.
    pub fn rcv_buf_or_unknown(&self) -> i64 {
        self.rcv_buf.map(|v| v as i64).unwrap_or(-1)
    }

    /// Display value for `snd_buf`, or `-1` when unavailable.
    pub fn snd_buf_or_unknown(&self) -> i64 {
        self.snd_buf.map(|v| v as i64).unwrap_or(-1)
    }
}

/// Reads the number of bytes in the receive queue not yet consumed by the application.
///
/// Read-only: consumes no bytes and changes no socket state, so it can be called
/// before or after a read. Returns `None` on non-Unix platforms or ioctl failure;
/// callers should treat that as unavailable, not zero.
#[cfg(unix)]
pub fn recv_queue_len(stream: &TcpStream) -> Option<u32> {
    use std::os::unix::io::AsRawFd;
    let mut pending: libc::c_int = 0;
    let r = unsafe { libc::ioctl(stream.as_raw_fd(), libc::FIONREAD, &mut pending) };
    if r != 0 || pending < 0 {
        return None;
    }
    Some(pending as u32)
}

/// Non-Unix fallback: no equivalent FIONREAD observation; returns `None`.
#[cfg(not(unix))]
pub fn recv_queue_len(_stream: &TcpStream) -> Option<u32> {
    None
}

/// Captures receive queue depth and kernel buffer limits for a connection.
///
/// Each field is queried independently; one failure yields `None` only for that field.
pub fn socket_queue_stats(stream: &TcpStream) -> SocketQueueStats {
    let sock = socket2::SockRef::from(stream);
    SocketQueueStats {
        recv_queue: recv_queue_len(stream),
        rcv_buf: sock.recv_buffer_size().ok(),
        snd_buf: sock.send_buffer_size().ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eaddrnotavail_returns_platform_constant() {
        let v = libc_eaddrnotavail();
        // Any known value is acceptable: Linux=99, macOS/BSD=49, Windows=10049.
        assert!(v == 99 || v == 49 || v == 10049, "unexpected EADDRNOTAVAIL value: {v}",);
    }

    #[cfg(unix)]
    #[test]
    fn eaddrnotavail_matches_libc_constant() {
        assert_eq!(libc_eaddrnotavail(), libc::EADDRNOTAVAIL);
    }

    #[test]
    fn queue_stats_unknown_fields_render_as_minus_one() {
        let s = SocketQueueStats::default();
        assert_eq!(s.recv_queue_or_unknown(), -1);
        assert_eq!(s.rcv_buf_or_unknown(), -1);
        assert_eq!(s.snd_buf_or_unknown(), -1);
    }

    #[test]
    fn queue_stats_known_fields_render_as_values() {
        let s = SocketQueueStats {
            recv_queue: Some(448),
            rcv_buf: Some(131072),
            snd_buf: Some(65536),
        };
        assert_eq!(s.recv_queue_or_unknown(), 448);
        assert_eq!(s.rcv_buf_or_unknown(), 131072);
        assert_eq!(s.snd_buf_or_unknown(), 65536);
    }

    /// After the peer writes but before a local read, the receive queue should show unread bytes.
    #[cfg(unix)]
    #[tokio::test]
    async fn recv_queue_len_reflects_unread_bytes() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let _ = sock.write_all(&[b' '; 512]).await;
                let _ = sock.flush().await;
                tokio::time::sleep(std::time::Duration::from_millis(300)).await;
            }
        });
        let conn = TcpStream::connect(addr).await.unwrap();
        // Allow the peer's write to reach the kernel receive buffer.
        for _ in 0..50 {
            if recv_queue_len(&conn).unwrap_or(0) > 0 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        let pending = recv_queue_len(&conn).expect("FIONREAD should be available on Unix");
        assert!(pending > 0, "receive queue should contain unread peer data");
    }

    /// Snapshot fields are queried independently; kernel buffer limits should be available everywhere.
    #[tokio::test]
    async fn socket_queue_stats_reports_buffer_limits() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let _ = listener.accept().await;
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        });
        let conn = TcpStream::connect(addr).await.unwrap();
        let stats = socket_queue_stats(&conn);
        assert!(stats.rcv_buf.is_some(), "SO_RCVBUF should be readable");
        assert!(stats.snd_buf.is_some(), "SO_SNDBUF should be readable");
    }
}
