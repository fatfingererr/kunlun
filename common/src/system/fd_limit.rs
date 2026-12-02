//! Process file descriptor budget: raising `RLIMIT_NOFILE`, sampling usage,
//! and classifying accept errors.
//!
//! # Why services raise their own soft limit
//!
//! The `RLIMIT_NOFILE` soft limit caps open file descriptors, and each inbound TCP
//! connection uses at least one. A distribution default, often 1024, may be too low
//! for trading-session load. Deployment should set systemd `LimitNOFILE` or container
//! `--ulimit nofile`, but code cannot guarantee that. POSIX lets a process raise its
//! soft limit to the hard limit **without root**, so doing so at startup uses the
//! full allowance provided by the host even if deployment omitted the setting.
//!
//! Call timing has two requirements:
//!
//! 1. **Before binding any listener** so pending connections can use the raised limit.
//! 2. **Before calculating capacity from the fd budget** so calculations see the
//!    new limit rather than restricting themselves to a stale lower value.
//!
//! If the hard limit is also low, as in some containers, code cannot raise it.
//! [`NofileRaise::raised`] is then false; callers should log an actionable hint.
//!
//! # Platform scope
//!
//! `RLIMIT_NOFILE`, `/proc/self/fd`, and `/proc/sys/net/core/somaxconn` are Linux
//! facilities. Other platforms report "unsupported" rather than an error so
//! development builds run without misleading startup failure logs.

/// Result of attempting to raise `RLIMIT_NOFILE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NofileRaise {
    /// Soft limit before the attempt; zero if unsupported.
    pub before: u64,
    /// Soft limit after the attempt; zero if unsupported.
    pub after: u64,
    /// Hard limit, the upper bound for the soft limit; zero if unsupported.
    pub hard: u64,
    /// Whether this platform supports `RLIMIT_NOFILE`.
    pub supported: bool,
}

impl NofileRaise {
    /// Whether the soft limit actually increased.
    ///
    /// False means either the soft limit already equaled the hard limit or the
    /// platform is unsupported. Neither is an error; in the first case, a higher
    /// limit requires a deployment change.
    pub const fn raised(&self) -> bool {
        self.supported && self.after > self.before
    }
}

/// Current `RLIMIT_NOFILE` limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NofileLimits {
    /// Effective soft limit; zero if unsupported.
    pub soft: u64,
    /// Hard limit; zero if unsupported.
    pub hard: u64,
    /// Whether this platform supports `RLIMIT_NOFILE`.
    pub supported: bool,
}

// ---------------------------------------------------------------------------
// Linux implementation.
// ---------------------------------------------------------------------------

/// Reads current `RLIMIT_NOFILE` limits.
#[cfg(target_os = "linux")]
pub fn nofile_limits() -> std::io::Result<NofileLimits> {
    let rl = getrlimit_nofile()?;
    Ok(NofileLimits {
        soft: clamp_rlim(rl.rlim_cur),
        hard: clamp_rlim(rl.rlim_max),
        supported: true,
    })
}

/// Raises the `RLIMIT_NOFILE` soft limit to the hard limit.
///
/// Idempotent: if soft already equals hard, only reads the limits. Returns the
/// before, after, and maximum values for a startup summary.
#[cfg(target_os = "linux")]
pub fn raise_nofile_to_hard() -> std::io::Result<NofileRaise> {
    let mut rl = getrlimit_nofile()?;
    let before = clamp_rlim(rl.rlim_cur);
    let hard = clamp_rlim(rl.rlim_max);

    if rl.rlim_cur < rl.rlim_max {
        rl.rlim_cur = rl.rlim_max;
        // SAFETY: rl is a valid rlimit owned by this function; resource is a fixed constant.
        let rc = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &rl) };
        if rc != 0 {
            return Err(std::io::Error::last_os_error());
        }
    }

    // Read back the effective value: the kernel may clamp it to a global limit
    // such as `fs.nr_open`, below the requested value.
    let after = clamp_rlim(getrlimit_nofile()?.rlim_cur);
    Ok(NofileRaise {
        before,
        after,
        hard,
        supported: true,
    })
}

#[cfg(target_os = "linux")]
fn getrlimit_nofile() -> std::io::Result<libc::rlimit> {
    let mut rl = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: rl is a valid rlimit owned by this function; resource is a fixed constant.
    let rc = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(rl)
}

/// `RLIM_INFINITY` is all ones in u64; using it directly can overflow capacity
/// calculations. Clamp it to a still-large value safe for arithmetic.
#[cfg(target_os = "linux")]
#[allow(clippy::unnecessary_cast)]
const fn clamp_rlim(v: libc::rlim_t) -> u64 {
    const UNLIMITED_SENTINEL: u64 = 1 << 30;
    let v = v as u64;
    if v == (libc::RLIM_INFINITY as u64) || v > UNLIMITED_SENTINEL {
        UNLIMITED_SENTINEL
    } else {
        v
    }
}

/// Number of currently open file descriptors in this process.
///
/// Counts directory entries in `/proc/self/fd`, requiring a readdir. **Do not run
/// on every connection's hot path**; callers should cache or sample it. The result
/// excludes the directory fd opened by the read itself.
#[cfg(target_os = "linux")]
pub fn count_open_fds() -> Option<u64> {
    let entries = std::fs::read_dir("/proc/self/fd").ok()?;
    let n = entries.count() as u64;
    Some(n.saturating_sub(1))
}

