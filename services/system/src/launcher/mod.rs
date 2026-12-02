//! Local child-service launcher.
//!
//! Start `kunlun-data`, then `kunlun-position`, then `kunlun-account`, then `kunlun-dispatch`, then
//! `kunlun-reply`, each with `--config <path>`. Probe readiness with TCP connect on configurable
//! addresses (defaults: data 9110, position 9120, account 9101, dispatch 9102, reply 4880). Log a
//! warning on probe timeout and continue. Log and skip missing binaries or child startup failures
//! without stopping system.
//!
//! A monitor checks every child each `monitor_interval_ms` (one second) with `try_wait`. A child
//! with `restart = "never"` (the default) is only logged when it exits. A child with
//! `restart = "on-failure"` (kunlun-data in the dev and compose configurations) is started again
//! with the same binary, `--config` and environment, by the rules of [`restart`]: exit codes in
//! `restart_prevent_exit` stay down, other exits and terminations by a signal restart after a
//! wait that starts at `restart_initial_ms` and doubles up to `restart_max_ms`, and the launcher
//! gives up after `restart_burst` failures inside `restart_window_ms`. After a restart the
//! readiness probe runs again in the background; its timeout counts as a failure but a process
//! that still runs is not restarted for it. The probe only shows that the listener is bound
//! (kunlun-data binds it before it connects to its databases); the store learns that
//! kunlun-data's system store is ready from its own K28 `open`.
//!
//! Every child's state is kept in a [`LauncherStatus`] (`/admin/launcher`, `/metrics`,
//! `store.status`), and kunlun-data's exits reach the store at once ([`status::DataSignal`]).
//!
//! Log events: `system.launcher: child.spawned|child.ready|child.probe.timeout|child.exited.unexpectedly|child.restart|child.restart.prevented|child.restart.gave_up|child.restart.reset|child.respawned|spawn.failed|child.stopping`.
//!
//! Stop children in reverse order (reply, dispatch, account, position, data) so upstream intake
//! stops first, position books the last report copies before it stops, and data stores the log
//! and audit records the others flush while stopping.
//! With `[launcher] enabled = false`, external managers such as systemd manage children instead.

pub mod binary;
pub mod process;
pub mod restart;
pub mod status;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::manager::model::ChildState;
use kunlun_common::tcp_probe::{probe_port_until, ProbeOutcome};
use tokio::process::Child;
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{error, info, warn};

use crate::config::{ChildKind, ChildSpec, LauncherConfig};
use restart::{Decision, ExitKind, RestartState};
pub use status::{DataSignal, LauncherStatus};

/// Where a managed child is.
enum Stage {
    /// The process runs (or its exit was not seen yet).
    Running,
    /// Waiting to start it again.
    Restarting {
        /// When.
        at: Instant,
    },
    /// Down for good: no restart rule, an excluded exit code, or given up.
    Down,
}

/// Child process managed by system.
pub struct ManagedChild {
    /// Service type.
    pub kind: ChildKind,
    /// Binary path.
    pub path: PathBuf,
    spec: ChildSpec,
    child: Option<Child>,
    stage: Stage,
    started: Instant,
    restart: RestartState,
    probe: Option<Probe>,
}

/// A readiness probe running after a restart.
struct Probe {
    task: JoinHandle<()>,
    outcome: oneshot::Receiver<ProbeOutcome>,
}

impl Probe {
    fn start(addr: String, timing: Timing) -> Self {
        let (tx, outcome) = oneshot::channel();
        let task = tokio::spawn(async move {
            let _ = tx.send(probe_port_until(&addr, timing.probe_timeout, timing.probe_interval).await);
        });
        Self { task, outcome }
    }
}

/// Timing of the launcher.
#[derive(Debug, Clone, Copy)]
struct Timing {
    probe_timeout: Duration,
    probe_interval: Duration,
    monitor: Duration,
}

/// Set of started child services.
pub struct Launcher {
    children: Arc<Mutex<Vec<ManagedChild>>>,
    monitor: Option<JoinHandle<()>>,
    status: LauncherStatus,
}

