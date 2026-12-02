//! Counters of the store and the manager listener, rendered as Prometheus text by `/metrics`.
//!
//! | Metric | Meaning |
//! |---|---|
//! | `system_store_writes_total{result}` | writes by outcome: `committed`, `duplicate`, `replayed` (answered from the idempotency cache), `rejected` (9203), `blocked` (9201/9202, or refused while blocked), `in_doubt`, `unavailable` (E6100 without sending), `refused` (an operation's own error), `emergency` (a suspension journaled while kunlun-data was unavailable) |
//! | `system_launcher_restarts_total{child}` | restarts the launcher made, by child |
//! | `system_launcher_gave_up{child}` | 1 while the launcher has given up restarting the child |
//! | `system_store_in_doubt_resolved_total{result}` | write sets in doubt that a resend settled: `committed`, `duplicate`, `rejected` |
//! | `system_store_opens_total{result}` | K28 `open`: `ok`, `not_ready`, `rejected`, `failed` |
//! | `system_store_loads_total{result}` | state loads: `ok`, `failed` |
//! | `system_manager_logins_total{result}` | logins: `ok`, `resumed`, `failed`, `locked`, `disabled`, `degraded`, `invalid` |
//! | `system_manager_requests_total{result}` | requests answered: `ok`, `error` |
//! | `system_manager_connections_total{result}` | connections: `accepted`, `rejected` (peer, header, limit) |
//! | `system_directory_publications_total{result}` | directory publications stored, by reason (`scheduled`, `catch_up`, `manual`, `security`, `emergency`, `risk`, `task`), and attempts `refused` (shrink guard) or `failed` |
//! | `system_directory_pushes_total{result}` | `0x06` pushes: `sent`, `failed` |
//! | `system_directory_acks_total{result}` | `0x07` acknowledgments: `applied`, `rejected`, `stale`, `invalid` |
//! | `system_ledger_reconciliations_total{result}` | business reconciliations: `ok`, `mismatch` (the store blocks), `partial` (kunlun-data could not read its NAS; skipped), `failed` (no answer; tried again) |
//! | `system_position_queries_total{result}` | K27 queries to kunlun-position: `ok`, `not_connected`, `no_answer`, `bad_answer`, `unavailable`, `invalid`, and `outside_scope` (answers that held rows outside the query's funds, which were dropped) |
//! | `system_quote_admin_queries_total{result}` | K31 queries to kunlun-quote: `ok`, `not_connected`, `no_answer`, `unsupported`, `not_available` (the query's kind is not served), `bad_answer` |
//! | `system_risk_baselines_total{result}` | K7 `risk_baseline` requests: `stored` (answered from the stored day), `built` (a new day read and stored), `extended` (a market added to the day), `not_ready`, `unavailable`, `refused` |
//! | `system_risk_funding_adjustments_total{result}` | writes of intraday funding adjustments: `written`, `failed` |
//! | `system_task_eval_runs_total{result}` | task evaluation runs: `ok`, `partial` (some groups failed), `failed` (every group failed), `abandoned` (a day ended with groups not done) |
//! | `system_task_eval_groups_total{result}` | groups (fund, market, symbol) of the task evaluation: `ok`, `failed` (not read in time, or not written) |
//! | `system_task_revisions_total{op}` | task revisions written: `create`, `update`, `remove`, `system` |
//! | `system_announcements_total{result}` | system announcements: `created`, `ended`, `restart_ended`, `replayed` (a repeated `request_id`), `refused` (a request the rules refuse), `failed` (the journal could not be written); kept by [`crate::announce`] |
//! | `system_announcement_pushes_total{kind,result}` | `0x08` pushes of the set (`kind="set"`) and of instant announcements (`kind="flash"`): `sent`, `failed`, `repushed` (sets only), `acked` (`0x09` received) |
//! | announcement gauges | `system_announcements_active`, `system_announcement_subscribers`, `system_announcements_available` (0 while the journal cannot be used) |
//! | gauges | `system_store_mode{mode}`, `system_store_epoch`, `system_store_head_seq`, `system_store_in_doubt`, `system_manager_sessions`, `system_directory_generation`, `system_directory_subscribers`, … (passed in by the caller) |

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

