//! K6a report channel from order to reply (`RedundantChannel<TcpTransport>` client, cumulative acknowledgment).
//!
//! ```text
//! Report pipeline -> ReportOutbox (queue and acknowledgment tracking) -> sender task
//! -> RedundantChannel -> reply. Per-report AckTickets advance the acknowledgment watermark,
//! which is recorded as a journal Acked entry.
//! ```
//!
//! - An offline reply service does not block startup. The channel reconnects in the background,
//!   while reports remain in [`ReportOutbox`] and the journal. Send only when a slot is connected;
//!   `RedundantChannel::send` fails immediately if every slot is disconnected.
//! - Send each report with `send_with_ack` and retain its AckTicket. The ticket follows its report
//!   through the channel outbox even after sequence rebasing; acknowledgment then advances the watermark.
//! - Resend channel-dropped frames with `43=Y`; downstream deduplicates by (49,56,34).
//! - For a trading day, the acknowledgment watermark is the lowest unconfirmed ID minus one,
//!   or the highest enqueued ID when all are confirmed. Journal each advance as `Acked`; after
//!   restart, resend only reports beyond the watermark.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::NaiveDate;
use kunlun_common::market::Market;
use kunlun_common::redundant_channel::{
    run_reconnect_loop, AckOutcome, AckTicket, RedundantChannel, RedundantConfig, RejectNotifier,
};
use kunlun_common::transport_tcp::TcpTransport;
use kunlun_common::uds_mux_protocol::ChannelId;
use kunlun_sim_core::Clock;
use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tracing::{debug, error, info, warn};

use crate::journal::Journal;
use crate::report::encode_fix::{resend_with_poss_dup, to_payload};

/// Report awaiting transmission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    /// Market.
    pub market: Market,
    /// Trading day.
    pub date: NaiveDate,
    /// Report ID.
    pub report_id: u64,
    /// FIX payload.
    pub fix: Vec<u8>,
    /// Whether this is already a resend (`43=Y`).
    pub poss_dup: bool,
}

#[derive(Debug, Default)]
struct DayAck {
    outstanding: BTreeSet<u64>,
    highest: u64,
    reported: u64,
}

/// Acknowledgment progress by (market, trading day).
#[derive(Debug, Default)]
struct AckTracker {
    days: BTreeMap<(Market, NaiveDate), DayAck>,
}

impl AckTracker {
    fn enqueued(&mut self, market: Market, date: NaiveDate, id: u64) {
        let d = self.days.entry((market, date)).or_default();
        d.outstanding.insert(id);
        d.highest = d.highest.max(id);
    }

    fn acked(&mut self, market: Market, date: NaiveDate, id: u64) {
        if let Some(d) = self.days.get_mut(&(market, date)) {
            d.outstanding.remove(&id);
        }
    }

    fn outstanding(&self) -> usize {
        self.days.values().map(|d| d.outstanding.len()).sum()
    }

    fn take_watermarks(&mut self) -> Vec<(Market, NaiveDate, u64)> {
        let mut out = Vec::new();
        for ((m, date), d) in self.days.iter_mut() {
            let mark = match d.outstanding.first() {
                Some(min) => min.saturating_sub(1),
                None => d.highest,
            };
            if mark > d.reported {
                d.reported = mark;
                out.push((*m, *date, mark));
            }
        }
        // Stop tracking old trading days once fully acknowledged and journaled.
        let latest: BTreeMap<Market, NaiveDate> = self.days.keys().fold(BTreeMap::new(), |mut acc, (m, d)| {
            let e = acc.entry(*m).or_insert(*d);
            if *d > *e {
                *e = *d;
            }
            acc
        });
        self.days
            .retain(|(m, date), d| !d.outstanding.is_empty() || d.reported < d.highest || latest.get(m) == Some(date));
        out
    }
}

#[derive(Debug, Default)]
struct OutboxInner {
    queue: VecDeque<Outgoing>,
    acks: AckTracker,
}

/// Report queue and acknowledgment tracker, filled by the pipeline and drained by the sender task.
#[derive(Debug, Default)]
pub struct ReportOutbox {
    inner: Mutex<OutboxInner>,
    notify: Notify,
}

impl ReportOutbox {
    /// Create an empty queue.
    pub fn new() -> Self {
        Self::default()
    }

    /// Enqueue a new report.
    pub fn push_back(&self, item: Outgoing) {
        {
            let mut g = self.inner.lock();
            g.acks.enqueued(item.market, item.date, item.report_id);
            g.queue.push_back(item);
        }
        self.notify.notify_one();
    }

    /// Put tracked reports back at the front for resend, preserving their order.
    fn requeue_front(&self, items: Vec<Outgoing>) {
        if items.is_empty() {
            return;
        }
        {
            let mut g = self.inner.lock();
            for item in items.into_iter().rev() {
                g.queue.push_front(item);
            }
        }
        self.notify.notify_one();
    }

