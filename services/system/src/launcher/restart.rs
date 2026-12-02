//! Restart decisions of a child under `restart = "on-failure"`.
//!
//! | Exit | Decision |
//! |---|---|
//! | a code in `restart_prevent_exit` (default `0` normal stop, `2` configuration error, `6` migration failed or schema mismatch) | no restart; logged as an error, an operator must act |
//! | any other code (`3` file I/O, `4` listener, `5` runtime, `101` panic, …) or a termination by a signal | restart after `restart_initial_ms`, doubling up to `restart_max_ms` |
//! | the exit after `restart_burst` failures inside `restart_window_ms` | give up (`child.restart.gave_up`) |
//!
//! A failure is a restarted exit or a readiness probe that timed out after a restart (the
//! process is then left running, not restarted again). Failures older than the window no longer
//! count, and a child that runs a whole window without a failure starts from zero, with the
//! first wait again.
//!
//! # Exit status by platform
//!
//! The launcher polls `Child::try_wait`, which reaps the child and returns its `ExitStatus`.
//!
//! | Platform | `ExitStatus` |
//! |---|---|
//! | Unix | `code()` is the exit code (0–255) of a process that called `exit` (a Rust panic in `main` exits with `101`); it is `None` for a process terminated by a signal, whose number `signal()` gives (`SIGKILL` 9 from the OOM killer or `kill -9`, `SIGSEGV` 11, `SIGABRT` 6 from `panic = "abort"`; signal 6 is not exit code 6) |
//! | Windows | there are no signals: `code()` is always the process exit code, a `u32` read as `i32`. `exit(n)` gives `n`, a panic `101`; a process killed with `TerminateProcess` (Task Manager, `taskkill /F`, the launcher's own kill) exits with the code given to it, usually `1`; an unhandled exception exits with its NTSTATUS, e.g. `0xC0000005` access violation (`-1073741819`), `0xC0000409` fast fail or abort (`-1073740791`), `0xC000013A` Ctrl+C (`-1073741510`) |
//!
//! None of the Windows-only codes is 0, 2 or 6, so a crashed or killed child is restarted on
//! both platforms.

use std::collections::VecDeque;
use std::process::ExitStatus;
use std::time::Duration;

use kunlun_common::backoff::ExponentialBackoff;
use tokio::time::Instant;

use crate::config::{RestartMode, RestartSpec};

/// How a child ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitKind {
    /// It exited with this code.
    Code(i32),
    /// It was terminated by this signal (Unix).
    Signal(i32),
    /// It could not be started again (spawn failed), or the status is unknown.
    Unknown,
}

impl ExitKind {
    /// The kind of `status`.
    pub fn of(status: &ExitStatus) -> Self {
        if let Some(c) = status.code() {
            return ExitKind::Code(c);
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            if let Some(s) = status.signal() {
                return ExitKind::Signal(s);
            }
        }
        ExitKind::Unknown
    }

    /// The exit code, if it exited with one.
    pub fn code(self) -> Option<i32> {
        match self {
            ExitKind::Code(c) => Some(c),
            _ => None,
        }
    }
}

impl std::fmt::Display for ExitKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExitKind::Code(c) => write!(f, "{c}"),
            ExitKind::Signal(s) => write!(f, "signal:{s}"),
            ExitKind::Unknown => f.write_str("unknown"),
        }
    }
}

/// What to do after an exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    /// Leave the child down.
    Stay {
        /// Why, for the log.
        why: &'static str,
    },
    /// Start it again after `delay`.
    Restart {
        /// Failures inside the window, this one included.
        attempt: u32,
        /// Wait before the restart.
        delay: Duration,
    },
    /// Too many failures inside the window.
    GiveUp {
        /// Failures inside the window.
        failures: u32,
    },
}

/// The failure count and the backoff of one child.
pub struct RestartState {
    spec: RestartSpec,
    failures: VecDeque<Instant>,
    backoff: ExponentialBackoff,
}

impl RestartState {
    /// No failure yet.
    pub fn new(spec: RestartSpec) -> Self {
        let backoff = ExponentialBackoff::new(spec.initial, spec.max);
        Self {
            spec,
            failures: VecDeque::new(),
            backoff,
        }
    }

    /// The rules.
    pub fn spec(&self) -> &RestartSpec {
        &self.spec
    }

    /// Whether the child restarts at all.
    pub fn restarts(&self) -> bool {
        self.spec.mode == RestartMode::OnFailure
    }

    /// Failures inside the window at `now`.
    pub fn failures(&mut self, now: Instant) -> u32 {
        self.prune(now);
        self.failures.len() as u32
    }

    fn prune(&mut self, now: Instant) {
        while self
            .failures
            .front()
            .is_some_and(|t| now.saturating_duration_since(*t) >= self.spec.window)
        {
            self.failures.pop_front();
        }
        if self.failures.is_empty() {
            self.backoff.reset_to(self.spec.initial);
        }
    }

    /// The child has run since `since` without a failure; after a whole window the count
    /// starts from zero. Returns whether this call reset it.
    pub fn on_running(&mut self, since: Instant, now: Instant) -> bool {
        if self.failures.is_empty() || now.saturating_duration_since(since) < self.spec.window {
            return false;
        }
        self.failures.clear();
        self.backoff.reset_to(self.spec.initial);
        true
    }

