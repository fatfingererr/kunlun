//! Low-latency socket tuning (`TCP_QUICKACK` / `SO_BUSY_POLL`) for internal cross-machine links.
//!
//! These options are not exposed by tokio's safe API, so on Linux they are set directly via
//! `libc::setsockopt`; on non-Linux platforms the functions are no-ops so shared code still
//! type-checks cross-platform. All settings are best-effort: a kernel rejection (e.g. the
//! option is unsupported) is only logged at `debug` level and is not fatal.

/// Busy-poll duration for `SO_BUSY_POLL` (microseconds). Larger values wake receivers
/// faster but consume more CPU.
#[cfg(target_os = "linux")]
const INTERNAL_SOCKET_BUSY_POLL_USECS: libc::c_int = 50;

/// Apply low-latency tuning to a TCP socket on an internal cross-machine link.
///
/// - Always sets `TCP_QUICKACK`: disables delayed ACKs so request/response traffic gets
///   ACKs immediately. This flag is one-shot (the kernel turns it off automatically after
///   a few packets), so it is set once when the connection is established.
/// - When `busy_poll` is true, also sets `SO_BUSY_POLL`: busy-polls the receive path to
///   reduce epoll wakeup latency. This trades extra CPU for lower wakeup latency and only
///   makes sense for receiving sockets that actively read; pure senders should pass `false`.
#[cfg(target_os = "linux")]
pub fn tune_internal_socket<S: std::os::unix::io::AsRawFd>(sock: &S, busy_poll: bool) {
    let fd = std::os::unix::io::AsRawFd::as_raw_fd(sock);
    set_sockopt_int(fd, libc::IPPROTO_TCP, libc::TCP_QUICKACK, 1, "TCP_QUICKACK");
    if busy_poll {
        set_sockopt_int(
            fd,
            libc::SOL_SOCKET,
            libc::SO_BUSY_POLL,
            INTERNAL_SOCKET_BUSY_POLL_USECS,
            "SO_BUSY_POLL",
        );
    }
}

/// Set a socket option with a single `c_int` value; failures are only logged at debug
/// (best-effort).
#[cfg(target_os = "linux")]
fn set_sockopt_int(fd: libc::c_int, level: libc::c_int, optname: libc::c_int, val: libc::c_int, opt_label: &str) {
    // SAFETY: sets a c_int-sized socket option on a valid fd; optval points to the local
    // `val` and optlen is its size. setsockopt only reads the pointer during the call and
    // does not retain it.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            level,
            optname,
            std::ptr::addr_of!(val) as *const libc::c_void,
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        tracing::debug!("common.socktune: cfg.socktune.setsockopt.skip opt={opt_label} err=\"{err}\"");
    }
}

/// No-op on non-Linux platforms: keeps cross-platform type-checking intact.
#[cfg(not(target_os = "linux"))]
pub fn tune_internal_socket<S>(_sock: &S, _busy_poll: bool) {}
