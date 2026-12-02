//! State of the system store as `/ready`, `/metrics` and the K28 `status` answer show it, and its
//! counters.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use kunlun_common::data_query::system::SystemQueryResult;
use kunlun_common::system_store::{CheckState, DataStoreMode, NasState, StatusReply};
use serde::Serialize;

use crate::config::DbBackend;

/// The store's state.
#[derive(Debug, Clone, Serialize)]
pub struct SystemStoreSnapshot {
    /// Whether `[system_store] enabled`.
    pub enabled: bool,
    /// Mode.
    pub mode: DataStoreMode,
    /// NAS reachability.
    pub nas: NasState,
    /// Backend of the primary.
    pub backend: DbBackend,
    /// Redacted target of the primary.
    pub target: String,
    /// Buffer file of a MySQL primary.
    pub buffer_path: Option<String>,
    /// Since when the mode holds.
    pub since_us: i64,
    /// Why the store is starting or buffering, or why the last storage check failed.
    pub reason: Option<String>,
    /// Writer epoch.
    pub epoch: u64,
    /// Newest committed sequence number.
    pub head_seq: u64,
    /// Newest stored publication generation.
    pub publication_head: u64,
    /// Buffered write sets waiting for the replay.
    pub buffer_sets: u64,
    /// Their rows.
    pub buffer_rows: u64,
    /// When the oldest of them was buffered.
    pub buffer_oldest_us: Option<i64>,
    /// End of the newest replay.
    pub last_replay_us: Option<i64>,
    /// Sequence number the newest replay reached.
    pub replayed_to_seq: Option<u64>,
    /// Outcome of the newest storage check.
    pub last_check: Option<CheckState>,
}

impl SystemStoreSnapshot {
    /// The answer to K28 `status`.
    pub fn status_reply(&self) -> StatusReply {
        StatusReply {
            mode: self.mode,
            nas: self.nas,
            epoch: self.epoch,
            head_seq: self.head_seq,
            buffer_rows: self.buffer_rows,
            buffer_oldest_us: self.buffer_oldest_us,
            last_replay_us: self.last_replay_us,
            replayed_to_seq: self.replayed_to_seq,
            last_check: self.last_check,
        }
    }

    /// Whether the store answers writes (it is past `starting`).
    pub fn is_open(&self) -> bool {
        self.enabled && self.mode != DataStoreMode::Starting
    }
}

/// The snapshot shared between the store's task and its readers.
#[derive(Debug)]
pub struct SharedStatus {
    inner: Mutex<SystemStoreSnapshot>,
}

impl SharedStatus {
    /// A store in `starting` with `backend` and `target`.
    pub fn new(
        enabled: bool,
        backend: DbBackend,
        target: String,
        buffer_path: Option<String>,
        now_us: i64,
    ) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(SystemStoreSnapshot {
                enabled,
                mode: DataStoreMode::Starting,
                nas: if backend == DbBackend::MySql {
                    NasState::Down
                } else {
                    NasState::None
                },
                backend,
                target,
                buffer_path,
                since_us: now_us,
                reason: None,
                epoch: 0,
                head_seq: 0,
                publication_head: 0,
                buffer_sets: 0,
                buffer_rows: 0,
                buffer_oldest_us: None,
                last_replay_us: None,
                replayed_to_seq: None,
                last_check: None,
            }),
        })
    }

    /// Current snapshot.
    pub fn snapshot(&self) -> SystemStoreSnapshot {
        self.inner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Change the snapshot.
    pub fn update(&self, f: impl FnOnce(&mut SystemStoreSnapshot)) {
        f(&mut self.inner.lock().unwrap_or_else(|p| p.into_inner()));
    }
}

/// K28 operations and their outcomes, in rendering order.
pub const REQUEST_OUTCOMES: [(&str, &str); 11] = [
    ("open", "ok"),
    ("open", "not_ready"),
    ("open", "rejected"),
    ("write", "committed"),
    ("write", "duplicate"),
    ("write", "stale_epoch"),
    ("write", "seq_gap"),
    ("write", "rejected"),
    ("write", "not_ready"),
    ("status", "ok"),
    ("malformed", "rejected"),
];

/// The `system_*` query kinds, in rendering order.
pub const QUERY_KINDS: [&str; 11] = [
    "system_state",
    "system_ledger_events",
    "system_ledger_txn",
    "system_audit",
    "system_publications",
    "system_publication",
    "system_digest",
    "system_risk_events",
    "system_risk_baseline",
    "system_task_revisions",
    "system_task_evals",
];

const QUERY_RESULTS: [SystemQueryResult; 4] = [
    SystemQueryResult::Ok,
    SystemQueryResult::NotFound,
    SystemQueryResult::Invalid,
    SystemQueryResult::Unavailable,
];