/// Outcomes of a write.
pub const WRITE_RESULTS: [&str; 9] = [
    "committed",
    "duplicate",
    "replayed",
    "rejected",
    "blocked",
    "in_doubt",
    "unavailable",
    "refused",
    "emergency",
];
/// Outcomes of a resend of a write set in doubt.
pub const RESOLVED_RESULTS: [&str; 3] = ["committed", "duplicate", "rejected"];
/// Outcomes of an `open`.
pub const OPEN_RESULTS: [&str; 4] = ["ok", "not_ready", "rejected", "failed"];
/// Outcomes of a load.
pub const LOAD_RESULTS: [&str; 2] = ["ok", "failed"];
/// Outcomes of a login.
pub const LOGIN_RESULTS: [&str; 7] = ["ok", "resumed", "failed", "locked", "disabled", "degraded", "invalid"];
/// Outcomes of a request.
pub const REQUEST_RESULTS: [&str; 2] = ["ok", "error"];
/// Outcomes of an accepted TCP connection.
pub const CONNECTION_RESULTS: [&str; 2] = ["accepted", "rejected"];
/// Directory publications by reason, and refused or failed attempts.
pub const PUBLICATION_RESULTS: [&str; 9] = [
    "scheduled",
    "catch_up",
    "manual",
    "security",
    "emergency",
    "risk",
    "task",
    "refused",
    "failed",
];
/// Outcomes of a directory push.
pub const PUSH_RESULTS: [&str; 2] = ["sent", "failed"];
/// Directory acknowledgments by status.
pub const ACK_RESULTS: [&str; 4] = ["applied", "rejected", "stale", "invalid"];
/// Outcomes of a business reconciliation.
pub const RECONCILE_RESULTS: [&str; 4] = ["ok", "mismatch", "partial", "failed"];
/// Outcomes of a K27 query.
pub const POSITION_QUERY_RESULTS: [&str; 7] = [
    "ok",
    "not_connected",
    "no_answer",
    "bad_answer",
    "unavailable",
    "invalid",
    "outside_scope",
];
/// Outcomes of a K31 query.
pub const QUOTE_ADMIN_QUERY_RESULTS: [&str; 6] = [
    "ok",
    "not_connected",
    "no_answer",
    "unsupported",
    "not_available",
    "bad_answer",
];
/// Outcomes of a `risk_baseline` request.
pub const RISK_BASELINE_RESULTS: [&str; 6] = ["stored", "built", "extended", "not_ready", "unavailable", "refused"];
/// Outcomes of a funding adjustment write.
pub const RISK_FUNDING_RESULTS: [&str; 2] = ["written", "failed"];
/// Outcomes of a task evaluation run.
pub const TASK_RUN_RESULTS: [&str; 4] = ["ok", "partial", "failed", "abandoned"];
/// Outcomes of one group of a task evaluation.
pub const TASK_GROUP_RESULTS: [&str; 2] = ["ok", "failed"];
/// Ops of the task revisions.
pub const TASK_REVISION_OPS: [&str; 4] = ["create", "update", "remove", "system"];

/// One labelled counter family.
#[derive(Debug)]
pub struct Family {
    name: &'static str,
    key: &'static str,
    labels: &'static [&'static str],
    values: Vec<AtomicU64>,
}

