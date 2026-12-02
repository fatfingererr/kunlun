//! Release task of the off-hours queue.
//!
//! One task per service walks every market that has a schedule. Each pass (`run_once`), per
//! market, at the time of the queue's clock:
//!
//! 1. **Settle**: an entry whose direct interval ended before it was released expires
//!    (`EXPIRED`, `OrderStatus Expired` `'C'`, `expired in queue: not_released_in_window`). An
//!    entry whose day is not a trading day (a holiday file listing it), or whose release lies in
//!    no window, moves to the next direct interval (`AMENDED`, `OrderStatus PendingNew` with the
//!    release it moved to).
//! 2. **Work**: `Releasing` entries this process did not send (left by a restart) and `Queued`
//!    entries whose release is due, in FIFO order (release, then arrival sequence).
//! 3. **Dispatch checks** ([`IntakeGate::check_dispatchable`]): while the market is halted,
//!    no order endpoint is connected, or the risk engine is not ready, the release waits
//!    (`release.blocked rsn=halted|order_link_down|risk_not_ready`) and retries every
//!    `tick_ms`; nothing is rejected for it. Orders that keep waiting expire at the end of the
//!    interval.
//! 4. **Send**, one order per `1 / release_rate_per_sec`:
//!    - a `Queued` entry gets its `RELEASING` record first, with a ClOrdID of the current
//!      service trading day when the day or the master key differs from those it was queued
//!      with (`clordid.reassigned`); a `Releasing` entry left by a restart is sent again with
//!      the same order ID and ClOrdID, which order deduplicates;
//!    - the static gate checks run again ([`IntakeGate::recheck_queued`]): a failure rejects
//!      that order alone;
//!    - the order enters its account's shard as a new order: risk, the forwarding queue, and
//!      K5 as on the direct path. Forwarding closes the entry as `RELEASED` and sends
//!      `OrderStatus New` `'0'` `accepted` to every session of the account; a rejection by
//!      risk, routing, or the order service closes it as `REJECTED` with `'8'`
//!      `release: <reason>`, and the release goes on with the next order.
//! 5. **Done**: once no entry of the run is due or `Releasing`, `release.done` logs the counts,
//!    the summary keeps them as `last_release`, an audit `queue_release` records them, and the
//!    store is compacted.
//!
//! The task sleeps until the earliest queued release or `tick_ms`, whichever comes first, so a
//! release on the system clock starts on time; [`OffHoursQueue::wake`] (a reload of the holiday
//! files, `/admin/queue/release`) ends the sleep at once. A run that starts more than 5 seconds
//! after its release is late (`release.late`); one that is estimated not to drain before the
//! window's open at the configured rate, or whose last order leaves at or after the open,
//! overruns (`release.overrun`).

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::json;
use tokio::task::JoinHandle;
use tracing::{debug, info, warn};

use kunlun_common::audit::{kind as audit_kind, AuditEvent};
use kunlun_common::clordid::ClOrdIdKind;
use kunlun_common::error::RejectCode;
use kunlun_common::market::Market;
use kunlun_common::order_types::OrdStatus;
use kunlun_common::risk_management::{Change, Dispatcher};
use kunlun_common::wire::order::OrderNew;

use super::store::{AmendedRecord, ClosedRecord, ReleasingRecord};
use super::{
    expired_text, from_unix_us, log_next_release, queued_text, unix_us, EntryState, MarketQueueSchedule, OffHoursQueue,
    QueueEntry, QueueRecord, ReleaseSlot, NOT_RELEASED_IN_WINDOW,
};
use crate::clordid::ClOrdIdAssigner;
use crate::gate::{GateReject, IntakeGate};
use crate::metrics::Metrics;
use crate::notify::{OrderNotices, AUDIT_SERVICE};
use crate::order_cache::OrderCache;
use crate::util::date_from_key;

/// A run that starts later than this after its release is late.
const LATE_AFTER: chrono::Duration = chrono::Duration::seconds(5);
/// Poll interval while a run waits for its last orders to be forwarded.
const SETTLE_POLL: Duration = Duration::from_millis(20);
/// Reason of an entry that no direct interval within the horizon can take.
const NO_RELEASE_WINDOW: &str = "no_release_window";