fn result_name(r: SystemQueryResult) -> &'static str {
    match r {
        SystemQueryResult::Ok => "ok",
        SystemQueryResult::NotFound => "not_found",
        SystemQueryResult::Invalid => "invalid",
        SystemQueryResult::Unavailable => "unavailable",
    }
}

/// Counters of the system store.
///
/// | Counter | Meaning |
/// |---|---|
/// | `system_store_requests_total{op,result}` | K28 requests by operation and outcome |
/// | `system_store_queries_total{kind,result}` | `system_*` queries by kind and result |
/// | `system_store_refused_total` | K28 and `system_*` payloads from sources outside `[system_store] allowed_peers` |
/// | `system_store_committed_total{durable}` | Write sets committed, by where (`nas`, `buffer`, `sqlite`) |
/// | `system_store_buffer_starts_total` | Switches from the NAS to the buffer |
/// | `system_store_replayed_total` | Buffered write sets replayed to the NAS |
/// | `system_store_checks_total{result}` | Storage checks after a replay (`ok`, `mismatch`) |
#[derive(Debug, Default)]
pub struct SystemStoreMetrics {
    requests: [AtomicU64; 11],
    queries: [[AtomicU64; 4]; 11],
    refused: AtomicU64,
    committed: [AtomicU64; 3],
    buffer_starts: AtomicU64,
    replayed: AtomicU64,
    checks: [AtomicU64; 2],
}

fn get(c: &AtomicU64) -> u64 {
    c.load(Ordering::Relaxed)
}

fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Ordering::Relaxed);
}

impl SystemStoreMetrics {
    /// One K28 request of `op` ended with `result` (a pair of [`REQUEST_OUTCOMES`]).
    pub fn request(&self, op: &str, result: &str) {
        if let Some(i) = REQUEST_OUTCOMES.iter().position(|(o, r)| *o == op && *r == result) {
            add(&self.requests[i], 1);
        }
    }

    /// K28 requests of `op` that ended with `result`.
    pub fn requests(&self, op: &str, result: &str) -> u64 {
        REQUEST_OUTCOMES
            .iter()
            .position(|(o, r)| *o == op && *r == result)
            .map_or(0, |i| get(&self.requests[i]))
    }

    /// One query of `kind` answered with `result`.
    pub fn query(&self, kind: &str, result: SystemQueryResult) {
        let (Some(k), Some(r)) = (
            QUERY_KINDS.iter().position(|q| *q == kind),
            QUERY_RESULTS.iter().position(|x| *x == result),
        ) else {
            return;
        };
        add(&self.queries[k][r], 1);
    }

    /// Queries of `kind` answered with `result`.
    pub fn queries(&self, kind: &str, result: SystemQueryResult) -> u64 {
        match (
            QUERY_KINDS.iter().position(|q| *q == kind),
            QUERY_RESULTS.iter().position(|x| *x == result),
        ) {
            (Some(k), Some(r)) => get(&self.queries[k][r]),
            _ => 0,
        }
    }

    /// One payload from a source outside the allow-list.
    pub fn refused(&self) {
        add(&self.refused, 1);
    }

    /// Payloads refused for their source.
    pub fn refusals(&self) -> u64 {
        get(&self.refused)
    }

    /// One write set committed to `durable` (`nas`, `buffer`, `sqlite`).
    pub fn committed(&self, durable: &str) {
        if let Some(i) = ["nas", "buffer", "sqlite"].iter().position(|d| *d == durable) {
            add(&self.committed[i], 1);
        }
    }

    /// One switch from the NAS to the buffer.
    pub fn buffer_started(&self) {
        add(&self.buffer_starts, 1);
    }

    /// `n` write sets replayed.
    pub fn replayed(&self, n: u64) {
        add(&self.replayed, n);
    }

    /// Write sets replayed.
    pub fn replayed_total(&self) -> u64 {
        get(&self.replayed)
    }

    /// One storage check.
    pub fn check(&self, ok: bool) {
        add(&self.checks[usize::from(!ok)], 1);
    }