    fn front(&self) -> Option<Outgoing> {
        self.inner.lock().queue.front().cloned()
    }

    fn pop_front(&self) {
        self.inner.lock().queue.pop_front();
    }

    fn acked(&self, market: Market, date: NaiveDate, id: u64) {
        self.inner.lock().acks.acked(market, date, id);
    }

    fn take_watermarks(&self) -> Vec<(Market, NaiveDate, u64)> {
        self.inner.lock().acks.take_watermarks()
    }

    /// Number of reports not yet sent.
    pub fn queued(&self) -> usize {
        self.inner.lock().queue.len()
    }

    /// Reports not yet acknowledged by reply, including queued and sent reports.
    pub fn outstanding(&self) -> usize {
        self.inner.lock().acks.outstanding()
    }

    async fn notified(&self) {
        self.notify.notified().await;
    }
}

/// Log channel rejects or drops; AckTicket results drive resends.
struct DropLogger;

#[async_trait]
impl RejectNotifier for DropLogger {
    async fn on_reject(&self, seq: u64, _payload: Option<Bytes>, reason: String) {
        // Do not resend explicit reply rejections; reply's dead-letter path finalizes them.
        error!("order.report: k6a.rejected seq={seq} reason=\"{reason}\"");
    }

    async fn on_dropped(&self, seq: u64, _payload: Bytes, reason: &str) {
        warn!("order.report: k6a.dropped seq={seq} reason={reason} action=\"resend with 43=Y\"");
    }
}

struct Inflight {
    ticket: AckTicket,
    item: Outgoing,
}

/// K6a connection.
pub struct ReplyLink {
    channel: Arc<RedundantChannel<TcpTransport>>,
    outbox: Arc<ReportOutbox>,
    tasks: Vec<JoinHandle<()>>,
    sent_total: Arc<AtomicU64>,
}

impl ReplyLink {
    /// Build the channel and start reconnect and sender tasks.
    pub fn start(
        reply_addr: &str,
        cfg: RedundantConfig,
        outbox: Arc<ReportOutbox>,
        journal: Arc<Journal>,
        clock: Clock,
    ) -> Self {
        let slot_count = cfg.slot_count.max(1);
        let channel = RedundantChannel::new(
            ChannelId::new_v4(),
            Arc::new(TcpTransport::new(reply_addr.to_string())),
            cfg,
            None,
            Some(Arc::new(DropLogger)),
        );
        info!(
            "order.report: k6a.start addr=\"{reply_addr}\" cid={} slots={slot_count}",
            channel.channel_id.short_hex()
        );
        let mut tasks = Vec::with_capacity(slot_count + 1);
        for slot in 0..slot_count {
            let ch = channel.clone();
            tasks.push(tokio::spawn(async move {
                run_reconnect_loop(ch, slot).await;
            }));
        }
        let sent_total = Arc::new(AtomicU64::new(0));
        let sender = Sender {
            channel: channel.clone(),
            outbox: outbox.clone(),
            journal,
            clock,
            inflight: VecDeque::new(),
            sent_total: sent_total.clone(),
            send_failing: false,
        };
        tasks.push(tokio::spawn(sender.run()));
        Self {
            channel,
            outbox,
            tasks,
            sent_total,
        }
    }

    /// Underlying channel.
    pub fn channel(&self) -> &Arc<RedundantChannel<TcpTransport>> {
        &self.channel
    }

    /// Number of reports sent to the channel, including resends.
    pub fn sent_total(&self) -> u64 {
        self.sent_total.load(Ordering::Relaxed)
    }

    /// Wait for reply to acknowledge every report or until timeout; return whether all are cleared.
    pub async fn wait_drained(&self, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            if self.outbox.outstanding() == 0 {
                return true;
            }
            if tokio::time::Instant::now() >= deadline {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// Stop reconnect and sender tasks, closing the connection.
    pub fn abort(&self) {
        for t in &self.tasks {
            t.abort();
        }
    }
}

impl Drop for ReplyLink {
    fn drop(&mut self) {
        self.abort();
    }
}

struct Sender {
    channel: Arc<RedundantChannel<TcpTransport>>,
    outbox: Arc<ReportOutbox>,
    journal: Arc<Journal>,
    clock: Clock,
    inflight: VecDeque<Inflight>,
    sent_total: Arc<AtomicU64>,
    send_failing: bool,
}

impl Sender {
    async fn run(mut self) {
        let mut tick = tokio::time::interval(Duration::from_millis(10));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = self.outbox.notified() => {}
                _ = tick.tick() => {}
            }
            self.process_acks();
            self.pump().await;
        }
    }