/// Release state of one market in this process.
#[derive(Default)]
struct MarketRun {
    /// Orders this process sent whose entry is still `Releasing`.
    in_flight: HashSet<u64>,
    /// Why the release waits, and since when.
    blocked: Option<(&'static str, Instant)>,
    /// Release in progress.
    run: Option<Run>,
    /// Earliest instant of the next send.
    next_send: Option<Instant>,
}

/// One release of a market's direct interval.
struct Run {
    slot: ReleaseSlot,
    started: Instant,
    started_at: DateTime<Utc>,
    sent: usize,
    resent: usize,
    late: bool,
    overrun: bool,
}

/// The release task.
pub struct Releaser {
    queue: Arc<OffHoursQueue>,
    cache: Arc<OrderCache>,
    gate: Arc<IntakeGate>,
    clordids: Arc<ClOrdIdAssigner>,
    dispatcher: Arc<Dispatcher>,
    notices: Arc<OrderNotices>,
    metrics: Arc<Metrics>,
    tick: Duration,
    pace: Duration,
    markets: BTreeMap<Market, MarketRun>,
}

impl Releaser {
    /// Release task over `queue`, retrying every `tick` and sending `rate_per_sec` orders per
    /// second at most.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        queue: Arc<OffHoursQueue>,
        cache: Arc<OrderCache>,
        gate: Arc<IntakeGate>,
        clordids: Arc<ClOrdIdAssigner>,
        dispatcher: Arc<Dispatcher>,
        notices: Arc<OrderNotices>,
        metrics: Arc<Metrics>,
        tick: Duration,
        rate_per_sec: u32,
    ) -> Self {
        let pace = Duration::from_secs(1) / rate_per_sec.max(1);
        let markets = queue
            .schedule()
            .iter()
            .map(|s| (s.market(), MarketRun::default()))
            .collect();
        Self {
            queue,
            cache,
            gate,
            clordids,
            dispatcher,
            notices,
            metrics,
            tick,
            pace,
            markets,
        }
    }

    /// Run in a task until aborted.
    pub fn spawn(self) -> JoinHandle<()> {
        tokio::spawn(self.run())
    }