fn now_us() -> i64 {
    chrono::Utc::now().timestamp_micros()
}

impl Launcher {
    /// Manage no child services.
    pub fn empty() -> Self {
        let cfg = LauncherConfig {
            enabled: false,
            ..LauncherConfig::default()
        };
        Self {
            children: Arc::new(Mutex::new(Vec::new())),
            monitor: None,
            status: LauncherStatus::new(&cfg),
        }
    }

    /// Start configured children; return an empty set when `enabled = false`.
    pub async fn start(cfg: &LauncherConfig) -> Self {
        Self::start_with(cfg, LauncherStatus::new(cfg)).await
    }

    /// Start configured children, reporting into `status` (made from the same configuration).
    pub async fn start_with(cfg: &LauncherConfig, status: LauncherStatus) -> Self {
        if !cfg.enabled {
            info!("system.launcher: disabled");
            return Self {
                children: Arc::new(Mutex::new(Vec::new())),
                monitor: None,
                status,
            };
        }
        let timing = Timing {
            probe_timeout: cfg.probe_timeout(),
            probe_interval: cfg.probe_interval(),
            monitor: cfg.monitor_interval(),
        };
        let children = Arc::new(Mutex::new(Vec::new()));
        // The monitor runs while the later children start, so an early exit is seen at once.
        let monitor = Some(tokio::spawn(monitor(children.clone(), status.clone(), timing)));
        let mut names = Vec::new();
        for spec in cfg.specs() {
            if let Some(c) = start_one(&spec, timing, &status).await {
                names.push(c.kind.name());
                children.lock().await.push(c);
            }
        }
        info!("system.launcher: started n={} names={names:?}", names.len());
        Self {
            children,
            monitor,
            status,
        }
    }

    /// The children's status.
    pub fn status(&self) -> &LauncherStatus {
        &self.status
    }

    /// Child services still running.
    pub async fn running(&self) -> Vec<ChildKind> {
        let mut g = self.children.lock().await;
        let mut out = Vec::new();
        for c in g.iter_mut() {
            if let Some(child) = c.child.as_mut() {
                if matches!(child.try_wait(), Ok(None)) {
                    out.push(c.kind);
                }
            }
        }
        out
    }

    /// Stop all children in reverse order, waiting at most `grace` for each.
    pub async fn shutdown(self, grace: Duration) {
        if let Some(m) = self.monitor {
            m.abort();
        }
        let mut g = self.children.lock().await;
        while let Some(mut c) = g.pop() {
            if let Some(p) = c.probe.take() {
                p.task.abort();
            }
            if let Some(mut child) = c.child.take() {
                info!("system.launcher: child.stopping name={}", c.kind.name());
                process::terminate(c.kind.name(), &mut child, grace).await;
            }
            self.status.update(c.kind, false, |v| {
                v.state = ChildState::Stopped;
                v.pid = None;
                v.next_restart_us = None;
            });
        }
    }
}

async fn start_one(spec: &ChildSpec, timing: Timing, status: &LauncherStatus) -> Option<ManagedChild> {
    let name = spec.kind.name();
    let down = |status: &LauncherStatus| status.update(spec.kind, false, |v| v.state = ChildState::Exited);
    if !spec.enabled {
        info!("system.launcher: child.skipped name={name} reason=disabled");
        return None;
    }
    let Some(path) = binary::resolve(&spec.binary) else {
        error!(
            "system.launcher: binary.not.found name={name} binary={} searched={:?}",
            spec.binary,
            binary::search_dirs()
        );
        down(status);
        return None;
    };
    let child = match process::spawn(&path, &spec.config) {
        Ok(c) => c,
        Err(e) => {
            error!(
                "system.launcher: spawn.failed name={name} path=\"{}\" err=\"{e}\"",
                path.display()
            );
            down(status);
            return None;
        }
    };
    info!(
        "system.launcher: child.spawned name={name} pid={:?} path=\"{}\" config=\"{}\"",
        child.id(),
        path.display(),
        spec.config.display()
    );
    status.started(spec.kind, child.id(), false);
    let started = Instant::now();
    match probe_port_until(&spec.probe_addr, timing.probe_timeout, timing.probe_interval).await {
        ProbeOutcome::Ready { elapsed_ms } => {
            info!(
                "system.launcher: child.ready name={name} probe=\"{}\" ms={elapsed_ms}",
                spec.probe_addr
            );
        }
        ProbeOutcome::Timeout => {
            warn!(
                "system.launcher: child.probe.timeout name={name} probe=\"{}\" ms={}",
                spec.probe_addr,
                timing.probe_timeout.as_millis()
            );
        }
    }
    status.update(spec.kind, false, |v| {
        if v.state == ChildState::Starting {
            v.state = ChildState::Running;
        }
    });
    Some(ManagedChild {
        kind: spec.kind,
        path,
        spec: spec.clone(),
        child: Some(child),
        stage: Stage::Running,
        started,
        restart: RestartState::new(spec.restart.clone()),
        probe: None,
    })
}