/// Kernel `net.core.somaxconn` value.
///
/// This value caps listener backlog; reading it shows at startup whether the
/// requested backlog can actually take effect.
#[cfg(target_os = "linux")]
pub fn somaxconn() -> Option<u32> {
    std::fs::read_to_string("/proc/sys/net/core/somaxconn")
        .ok()?
        .trim()
        .parse()
        .ok()
}

// ---------------------------------------------------------------------------
// Non-Linux platforms report unsupported so cross-platform builds and startup logs stay accurate.
// ---------------------------------------------------------------------------

/// Reads current `RLIMIT_NOFILE`; reports unsupported on this platform.
#[cfg(not(target_os = "linux"))]
pub fn nofile_limits() -> std::io::Result<NofileLimits> {
    Ok(NofileLimits {
        soft: 0,
        hard: 0,
        supported: false,
    })
}

/// Raises the soft limit to the hard limit; no-op on this platform.
#[cfg(not(target_os = "linux"))]
pub fn raise_nofile_to_hard() -> std::io::Result<NofileRaise> {
    Ok(NofileRaise {
        before: 0,
        after: 0,
        hard: 0,
        supported: false,
    })
}

/// Open fd count; returns `None` here because `/proc` is unavailable.
#[cfg(not(target_os = "linux"))]
pub fn count_open_fds() -> Option<u64> {
    None
}

/// Kernel `net.core.somaxconn`; returns `None` here because `/proc` is unavailable.
#[cfg(not(target_os = "linux"))]
pub fn somaxconn() -> Option<u32> {
    None
}

// ---------------------------------------------------------------------------
// Accept error classification with a cross-platform API.
// ---------------------------------------------------------------------------

/// Errno for process fd exhaustion; non-Unix returns a sentinel that never matches.
#[cfg(unix)]
pub const fn emfile_code() -> i32 {
    libc::EMFILE
}

/// Errno for system-wide fd exhaustion; non-Unix returns a sentinel that never matches.
#[cfg(unix)]
pub const fn enfile_code() -> i32 {
    libc::ENFILE
}

/// Errno for process fd exhaustion; returns a nonmatching sentinel on this platform.
#[cfg(not(unix))]
pub const fn emfile_code() -> i32 {
    -1
}

/// Errno for system-wide fd exhaustion; returns a nonmatching sentinel on this platform.
#[cfg(not(unix))]
pub const fn enfile_code() -> i32 {
    -2
}

/// Classification of accept errors.
///
/// Each class needs separate counters and backoff. With fd exhaustion, a pending
/// connection stays in the accept queue, so the next `accept()` fails immediately;
/// retrying without a delay burns CPU. Other errors usually affect one pending
/// connection, and a retry can continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcceptErrorKind {
    /// Process fd limit exhausted (EMFILE).
    ProcessFdExhausted,
    /// System-wide fd limit exhausted (ENFILE).
    SystemFdExhausted,
    /// Other errors, such as a peer reset before accept or temporary resource shortage.
    Other,
}

impl AcceptErrorKind {
    /// Whether this is fd exhaustion; both errnos need backoff and log throttling.
    pub const fn is_fd_exhaustion(&self) -> bool {
        matches!(
            self,
            AcceptErrorKind::ProcessFdExhausted | AcceptErrorKind::SystemFdExhausted
        )
    }
}

/// Classifies an accept error by errno.
pub fn classify_accept_error(err: &std::io::Error) -> AcceptErrorKind {
    match err.raw_os_error() {
        Some(code) if code == emfile_code() => AcceptErrorKind::ProcessFdExhausted,
        Some(code) if code == enfile_code() => AcceptErrorKind::SystemFdExhausted,
        _ => AcceptErrorKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn raise_is_idempotent_and_reports_bounds() {
        let first = raise_nofile_to_hard().expect("raise should succeed");
        let second = raise_nofile_to_hard().expect("repeated raise should succeed");
        if !first.supported {
            assert_eq!(first.after, 0);
            assert!(!first.raised());
            return;
        }
        // After the first call, soft equals hard and cannot increase again.
        assert_eq!(second.before, second.after);
        assert!(first.after <= first.hard);
        assert!(!second.raised());
    }

    #[test]
    fn nofile_limits_matches_raise_result() {
        let raised = raise_nofile_to_hard().expect("raise should succeed");
        let limits = nofile_limits().expect("reading limits should succeed");
        assert_eq!(limits.supported, raised.supported);
        assert_eq!(limits.soft, raised.after);
    }

    #[test]
    fn classify_other_error_when_no_errno() {
        let err = std::io::Error::other("no errno");
        assert_eq!(classify_accept_error(&err), AcceptErrorKind::Other);
        assert!(!classify_accept_error(&err).is_fd_exhaustion());
    }

    #[test]
    fn classify_fd_exhaustion_from_raw_errno() {
        let emfile = std::io::Error::from_raw_os_error(emfile_code());
        let enfile = std::io::Error::from_raw_os_error(enfile_code());
        if cfg!(unix) {
            assert_eq!(classify_accept_error(&emfile), AcceptErrorKind::ProcessFdExhausted);
            assert_eq!(classify_accept_error(&enfile), AcceptErrorKind::SystemFdExhausted);
            assert!(classify_accept_error(&emfile).is_fd_exhaustion());
        }
    }

    #[test]
    fn count_open_fds_is_positive_on_linux() {
        let n = count_open_fds();
        if cfg!(target_os = "linux") {
            assert!(n.is_some_and(|n| n > 0), "/proc/self/fd should be readable on Linux");
        }
    }
}