    fn as_resend(&self, mut item: Outgoing) -> Outgoing {
        if !item.poss_dup {
            match resend_with_poss_dup(&item.fix, (self.clock)().timestamp_micros()) {
                Ok(fix) => {
                    item.fix = fix;
                    item.poss_dup = true;
                }
                Err(e) => warn!(
                    "order.report: resend.encode.failed report.id={} err=\"{e}\"",
                    item.report_id
                ),
            }
        }
        item
    }

    /// Consume acknowledgment results in send order. Confirmed or explicitly rejected reports
    /// advance the watermark; channel-dropped reports return to the queue front with `43=Y`.
    /// Stop at the first pending result and process later results in a future pass.
    fn process_acks(&mut self) {
        let mut resend = Vec::new();
        while let Some(f) = self.inflight.front_mut() {
            let Some(outcome) = f.ticket.try_outcome() else {
                break;
            };
            let f = self.inflight.pop_front().expect("front is present");
            match outcome {
                AckOutcome::Acked | AckOutcome::Rejected => {
                    self.outbox.acked(f.item.market, f.item.date, f.item.report_id);
                }
                AckOutcome::Dropped(reason) => {
                    warn!(
                        "order.report: k6a.resend report.id={} reason={reason}",
                        f.item.report_id
                    );
                    resend.push(self.as_resend(f.item));
                }
            }
        }
        self.outbox.requeue_front(resend);
        for (market, date, up_to) in self.outbox.take_watermarks() {
            debug!("order.report: k6a.acked market={market} date={date} up.to={up_to}");
            if let Err(e) = self.journal.append_acked(market, date, up_to) {
                warn!("order.journal: acked.write.failed market={market} err=\"{e}\"");
            }
        }
    }
    async fn pump(&mut self) {
        while let Some(item) = self.outbox.front() {
            if !self.channel.any_slot_up().await {
                return;
            }
            let payload = to_payload(&item.fix);
            match self.channel.send_with_ack(payload).await {
                Ok(ticket) => {
                    if self.send_failing {
                        info!("order.report: k6a.send.recovered");
                        self.send_failing = false;
                    }
                    self.outbox.pop_front();
                    self.sent_total.fetch_add(1, Ordering::Relaxed);
                    self.inflight.push_back(Inflight { ticket, item });
                }
                Err(e) => {
                    if !self.send_failing {
                        warn!(
                            "order.report: k6a.send.failed queued={} err=\"{e}\"",
                            self.outbox.queued()
                        );
                        self.send_failing = true;
                    }
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 1, day).unwrap()
    }

    #[test]
    fn watermark_waits_for_lowest_outstanding() {
        let mut t = AckTracker::default();
        for id in 1..=5 {
            t.enqueued(Market::Fx, d(7), id);
        }
        assert!(t.take_watermarks().is_empty());
        t.acked(Market::Fx, d(7), 2);
        t.acked(Market::Fx, d(7), 3);
        assert!(t.take_watermarks().is_empty(), "report 1 is not yet acknowledged");
        t.acked(Market::Fx, d(7), 1);
        assert_eq!(t.take_watermarks(), vec![(Market::Fx, d(7), 3)]);
        t.acked(Market::Fx, d(7), 5);
        t.acked(Market::Fx, d(7), 4);
        assert_eq!(t.take_watermarks(), vec![(Market::Fx, d(7), 5)]);
        assert!(t.take_watermarks().is_empty());
        assert_eq!(t.outstanding(), 0);
    }

    #[test]
    fn markets_and_days_are_independent() {
        let mut t = AckTracker::default();
        t.enqueued(Market::Fx, d(7), 9);
        t.enqueued(Market::Fx, d(8), 1);
        t.enqueued(Market::CnA, d(7), 1);
        t.acked(Market::Fx, d(8), 1);
        t.acked(Market::CnA, d(7), 1);
        let mut w = t.take_watermarks();
        w.sort();
        // On January 7, FX starts at ID 9; lower IDs are considered previously acknowledged.
        assert_eq!(
            w,
            vec![(Market::Fx, d(7), 8), (Market::Fx, d(8), 1), (Market::CnA, d(7), 1)]
        );
        assert_eq!(t.outstanding(), 1);
        t.acked(Market::Fx, d(7), 9);
        assert_eq!(t.take_watermarks(), vec![(Market::Fx, d(7), 9)]);
    }

    #[test]
    fn outbox_requeue_keeps_order() {
        let ob = ReportOutbox::new();
        let item = |id| Outgoing {
            market: Market::Fx,
            date: d(7),
            report_id: id,
            fix: vec![],
            poss_dup: false,
        };
        ob.push_back(item(3));
        ob.requeue_front(vec![item(1), item(2)]);
        let mut seen = Vec::new();
        while let Some(i) = ob.front() {
            seen.push(i.report_id);
            ob.pop_front();
        }
        assert_eq!(seen, vec![1, 2, 3]);
        assert_eq!(ob.outstanding(), 1, "only push_back entries are tracked");
    }
}
