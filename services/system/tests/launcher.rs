//! The launcher's restarts with this test executable as kunlun-data.
//!
//! The executable has its own `main` (`harness = false`): started by the launcher as
//! `<exe> --config <spec>` it plays a child, otherwise it runs the scenarios below one after the
//! other. The spec is `count=<file>;listen=<addr>;plan=<step>,<step>,…`: every start appends its
//! arguments to `count` (so the n-th start knows it is the n-th, and the test sees the arguments
//! of every start), optionally listens on `listen`, then does the n-th step (the last one again
//! for later starts): `<ms>/<code>` waits `ms` and exits with `code`, `stay` keeps running.
//!
//! - an exit with code 5 is restarted with the same arguments; the restarted child runs on
//! - exit codes 0, 2 and 6 stay down
//! - the exit after `restart_burst` failures inside the window gives up
//! - a readiness probe that times out after a restart counts as a failure; the process is not
//!   restarted for it
//! - a child that ran a whole window without a failure starts counting from zero again
//! - the store follows kunlun-data's exits (`store.mode` restarts, gave up)

use std::future::Future;
use std::io::Write as _;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use kunlun_common::manager::model::{ChildState, LauncherChildView};
use kunlun_system::config::{ChildConfig, ChildKind, LauncherConfig, RestartMode, SystemConfig};
use kunlun_system::launcher::{Launcher, LauncherStatus};
use kunlun_system::metrics::SystemMetrics;
use kunlun_system::store::Store;

// ---------------------------------------------------------------- the child

fn fake_child(spec: &str) -> ! {
    let mut count: Option<PathBuf> = None;
    let mut listen: Option<String> = None;
    let mut plan: Vec<String> = Vec::new();
    for part in spec.split(';') {
        match part.split_once('=') {
            Some(("count", v)) => count = Some(PathBuf::from(v)),
            Some(("listen", v)) => listen = Some(v.to_string()),
            Some(("plan", v)) => plan = v.split(',').map(str::to_string).collect(),
            _ => {}
        }
    }
    let n = match &count {
        Some(p) => {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(p).unwrap();
            writeln!(f, "{}", std::env::args().skip(1).collect::<Vec<_>>().join(" ")).unwrap();
            drop(f);
            std::fs::read_to_string(p).unwrap().lines().count()
        }
        None => 1,
    };
    let _listener = listen.map(|a| {
        let l = std::net::TcpListener::bind(&a).unwrap();
        let accept = l.try_clone().unwrap();
        std::thread::spawn(move || for _ in accept.incoming() {});
        l
    });
    let step = plan
        .get(n - 1)
        .or(plan.last())
        .cloned()
        .unwrap_or_else(|| "stay".into());
    if let Some((ms, code)) = step.split_once('/') {
        std::thread::sleep(Duration::from_millis(ms.parse().unwrap()));
        std::process::exit(code.parse().unwrap());
    }
    std::thread::sleep(Duration::from_secs(120));
    std::process::exit(0);
}

// ---------------------------------------------------------------- helpers

struct Fixture {
    dir: tempfile::TempDir,
    /// The test keeps this listener, so every readiness probe answers at once.
    probe: Option<std::net::TcpListener>,
    probe_addr: String,
}

impl Fixture {
    fn new(listening: bool) -> Self {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let probe_addr = l.local_addr().unwrap().to_string();
        Self {
            dir: tempfile::tempdir().unwrap(),
            probe: listening.then_some(l),
            probe_addr,
        }
    }

    fn count(&self) -> PathBuf {
        self.dir.path().join("starts.txt")
    }