    /// Pass after pass until the task is aborted.
    pub async fn run(mut self) {
        info!(
            "account.queue: releaser.start markets={} tick.ms={} pace.us={}",
            self.markets.len(),
            self.tick.as_millis(),
            self.pace.as_micros()
        );
        loop {
            if self.run_once().await {
                tokio::task::yield_now().await;
                continue;
            }
            let wait = self.idle_wait();
            let queue = self.queue.clone();
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = queue.woken() => {}
            }
        }
    }

    /// One pass over every market; return whether an order was sent.
    pub async fn run_once(&mut self) -> bool {
        let markets: Vec<Market> = self.markets.keys().copied().collect();
        let mut sent = false;
        for m in markets {
            sent |= self.tick_market(m).await;
        }
        sent
    }

    fn idle_wait(&self) -> Duration {
        if self.markets.values().any(|s| s.run.is_some() && s.blocked.is_none()) {
            return SETTLE_POLL.min(self.tick);
        }
        let now_us = unix_us(self.queue.now());
        match self.queue.next_release_after(now_us) {
            Some(at) => Duration::from_micros(at.saturating_sub(now_us)).clamp(Duration::from_millis(1), self.tick),
            None => self.tick,
        }
    }

    async fn tick_market(&mut self, m: Market) -> bool {
        let queue = self.queue.clone();
        let schedules = queue.schedule();
        let Some(schedule) = schedules.get(m) else {
            return false;
        };
        let now = queue.now();
        self.settle(m, schedule, now);
        let in_flight = self.markets.get(&m).map(|s| s.in_flight.clone()).unwrap_or_default();
        let leftovers: Vec<u64> = queue
            .releasing(m)
            .into_iter()
            .filter(|id| !in_flight.contains(id))
            .collect();
        let due = queue.due(m, unix_us(now));
        if leftovers.is_empty() && due.is_empty() {
            self.unblock(m);
            self.finish_run(m, schedule, now);
            return false;
        }
        if let Err(rej) = self.gate.check_dispatchable(Some(m)) {
            self.block(m, &rej, leftovers.len() + due.len());
            return false;
        }
        self.unblock(m);
        let Some(slot) = schedule.window_at(now) else {
            return false;
        };
        self.start_run(m, schedule, slot, now, leftovers.len() + due.len());
        let work: Vec<(u64, bool)> = leftovers
            .into_iter()
            .map(|id| (id, true))
            .chain(due.into_iter().map(|id| (id, false)))
            .collect();
        let mut sent = false;
        for (id, leftover) in work {
            self.wait_pace(m).await;
            if let Err(rej) = self.gate.check_dispatchable(Some(m)) {
                self.block(m, &rej, queue.waiting(m, unix_us(queue.now())));
                break;
            }
            sent |= self.release_one(m, id, leftover);
        }
        sent
    }

    /// Sleep until the market's next send may go, then book the one after it.
    async fn wait_pace(&mut self, m: Market) {
        let st = self.markets.entry(m).or_default();
        let now = Instant::now();
        let at = st.next_send.map_or(now, |t| t.max(now));
        st.next_send = Some(at + self.pace);
        if at > now {
            tokio::time::sleep_until(at.into()).await;
        }
    }

    /// Expire the entries whose interval ended and move those that lost their interval.
    fn settle(&mut self, m: Market, schedule: &MarketQueueSchedule, now: DateTime<Utc>) {
        let entries = self.queue.entries_of(m);
        let st = self.markets.entry(m).or_default();
        st.in_flight.retain(|id| {
            entries
                .iter()
                .any(|e| e.order_id() == *id && e.state == EntryState::Releasing)
        });
        let in_flight = st.in_flight.clone();
        for e in entries.iter().filter(|e| !in_flight.contains(&e.order_id())) {
            let release_at = from_unix_us(e.queued.release_at_us);
            let slot = date_from_key(e.queued.target_day).and_then(|d| schedule.slot_containing(d, release_at));
            match slot {
                Some(s) if now >= s.until_at => self.expire(e, NOT_RELEASED_IN_WINDOW),
                Some(_) => {}
                None if e.state == EntryState::Queued => self.retarget(schedule, e, now),
                None => self.expire(e, NOT_RELEASED_IN_WINDOW),
            }
        }
    }

    fn expire(&mut self, e: &QueueEntry, reason: &str) {
        let (fa, id) = (e.full_account(), e.order_id());
        let text = expired_text(reason);
        let rec = QueueRecord::Expired(ClosedRecord {
            order_id: id,
            reason: reason.to_string(),
            at_us: unix_us(self.queue.now()),
        });
        match self
            .notices
            .close_queued(&fa, rec, OrdStatus::Expired, &text, audit_kind::ORDER_QUEUE_EXPIRED)
        {
            Ok(_) => {
                Metrics::inc(&self.metrics.queue_expired);
                info!(
                    "account.queue: order.expired.in.queue acct={fa} oid={id} mkt={} rsn={reason} release.at={} state={}",
                    e.market().map_or("-", Market::as_str),
                    from_unix_us(e.queued.release_at_us).to_rfc3339(),
                    e.state
                );
            }
            Err(err) => debug!("account.queue: expire.skipped oid={id} err=\"{err}\""),
        }
    }

    fn retarget(&mut self, schedule: &MarketQueueSchedule, e: &QueueEntry, now: DateTime<Utc>) {
        let release_at = from_unix_us(e.queued.release_at_us);
        let Some(next) = schedule.next_release_after(release_at - chrono::Duration::microseconds(1)) else {
            self.expire(e, NO_RELEASE_WINDOW);
            return;
        };
        let (fa, id) = (e.full_account(), e.order_id());
        let rec = QueueRecord::Amended(AmendedRecord {
            order_id: id,
            release_at_us: Some(unix_us(next.release_at)),
            target_day: Some(next.day_key()),
            updated_us: unix_us(now),
            ..AmendedRecord::default()
        });
        let text = queued_text(&schedule.local_text(next.release_at), next.day_key());
        let (cache, notices) = (&self.cache, &self.notices);
        let notify = || {
            if let Some(r) = cache.get(&fa, id) {
                notices.order_status_notice(&r, &text);
            }
        };
        match self.queue.record_then(rec, notify) {
            Ok(_) => info!(
                "account.queue: order.retargeted acct={fa} oid={id} from={} to={}",
                schedule.local_text(release_at),
                schedule.local_text(next.release_at)
            ),
            Err(err) => debug!("account.queue: retarget.skipped oid={id} err=\"{err}\""),
        }
    }

    /// Send one order; return whether it was sent (rejected ones included).
    fn release_one(&mut self, m: Market, id: u64, leftover: bool) -> bool {
        let Some(entry) = self.queue.entry(id) else {
            return false;
        };
        let mut order = entry.queued.order.clone();
        let fa = order.full_account;
        match (entry.state, leftover) {
            (EntryState::Queued, false) => {
                let (day, fp) = (self.clordids.current_day(), self.clordids.key_fp());
                let reassigned = (entry.queued.clordid_day != day || entry.queued.key_fp != fp)
                    .then(|| self.clordids.assign_for_day(ClOrdIdKind::New, id, day));
                let rec = QueueRecord::Releasing(ReleasingRecord {
                    order_id: id,
                    at_us: unix_us(self.queue.now()),
                    clordid: reassigned.clone(),
                    clordid_day: reassigned.as_ref().map(|_| day),
                    key_fp: reassigned.as_ref().map(|_| fp),
                });
                let cache = &self.cache;
                let replace = || {
                    if let Some(cl) = &reassigned {
                        cache.replace_clordid(&fa, id, cl);
                    }
                };
                if let Err(err) = self.queue.record_then(rec, replace) {
                    debug!("account.queue: release.skipped oid={id} err=\"{err}\"");
                    return false;
                }
                if let Some(cl) = reassigned {
                    Metrics::inc(&self.metrics.queue_clordid_reassigned);
                    info!(
                        "account.queue: clordid.reassigned oid={id} from.day={} to.day={day} key.changed={} clordid={cl}",
                        entry.queued.clordid_day,
                        entry.queued.key_fp != fp
                    );
                    order.client_order_id = cl;
                }
            }
            (EntryState::Releasing, true) => info!(
                "account.queue: release.resend acct={fa} oid={id} clordid={}",
                order.client_order_id
            ),
            _ => {
                return false;
            }
        }
        let st = self.markets.entry(m).or_default();
        st.in_flight.insert(id);
        if let Some(run) = st.run.as_mut() {
            if leftover {
                run.resent += 1;
            } else {
                run.sent += 1;
            }
        }
        if let Err(rej) = self.gate.recheck_queued(&order) {
            self.notices.reject_order(&fa, id, rej.code, &rej.text, None);
            return true;
        }
        let msg = OrderNew {
            order_id: id,
            full_account: fa,
            client_order_id: order.client_order_id.clone(),
            market: order.market,
            symbol: order.symbol.clone(),
            side: order.side,
            ord_type: order.ord_type,
            tif: order.tif,
            price: order.price,
            qty: order.qty,
        };
        if self
            .dispatcher
            .route_single(Change::from_new_order(msg, order.session_id))
            .is_err()
        {
            self.notices.reject_order(
                &fa,
                id,
                RejectCode::ServiceNotReady,
                "account not mapped to a shard",
                None,
            );
        }
        true
    }

    fn start_run(
        &mut self,
        m: Market,
        schedule: &MarketQueueSchedule,
        slot: ReleaseSlot,
        now: DateTime<Utc>,
        n: usize,
    ) {
        let st = self.markets.entry(m).or_default();
        if st.run.as_ref().is_some_and(|r| r.slot == slot) {
            return;
        }
        self.queue.begin_run(m);
        let late = now - slot.release_at > LATE_AFTER;
        if late {
            Metrics::inc(&self.metrics.queue_release_late);
            warn!(
                "account.queue: release.late mkt={m} due={} now={}",
                schedule.local_text(slot.release_at),
                schedule.local_text(now)
            );
        }
        let estimate = self.pace * u32::try_from(n).unwrap_or(u32::MAX);
        let lead = (slot.open_at - now).to_std().unwrap_or_default();
        let overrun = !late && estimate > lead;
        if overrun {
            warn!("account.queue: release.overrun mkt={m} open={} n={n} est.ms={} hint=\"raise release_rate_per_sec or release_lead_s\"", schedule.local_text(slot.open_at), estimate.as_millis());
        }
        info!(
            "account.queue: release.start mkt={m} due={} day={} n={n}",
            schedule.local_text(slot.release_at),
            slot.day_key()
        );
        st.run = Some(Run {
            slot,
            started: Instant::now(),
            started_at: now,
            sent: 0,
            resent: 0,
            late,
            overrun,
        });
    }

    fn finish_run(&mut self, m: Market, schedule: &MarketQueueSchedule, now: DateTime<Utc>) {
        let Some(st) = self.markets.get_mut(&m) else {
            return;
        };
        if st.run.is_none() || !st.in_flight.is_empty() || !self.queue.releasing(m).is_empty() {
            return;
        }
        let Some(run) = st.run.take() else {
            return;
        };
        st.next_send = None;
        let counts = self.queue.run_counts(m).unwrap_or_default();
        let last_at = (counts.last_us > 0).then(|| from_unix_us(counts.last_us));
        let overrun = run.overrun || last_at.is_some_and(|t| t >= run.slot.open_at);
        if overrun {
            Metrics::inc(&self.metrics.queue_release_overrun);
        }
        if last_at.is_some_and(|t| t >= run.slot.open_at) {
            warn!(
                "account.queue: release.overrun mkt={m} open={} last.at={}",
                schedule.local_text(run.slot.open_at),
                last_at.map_or_else(String::new, |t| schedule.local_text(t))
            );
        }
        let elapsed_ms = u64::try_from(run.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        let last_text = last_at.map(|t| schedule.local_text(t));
        let summary = json!({
            "due": schedule.local_text(run.slot.release_at),
            "day": run.slot.day_key(),
            "at": schedule.local_text(run.started_at),
            "sent": run.sent,
            "resent": run.resent,
            "released": counts.released,
            "rejected": counts.rejected,
            "elapsed_ms": elapsed_ms,
            "last_at": last_text,
            "late": run.late,
            "overrun": overrun,
        });
        self.queue.end_run(m, summary.clone());
        info!(
            "account.queue: release.done mkt={m} due={} released={} rejected={} resent={} elapsed.ms={elapsed_ms} last.at={}",
            schedule.local_text(run.slot.release_at),
            counts.released,
            counts.rejected,
            run.resent,
            last_text.as_deref().unwrap_or("-")
        );
        let mut detail = summary;
        detail["market"] = json!(m.as_str());
        self.notices
            .audit()
            .record(AuditEvent::now(AUDIT_SERVICE, audit_kind::QUEUE_RELEASE).detail(detail));
        if let Err(e) = self.queue.compact() {
            warn!("account.queue: compact.failed err=\"{e}\"");
        }
        log_next_release(schedule, now);
    }

    fn block(&mut self, m: Market, rej: &GateReject, waiting: usize) {
        let rsn = match rej.code {
            RejectCode::MarketHalted => "halted",
            RejectCode::DownstreamUnavailable => "order_link_down",
            _ => "risk_not_ready",
        };
        let st = self.markets.entry(m).or_default();
        if st.blocked.map(|(r, _)| r) == Some(rsn) {
            return;
        }
        warn!(
            "account.queue: release.blocked mkt={m} rsn={rsn} waiting={waiting} detail=\"{}\"",
            rej.text
        );
        let since = st.blocked.map_or_else(Instant::now, |(_, s)| s);
        st.blocked = Some((rsn, since));
        self.queue.set_blocked(m, Some(rsn));
    }

    fn unblock(&mut self, m: Market) {
        let Some(st) = self.markets.get_mut(&m) else {
            return;
        };
        let Some((rsn, since)) = st.blocked.take() else {
            return;
        };
        let ms = u64::try_from(since.elapsed().as_millis()).unwrap_or(u64::MAX);
        Metrics::add(&self.metrics.queue_release_blocked_ms, ms);
        info!("account.queue: release.unblocked mkt={m} rsn={rsn} blocked.ms={ms}");
        self.queue.set_blocked(m, None);
    }
}

#[cfg(test)]
mod tests;