/// Checks every child each `timing.monitor`: exits, restarts that are due, background probes.
async fn monitor(children: Arc<Mutex<Vec<ManagedChild>>>, status: LauncherStatus, timing: Timing) {
    let mut tick = tokio::time::interval(timing.monitor);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        let mut g = children.lock().await;
        for c in g.iter_mut() {
            check(c, &status, timing);
        }
    }
}

fn check(c: &mut ManagedChild, status: &LauncherStatus, timing: Timing) {
    let name = c.kind.name();
    let now = Instant::now();
    let outcome = match c.probe.as_mut().map(|p| p.outcome.try_recv()) {
        Some(Ok(o)) => {
            c.probe = None;
            Some(o)
        }
        Some(Err(oneshot::error::TryRecvError::Closed)) => {
            c.probe = None;
            None
        }
        _ => None,
    };
    match outcome {
        Some(ProbeOutcome::Ready { elapsed_ms }) => {
            info!(
                "system.launcher: child.ready name={name} probe=\"{}\" ms={elapsed_ms}",
                c.spec.probe_addr
            );
            status.update(c.kind, false, |v| {
                if v.state == ChildState::Starting {
                    v.state = ChildState::Running;
                }
            });
        }
        Some(ProbeOutcome::Timeout) => {
            // The process still runs: it is not restarted for this, but it counts.
            let failures = c.restart.on_probe_timeout(now);
            warn!(
                "system.launcher: child.probe.timeout name={name} probe=\"{}\" ms={} failures={failures}",
                c.spec.probe_addr,
                timing.probe_timeout.as_millis()
            );
            status.update(c.kind, false, |v| {
                v.restarts = failures;
                if v.state == ChildState::Starting {
                    v.state = ChildState::Running;
                }
            });
        }
        None => {}
    }
    match c.stage {
        Stage::Running => {
            let Some(child) = c.child.as_mut() else {
                return;
            };
            match child.try_wait() {
                Ok(Some(st)) => {
                    // `try_wait` reaped the process; the handle is done.
                    c.child = None;
                    if let Some(p) = c.probe.take() {
                        p.task.abort();
                    }
                    let kind = ExitKind::of(&st);
                    on_exit(c, kind, status, now);
                }
                Ok(None) => {
                    if c.restart.on_running(c.started, now) {
                        info!(
                            "system.launcher: child.restart.reset name={name} window_ms={}",
                            c.restart.spec().window.as_millis()
                        );
                        status.update(c.kind, false, |v| v.restarts = 0);
                    }
                }
                Err(e) => warn!("system.launcher: child.wait.failed name={name} err=\"{e}\""),
            }
        }
        Stage::Restarting { at } if now >= at => respawn(c, status, timing, now),
        Stage::Restarting { .. } | Stage::Down => {}
    }
}