    /// Append the counters to a `/metrics` body.
    pub fn render(&self, out: &mut String) {
        let _ = writeln!(out, "# TYPE kunlun_data_system_store_requests_total counter");
        for (i, (op, result)) in REQUEST_OUTCOMES.iter().enumerate() {
            let _ = writeln!(
                out,
                "kunlun_data_system_store_requests_total{{op=\"{op}\",result=\"{result}\"}} {}",
                get(&self.requests[i])
            );
        }
        let _ = writeln!(out, "# TYPE kunlun_data_system_store_queries_total counter");
        for (k, kind) in QUERY_KINDS.iter().enumerate() {
            for (r, result) in QUERY_RESULTS.iter().enumerate() {
                let _ = writeln!(
                    out,
                    "kunlun_data_system_store_queries_total{{kind=\"{kind}\",result=\"{}\"}} {}",
                    result_name(*result),
                    get(&self.queries[k][r])
                );
            }
        }
        let _ = writeln!(out, "# TYPE kunlun_data_system_store_refused_total counter");
        let _ = writeln!(out, "kunlun_data_system_store_refused_total {}", get(&self.refused));
        let _ = writeln!(out, "# TYPE kunlun_data_system_store_committed_total counter");
        for (i, d) in ["nas", "buffer", "sqlite"].iter().enumerate() {
            let _ = writeln!(
                out,
                "kunlun_data_system_store_committed_total{{durable=\"{d}\"}} {}",
                get(&self.committed[i])
            );
        }
        for (name, c) in [
            ("system_store_buffer_starts_total", &self.buffer_starts),
            ("system_store_replayed_total", &self.replayed),
        ] {
            let _ = writeln!(out, "# TYPE kunlun_data_{name} counter");
            let _ = writeln!(out, "kunlun_data_{name} {}", get(c));
        }
        let _ = writeln!(out, "# TYPE kunlun_data_system_store_checks_total counter");
        for (i, r) in ["ok", "mismatch"].iter().enumerate() {
            let _ = writeln!(
                out,
                "kunlun_data_system_store_checks_total{{result=\"{r}\"}} {}",
                get(&self.checks[i])
            );
        }
    }

    /// One-line part of the periodic counter log.
    pub fn summary(&self) -> String {
        let total = |op: &str| -> u64 {
            REQUEST_OUTCOMES
                .iter()
                .enumerate()
                .filter(|(_, (o, _))| *o == op)
                .map(|(i, _)| get(&self.requests[i]))
                .sum()
        };
        let queries: u64 = self.queries.iter().flatten().map(get).sum();
        format!(
            "ss.open={} ss.write={} ss.committed=[nas:{},buffer:{},sqlite:{}] ss.queries={queries} ss.replayed={}",
            total("open"),
            total("write"),
            get(&self.committed[0]),
            get(&self.committed[1]),
            get(&self.committed[2]),
            get(&self.replayed)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_snapshot_answers_status_and_the_counters_render() {
        let shared = SharedStatus::new(
            true,
            DbBackend::MySql,
            "mysql://kunlun_sys:***@nas/kunlun_system".into(),
            Some("b.sqlite3".into()),
            1,
        );
        let s = shared.snapshot();
        assert_eq!(
            (s.mode, s.nas, s.is_open()),
            (DataStoreMode::Starting, NasState::Down, false)
        );
        shared.update(|s| {
            s.mode = DataStoreMode::Buffered;
            s.epoch = 44;
            s.head_seq = 239;
            s.buffer_rows = 9;
            s.last_check = Some(CheckState::Ok);
        });
        let r = shared.snapshot().status_reply();
        assert_eq!(
            (r.mode, r.nas, r.epoch, r.head_seq, r.buffer_rows, r.last_check),
            (
                DataStoreMode::Buffered,
                NasState::Down,
                44,
                239,
                9,
                Some(CheckState::Ok)
            )
        );
        assert!(shared.snapshot().is_open());
        assert_eq!(
            SharedStatus::new(true, DbBackend::Sqlite, String::new(), None, 1)
                .snapshot()
                .nas,
            NasState::None
        );

        let m = SystemStoreMetrics::default();
        m.request("write", "committed");
        m.request("write", "seq_gap");
        m.request("nope", "x");
        m.query("system_state", SystemQueryResult::Ok);
        m.query("system_digest", SystemQueryResult::Unavailable);
        m.committed("buffer");
        m.replayed(3);
        m.check(false);
        m.refused();
        assert_eq!(
            (
                m.requests("write", "committed"),
                m.requests("write", "seq_gap"),
                m.requests("open", "ok")
            ),
            (1, 1, 0)
        );
        assert_eq!(m.queries("system_digest", SystemQueryResult::Unavailable), 1);
        assert_eq!((m.replayed_total(), m.refusals()), (3, 1));
        let mut out = String::new();
        m.render(&mut out);
        for line in [
            "kunlun_data_system_store_requests_total{op=\"write\",result=\"committed\"} 1",
            "kunlun_data_system_store_queries_total{kind=\"system_state\",result=\"ok\"} 1",
            "kunlun_data_system_store_committed_total{durable=\"buffer\"} 1",
            "kunlun_data_system_store_replayed_total 3",
            "kunlun_data_system_store_checks_total{result=\"mismatch\"} 1",
            "kunlun_data_system_store_refused_total 1",
        ] {
            assert!(out.contains(line), "{line} in {out}");
        }
        assert_eq!(
            m.summary(),
            "ss.open=0 ss.write=2 ss.committed=[nas:0,buffer:1,sqlite:0] ss.queries=2 ss.replayed=3"
        );
    }
}