    fn starts(&self) -> Vec<String> {
        std::fs::read_to_string(self.count())
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// The launcher with kunlun-data only, played by this executable with `plan`.
    fn launcher(&self, plan: &str, listen: bool, data: ChildConfig) -> LauncherConfig {
        assert!(
            !(listen && self.probe.is_some()),
            "the child cannot listen on the test's probe address"
        );
        let mut spec = format!("count={};plan={plan}", self.count().display());
        if listen {
            spec.push_str(&format!(";listen={}", self.probe_addr));
        }
        let off = ChildConfig {
            enabled: false,
            ..ChildConfig::default()
        };
        LauncherConfig {
            enabled: true,
            probe_timeout_ms: 3_000,
            probe_interval_ms: 10,
            monitor_interval_ms: 20,
            data: ChildConfig {
                enabled: true,
                binary: std::env::current_exe().unwrap().to_string_lossy().to_string(),
                config: spec,
                probe_addr: self.probe_addr.clone(),
                ..data
            },
            position: off.clone(),
            account: off.clone(),
            dispatch: off.clone(),
            reply: off,
        }
    }
}

fn restarting(burst: u32, window_ms: u64) -> ChildConfig {
    ChildConfig {
        restart: RestartMode::OnFailure,
        restart_initial_ms: 30,
        restart_max_ms: 120,
        restart_burst: burst,
        restart_window_ms: window_ms,
        ..ChildConfig::default()
    }
}

fn data(l: &Launcher) -> LauncherChildView {
    l.status().view(ChildKind::Data).unwrap()
}

fn restarts(l: &Launcher) -> u64 {
    l.status().restarts_total()[0].1
}

async fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    while !f() {
        assert!(tokio::time::Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

// ---------------------------------------------------------------- scenarios

async fn an_exit_with_code_5_is_restarted_with_the_same_arguments() {
    let fx = Fixture::new(false);
    let cfg = fx.launcher("0/5,stay", true, restarting(5, 60_000));
    let l = Launcher::start(&cfg).await;
    wait("the restart", || {
        restarts(&l) == 1 && data(&l).state == ChildState::Running
    })
    .await;
    let v = data(&l);
    assert_eq!(
        (v.restarts, v.restart_burst, v.last_exit_code),
        (1, 5, Some(5)),
        "{v:?}"
    );
    assert!(v.pid.is_some() && v.next_restart_us.is_none());
    tokio::time::sleep(Duration::from_millis(400)).await;
    let starts = fx.starts();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert_eq!(starts[0], starts[1], "the same --config");
    assert!(starts[0].starts_with("--config count="));
    let s = l.status().data();
    assert!(s.running && s.exits == 1 && !s.gave_up, "{s:?}");
    assert_eq!(l.running().await, vec![ChildKind::Data]);
    let status = l.status().clone();
    l.shutdown(Duration::from_millis(200)).await;
    let v = status.view(ChildKind::Data).unwrap();
    assert_eq!((v.state, v.pid), (ChildState::Stopped, None));
}

async fn exit_codes_0_2_and_6_stay_down() {
    for code in [0, 2, 6] {
        let fx = Fixture::new(true);
        let cfg = fx.launcher(&format!("0/{code}"), false, restarting(5, 60_000));
        let l = Launcher::start(&cfg).await;
        wait("the exit", || data(&l).state == ChildState::Exited).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let v = data(&l);
        assert_eq!(
            (v.state, v.restarts, v.last_exit_code, restarts(&l)),
            (ChildState::Exited, 0, Some(code), 0),
            "exit {code}: {v:?}"
        );
        assert_eq!(fx.starts().len(), 1, "exit {code}");
        l.shutdown(Duration::from_millis(50)).await;
    }
}

async fn the_exit_after_the_burst_gives_up() {
    let fx = Fixture::new(true);
    let cfg = fx.launcher("0/5", false, restarting(5, 60_000));
    let l = Launcher::start(&cfg).await;
    wait("the launcher to give up", || data(&l).state == ChildState::GaveUp).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let v = data(&l);
    assert_eq!(
        (v.restarts, restarts(&l), fx.starts().len()),
        (5, 5, 6),
        "five restarts, the sixth exit gave up: {v:?}"
    );
    let s = l.status().data();
    assert!(s.gave_up && !s.running && s.exits == 6, "{s:?}");
    l.shutdown(Duration::from_millis(50)).await;
}

async fn a_probe_timeout_after_a_restart_counts_but_the_child_runs_on() {
    let fx = Fixture::new(false);
    let mut cfg = fx.launcher("0/5,stay", false, restarting(5, 60_000));
    cfg.probe_timeout_ms = 300;
    let l = Launcher::start(&cfg).await;
    wait("the probe timeout after the restart", || data(&l).restarts == 2).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let v = data(&l);
    assert_eq!(
        (v.state, v.restarts, restarts(&l), fx.starts().len()),
        (ChildState::Running, 2, 1, 2),
        "not restarted for the timeout: {v:?}"
    );
    l.shutdown(Duration::from_millis(200)).await;
}

async fn a_healthy_window_starts_the_count_from_zero() {
    let fx = Fixture::new(true);
    let cfg = fx.launcher("0/5,1000/5,stay", false, restarting(5, 600));
    let l = Launcher::start(&cfg).await;
    wait("the third start", || {
        fx.starts().len() == 3 && data(&l).state == ChildState::Running
    })
    .await;
    let v = data(&l);
    assert_eq!(
        (v.restarts, restarts(&l)),
        (1, 2),
        "the second exit came after a healthy window: {v:?}"
    );
    l.shutdown(Duration::from_millis(200)).await;
}

async fn the_store_follows_the_exits_of_kunlun_data() {
    let fx = Fixture::new(true);
    let mut sys = SystemConfig::default();
    sys.store.enabled = true;
    let unused = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    sys.store.data_addr = unused.to_string();
    sys.store.open_retry_ms = 50;
    let (store, task) = Store::start(&sys, Arc::new(SystemMetrics::default()));
    let cfg = fx.launcher("0/5,stay", false, restarting(5, 60_000));
    let status = LauncherStatus::new(&cfg);
    store.attach_launcher(status.clone());
    let l = Launcher::start_with(&cfg, status).await;
    wait("the restart in the store mode", || store.mode().data_restarts == 1).await;
    let view = store.status_view();
    assert_eq!(
        (
            view.launcher.len(),
            view.launcher[0].name.as_str(),
            view.launcher[0].restarts
        ),
        (5, "data", 1)
    );
    assert!(!store.mode().launcher_gave_up);
    l.shutdown(Duration::from_millis(200)).await;

    let fx = Fixture::new(true);
    let cfg = fx.launcher("0/5", false, restarting(1, 60_000));
    let status = LauncherStatus::new(&cfg);
    let (store, task2) = Store::start(&sys, Arc::new(SystemMetrics::default()));
    store.attach_launcher(status.clone());
    let l = Launcher::start_with(&cfg, status).await;
    wait("the store to see the launcher give up", || {
        store.mode().launcher_gave_up
    })
    .await;
    l.shutdown(Duration::from_millis(50)).await;
    task.stop().await;
    task2.stop().await;
}

// ---------------------------------------------------------------- runner

type Scenario = fn() -> Pin<Box<dyn Future<Output = ()>>>;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--config") {
        fake_child(args.get(2).map(String::as_str).unwrap_or_default());
    }
    let scenarios: [(&str, Scenario); 6] = [
        ("an_exit_with_code_5_is_restarted_with_the_same_arguments", || {
            Box::pin(an_exit_with_code_5_is_restarted_with_the_same_arguments())
        }),
        ("exit_codes_0_2_and_6_stay_down", || {
            Box::pin(exit_codes_0_2_and_6_stay_down())
        }),
        ("the_exit_after_the_burst_gives_up", || {
            Box::pin(the_exit_after_the_burst_gives_up())
        }),
        ("a_probe_timeout_after_a_restart_counts_but_the_child_runs_on", || {
            Box::pin(a_probe_timeout_after_a_restart_counts_but_the_child_runs_on())
        }),
        ("a_healthy_window_starts_the_count_from_zero", || {
            Box::pin(a_healthy_window_starts_the_count_from_zero())
        }),
        ("the_store_follows_the_exits_of_kunlun_data", || {
            Box::pin(the_store_follows_the_exits_of_kunlun_data())
        }),
    ];
    if args.iter().any(|a| a == "--list") {
        for (name, _) in &scenarios {
            println!("{name}: test");
        }
        return;
    }
    let filter = args.iter().skip(1).find(|a| !a.starts_with('-')).cloned();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let chosen: Vec<_> = scenarios
        .iter()
        .filter(|(n, _)| filter.as_deref().is_none_or(|f| n.contains(f)))
        .collect();
    println!("\nrunning {} tests", chosen.len());
    for (name, run) in &chosen {
        let started = std::time::Instant::now();
        rt.block_on(run());
        println!("test {name} ... ok ({} ms)", started.elapsed().as_millis());
    }
    println!("\ntest result: ok. {} passed; 0 failed\n", chosen.len());
}