fn on_exit(c: &mut ManagedChild, kind: ExitKind, status: &LauncherStatus, now: Instant) {
    let name = c.kind.name();
    let exit_us = now_us();
    let decision = c.restart.on_exit(kind, c.started, now);
    let failures = c.restart.failures(now);
    match &decision {
        Decision::Stay { why } if !c.restart.restarts() => {
            error!("system.launcher: child.exited.unexpectedly name={name} status={kind} reason=\"{why}\"");
        }
        Decision::Stay { why } => {
            error!("system.launcher: child.restart.prevented name={name} status={kind} reason=\"{why}\" action=\"an operator must start it\"");
        }
        Decision::Restart { attempt, delay } => {
            error!(
                "system.launcher: child.restart name={name} attempt={attempt} status={kind} next_ms={}",
                delay.as_millis()
            );
        }
        Decision::GiveUp { failures } => {
            error!(
                "system.launcher: child.restart.gave_up name={name} status={kind} failures={failures} window_ms={} action=\"an operator must start it\"",
                c.restart.spec().window.as_millis()
            );
        }
    }
    let (state, next) = match decision {
        Decision::Stay { .. } => {
            c.stage = Stage::Down;
            (ChildState::Exited, None)
        }
        Decision::Restart { delay, .. } => {
            c.stage = Stage::Restarting { at: now + delay };
            (
                ChildState::Restarting,
                Some(exit_us + i64::try_from(delay.as_micros()).unwrap_or(i64::MAX)),
            )
        }
        Decision::GiveUp { .. } => {
            c.stage = Stage::Down;
            (ChildState::GaveUp, None)
        }
    };
    status.update(c.kind, false, |v| {
        v.state = state;
        v.pid = None;
        v.restarts = failures;
        v.last_exit_code = kind.code();
        v.last_exit_us = Some(exit_us);
        v.next_restart_us = next;
    });
}