impl Family {
    fn new(name: &'static str, labels: &'static [&'static str]) -> Self {
        Self::keyed(name, "result", labels)
    }

    fn keyed(name: &'static str, key: &'static str, labels: &'static [&'static str]) -> Self {
        Self {
            name,
            key,
            labels,
            values: labels.iter().map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Adds one to `label` (an unknown label is ignored).
    pub fn inc(&self, label: &str) {
        if let Some(i) = self.labels.iter().position(|l| *l == label) {
            self.values[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Current value of `label`.
    pub fn get(&self, label: &str) -> u64 {
        self.labels
            .iter()
            .position(|l| *l == label)
            .map_or(0, |i| self.values[i].load(Ordering::Relaxed))
    }

    fn render(&self, out: &mut String) {
        let _ = writeln!(out, "# TYPE {} counter", self.name);
        for (l, v) in self.labels.iter().zip(&self.values) {
            let _ = writeln!(
                out,
                "{}{{{}=\"{l}\"}} {}",
                self.name,
                self.key,
                v.load(Ordering::Relaxed)
            );
        }
    }
}

/// The counters.
#[derive(Debug)]
pub struct SystemMetrics {
    /// Writes by outcome.
    pub writes: Family,
    /// Resends of writes in doubt by outcome.
    pub resolved: Family,
    /// `open` by outcome.
    pub opens: Family,
    /// Loads by outcome.
    pub loads: Family,
    /// Logins by outcome.
    pub logins: Family,
    /// Requests by outcome.
    pub requests: Family,
    /// Connections by outcome.
    pub connections: Family,
    /// Directory publications.
    pub publications: Family,
    /// Directory pushes.
    pub pushes: Family,
    /// Directory acknowledgments.
    pub acks: Family,
    /// Business reconciliations.
    pub reconciliations: Family,
    /// K27 queries.
    pub position_queries: Family,
    /// K31 queries.
    pub quote_admin_queries: Family,
    /// `risk_baseline` requests.
    pub risk_baselines: Family,
    /// Funding adjustment writes.
    pub risk_funding: Family,
    /// Task evaluation runs.
    pub task_runs: Family,
    /// Groups of the task evaluation.
    pub task_groups: Family,
    /// Task revisions by op.
    pub task_revisions: Family,
}

impl Default for SystemMetrics {
    fn default() -> Self {
        Self {
            writes: Family::new("system_store_writes_total", &WRITE_RESULTS),
            resolved: Family::new("system_store_in_doubt_resolved_total", &RESOLVED_RESULTS),
            opens: Family::new("system_store_opens_total", &OPEN_RESULTS),
            loads: Family::new("system_store_loads_total", &LOAD_RESULTS),
            logins: Family::new("system_manager_logins_total", &LOGIN_RESULTS),
            requests: Family::new("system_manager_requests_total", &REQUEST_RESULTS),
            connections: Family::new("system_manager_connections_total", &CONNECTION_RESULTS),
            publications: Family::new("system_directory_publications_total", &PUBLICATION_RESULTS),
            pushes: Family::new("system_directory_pushes_total", &PUSH_RESULTS),
            acks: Family::new("system_directory_acks_total", &ACK_RESULTS),
            reconciliations: Family::new("system_ledger_reconciliations_total", &RECONCILE_RESULTS),
            position_queries: Family::new("system_position_queries_total", &POSITION_QUERY_RESULTS),
            quote_admin_queries: Family::new("system_quote_admin_queries_total", &QUOTE_ADMIN_QUERY_RESULTS),
            risk_baselines: Family::new("system_risk_baselines_total", &RISK_BASELINE_RESULTS),
            risk_funding: Family::new("system_risk_funding_adjustments_total", &RISK_FUNDING_RESULTS),
            task_runs: Family::new("system_task_eval_runs_total", &TASK_RUN_RESULTS),
            task_groups: Family::new("system_task_eval_groups_total", &TASK_GROUP_RESULTS),
            task_revisions: Family::keyed("system_task_revisions_total", "op", &TASK_REVISION_OPS),
        }
    }
}

/// A counter family kept elsewhere: name, label key, values by label.
pub type ExtraCounter<'a> = (&'a str, &'a str, Vec<(String, u64)>);

impl SystemMetrics {
    /// Prometheus text of the counters and `gauges` (name with labels, value).
    pub fn render(&self, gauges: &[(String, i64)]) -> String {
        self.render_with(&[], gauges)
    }

    /// Prometheus text of the counters, further `counters` kept elsewhere and `gauges`.
    pub fn render_with(&self, counters: &[ExtraCounter<'_>], gauges: &[(String, i64)]) -> String {
        let mut out = String::with_capacity(2048);
        for f in [
            &self.writes,
            &self.resolved,
            &self.opens,
            &self.loads,
            &self.logins,
            &self.requests,
            &self.connections,
            &self.publications,
            &self.pushes,
            &self.acks,
            &self.reconciliations,
            &self.position_queries,
            &self.quote_admin_queries,
            &self.risk_baselines,
            &self.risk_funding,
            &self.task_runs,
            &self.task_groups,
            &self.task_revisions,
        ] {
            f.render(&mut out);
        }
        for (name, key, values) in counters {
            let _ = writeln!(out, "# TYPE {name} counter");
            for (label, v) in values {
                let _ = writeln!(out, "{name}{{{key}=\"{label}\"}} {v}");
            }
        }
        let mut last = "";
        for (name, v) in gauges {
            let base = name.split('{').next().unwrap_or(name);
            if base != last {
                let _ = writeln!(out, "# TYPE {base} gauge");
                last = base;
            }
            let _ = writeln!(out, "{name} {v}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counters_render_with_labels() {
        let m = SystemMetrics::default();
        m.writes.inc("committed");
        m.writes.inc("committed");
        m.logins.inc("locked");
        m.logins.inc("no-such-label");
        assert_eq!(m.writes.get("committed"), 2);
        let text = m.render(&[("system_store_head_seq".to_string(), 42)]);
        assert!(text.contains("system_store_writes_total{result=\"committed\"} 2"));
        assert!(text.contains("system_manager_logins_total{result=\"locked\"} 1"));
        assert!(text.contains("# TYPE system_store_head_seq gauge\nsystem_store_head_seq 42"));
        m.task_revisions.inc("create");
        assert!(m.render(&[]).contains("system_task_revisions_total{op=\"create\"} 1"));
    }
}