    /// The readiness probe after a restart timed out: one more failure.
    pub fn on_probe_timeout(&mut self, now: Instant) -> u32 {
        self.prune(now);
        self.failures.push_back(now);
        self.failures.len() as u32
    }

    /// The child that started at `started` ended as `kind` at `now`.
    pub fn on_exit(&mut self, kind: ExitKind, started: Instant, now: Instant) -> Decision {
        if !self.restarts() {
            return Decision::Stay { why: "restart = never" };
        }
        if kind.code().is_some_and(|c| self.spec.prevent_exit.contains(&c)) {
            return Decision::Stay {
                why: "the exit code is in restart_prevent_exit",
            };
        }
        self.on_running(started, now);
        self.prune(now);
        let failures = self.failures.len() as u32;
        if failures >= self.spec.burst {
            return Decision::GiveUp { failures };
        }
        self.failures.push_back(now);
        let delay = self.backoff.current();
        self.backoff.advance();
        Decision::Restart {
            attempt: failures + 1,
            delay,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(burst: u32) -> RestartSpec {
        RestartSpec {
            mode: RestartMode::OnFailure,
            prevent_exit: vec![0, 2, 6],
            initial: Duration::from_secs(2),
            max: Duration::from_secs(60),
            burst,
            window: Duration::from_secs(600),
        }
    }

    #[test]
    fn prevented_codes_stay_down_and_others_restart_with_a_growing_wait() {
        let t0 = Instant::now();
        let mut r = RestartState::new(spec(5));
        for code in [0, 2, 6] {
            assert!(
                matches!(r.on_exit(ExitKind::Code(code), t0, t0), Decision::Stay { .. }),
                "exit {code}"
            );
        }
        assert_eq!(r.failures(t0), 0, "a prevented exit is no failure");
        let waits: Vec<u64> = (0..5)
            .map(|i| {
                match r.on_exit(
                    if i == 2 { ExitKind::Signal(9) } else { ExitKind::Code(5) },
                    t0,
                    t0 + Duration::from_secs(i),
                ) {
                    Decision::Restart { attempt, delay } => {
                        assert_eq!(attempt as u64, i + 1);
                        delay.as_secs()
                    }
                    other => panic!("{other:?}"),
                }
            })
            .collect();
        assert_eq!(waits, [2, 4, 8, 16, 32]);
        // The sixth exit inside the window gives up.
        assert_eq!(
            r.on_exit(ExitKind::Code(101), t0, t0 + Duration::from_secs(9)),
            Decision::GiveUp { failures: 5 }
        );
        assert!(matches!(
            RestartState::new(RestartSpec {
                mode: RestartMode::Never,
                ..spec(5)
            })
            .on_exit(ExitKind::Code(5), t0, t0),
            Decision::Stay { .. }
        ));
    }

    #[test]
    fn the_wait_is_capped_and_the_count_resets_after_a_healthy_window() {
        let t0 = Instant::now();
        let mut r = RestartState::new(spec(20));
        let mut last = Duration::ZERO;
        for i in 0..8 {
            if let Decision::Restart { delay, .. } = r.on_exit(ExitKind::Code(5), t0, t0 + Duration::from_secs(i)) {
                last = delay;
            }
        }
        assert_eq!(last, Duration::from_secs(60), "capped at restart_max_ms");
        // Running a whole window without a failure: the next exit is the first again.
        let started = t0 + Duration::from_secs(10);
        assert!(!r.on_running(started, started + Duration::from_secs(599)));
        assert!(r.on_running(started, started + Duration::from_secs(600)));
        assert_eq!(
            r.on_exit(ExitKind::Code(5), started, started + Duration::from_secs(601)),
            Decision::Restart {
                attempt: 1,
                delay: Duration::from_secs(2)
            }
        );
        // A probe timeout counts as a failure.
        let mut r = RestartState::new(spec(2));
        assert_eq!(
            r.on_exit(ExitKind::Code(5), t0, t0),
            Decision::Restart {
                attempt: 1,
                delay: Duration::from_secs(2)
            }
        );
        assert_eq!(r.on_probe_timeout(t0 + Duration::from_secs(3)), 2);
        assert_eq!(
            r.on_exit(ExitKind::Code(5), t0, t0 + Duration::from_secs(4)),
            Decision::GiveUp { failures: 2 }
        );
        // Failures older than the window drop out.
        let mut r = RestartState::new(spec(1));
        assert!(matches!(r.on_exit(ExitKind::Code(5), t0, t0), Decision::Restart { .. }));
        assert_eq!(r.failures(t0 + Duration::from_secs(600)), 0);
    }

    #[test]
    fn exit_kinds_read_the_platform_status() {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("--no-such-flag")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        // libtest refuses an unknown flag with exit code 101 on every platform.
        assert_eq!(ExitKind::of(&status), ExitKind::Code(101));
        assert_eq!(ExitKind::Signal(9).to_string(), "signal:9");
        assert_eq!(ExitKind::Code(-1073741819).code(), Some(-1073741819));
    }
}