fn respawn(c: &mut ManagedChild, status: &LauncherStatus, timing: Timing, now: Instant) {
    let name = c.kind.name();
    match process::spawn(&c.path, &c.spec.config) {
        Ok(child) => {
            info!(
                "system.launcher: child.respawned name={name} pid={:?} attempt={} config=\"{}\"",
                child.id(),
                c.restart.failures(now),
                c.spec.config.display()
            );
            status.started(c.kind, child.id(), true);
            c.child = Some(child);
            c.stage = Stage::Running;
            c.started = now;
            c.probe = Some(Probe::start(c.spec.probe_addr.clone(), timing));
        }
        Err(e) => {
            error!(
                "system.launcher: spawn.failed name={name} path=\"{}\" err=\"{e}\"",
                c.path.display()
            );
            on_exit(c, ExitKind::Unknown, status, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ChildConfig, RestartMode};

    #[tokio::test]
    async fn disabled_launcher_starts_nothing() {
        let cfg = LauncherConfig {
            enabled: false,
            ..LauncherConfig::default()
        };
        let l = Launcher::start(&cfg).await;
        assert!(l.running().await.is_empty());
        assert!(l.status().views().iter().all(|v| v.state == ChildState::Disabled));
        l.shutdown(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn missing_binaries_are_skipped_without_failing() {
        let missing = |n: &str| ChildConfig {
            binary: format!("kunlun-test-missing-{n}"),
            ..ChildConfig::default()
        };
        let cfg = LauncherConfig {
            enabled: true,
            probe_timeout_ms: 10,
            data: missing("data"),
            position: missing("p"),
            account: missing("a"),
            dispatch: missing("d"),
            reply: ChildConfig {
                enabled: false,
                ..ChildConfig::default()
            },
            ..LauncherConfig::default()
        };
        let l = Launcher::start(&cfg).await;
        assert!(l.running().await.is_empty());
        assert_eq!(l.status().view(ChildKind::Data).unwrap().state, ChildState::Exited);
        assert_eq!(l.status().view(ChildKind::Reply).unwrap().state, ChildState::Disabled);
        l.shutdown(Duration::from_millis(10)).await;
    }

    /// The test executable as a child: started with `--config <name>` it rejects the unknown
    /// option and exits with code 101 at once. No probe address listens, so each probe times out
    /// after 10 ms and startup continues.
    fn test_child(name: &str) -> ChildConfig {
        let bin = std::env::current_exe().unwrap().to_string_lossy().to_string();
        ChildConfig {
            enabled: true,
            binary: bin,
            config: name.to_string(),
            probe_addr: "127.0.0.1:1".into(),
            ..ChildConfig::default()
        }
    }

    #[tokio::test]
    async fn children_are_managed_in_start_order() {
        let cfg = LauncherConfig {
            enabled: true,
            probe_timeout_ms: 10,
            probe_interval_ms: 10,
            monitor_interval_ms: 20,
            data: test_child("data"),
            position: test_child("position"),
            account: test_child("account"),
            dispatch: test_child("dispatch"),
            reply: test_child("reply"),
        };
        let l = Launcher::start(&cfg).await;
        // Shutdown pops this list from the end, so the stop order is reply, dispatch, account,
        // position, data.
        let managed: Vec<ChildKind> = l.children.lock().await.iter().map(|c| c.kind).collect();
        assert_eq!(managed, ChildKind::START_ORDER);
        // Without restart rules every exit is only logged.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let views = l.status().views();
        assert!(
            views
                .iter()
                .all(|v| v.state == ChildState::Exited && v.last_exit_code == Some(101)),
            "{views:?}"
        );
        assert!(l.status().restarts_total().iter().all(|(_, n)| *n == 0));
        l.shutdown(Duration::from_millis(10)).await;
    }

    async fn wait_for(l: &Launcher, what: &str, f: impl Fn(&kunlun_common::manager::model::LauncherChildView) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let v = l.status().view(ChildKind::Data).unwrap();
            if f(&v) {
                return;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}: {v:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Only kunlun-data, probed on `probe` (a listener of the test, so every probe answers at
    /// once and no probe timeout is counted).
    fn data_only(mut data: ChildConfig, probe: &std::net::TcpListener) -> LauncherConfig {
        data.probe_addr = probe.local_addr().unwrap().to_string();
        let off = ChildConfig {
            enabled: false,
            ..ChildConfig::default()
        };
        LauncherConfig {
            enabled: true,
            probe_timeout_ms: 5_000,
            probe_interval_ms: 10,
            monitor_interval_ms: 10,
            data,
            position: off.clone(),
            account: off.clone(),
            dispatch: off.clone(),
            reply: off,
        }
    }

    #[tokio::test]
    async fn a_crashing_child_is_restarted_until_the_launcher_gives_up() {
        let data = ChildConfig {
            restart: RestartMode::OnFailure,
            restart_initial_ms: 20,
            restart_max_ms: 80,
            restart_burst: 3,
            restart_window_ms: 60_000,
            ..test_child("data")
        };
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let l = Launcher::start(&data_only(data, &probe)).await;
        let mut signal = l.status().watch_data();
        wait_for(&l, "the launcher to give up", |v| v.state == ChildState::GaveUp).await;
        let v = l.status().view(ChildKind::Data).unwrap();
        assert_eq!(
            (v.restarts, v.restart_burst, v.last_exit_code, v.pid),
            (3, 3, Some(101), None)
        );
        assert_eq!(
            l.status().restarts_total()[0],
            ("data", 3),
            "three restarts, the fourth exit gave up"
        );
        let s = signal.borrow_and_update().clone();
        assert!(s.managed && s.gave_up && !s.running && s.exits == 4, "{s:?}");
        assert!(l.running().await.is_empty());
        l.shutdown(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn an_excluded_exit_code_is_not_restarted() {
        // 101 stands in for 0, 2 and 6: the test executable cannot exit with those.
        let data = ChildConfig {
            restart: RestartMode::OnFailure,
            restart_initial_ms: 20,
            restart_prevent_exit: vec![101],
            ..test_child("data")
        };
        let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let l = Launcher::start(&data_only(data, &probe)).await;
        wait_for(&l, "the exit", |v| v.state == ChildState::Exited).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        let v = l.status().view(ChildKind::Data).unwrap();
        assert_eq!(
            (v.state, v.restarts, v.last_exit_code),
            (ChildState::Exited, 0, Some(101))
        );
        assert_eq!(l.status().restarts_total()[0], ("data", 0));
        l.shutdown(Duration::from_millis(10)).await;
    }
}
