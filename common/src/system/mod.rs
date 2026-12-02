//! System resource utilities: file descriptor limits, listen backlog, accept error classification, and CPU core queries.

pub mod cpu;
pub mod fd_limit;

pub use cpu::*;

pub use fd_limit::{
    classify_accept_error, count_open_fds, nofile_limits, raise_nofile_to_hard, somaxconn, AcceptErrorKind,
    NofileLimits, NofileRaise,
};
