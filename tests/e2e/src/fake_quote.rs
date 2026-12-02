//! Stand-in quote service for the cluster: speaks the quote control and push protocol (`0x15` /
//! `0x16`) on a loopback port without fetching anything, so tests decide which bars exist and
//! when they arrive.
//!
//! - Keeps each subscriber's set the way the real service does (`sync` replaces it, `add` and
//!   `remove` change it) and records every control request.
//! - Answers `sync` and `add` with the snapshot of each item's newest stored bar (its trading day,
//!   previous close and freshness deadline as stored) and a catch-up of the stored bars ending
//!   after each item's `since_us` (only the newest one without it).
//! - Pushes batches to a subscriber's session (the connection of its last control request),
//!   numbered per subscriber.
//! - [`FakeQuote::restart`] closes every connection and listens again on the same port with the
//!   next server epoch; subscriptions survive, as they do in the real service's store.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use chrono::{DateTime, Datelike};
use kunlun_common::quote::cna::{CnaBar, CnaBarUpdate};
use kunlun_common::quote::sub::{
    ControlOp, MarketEvent, MarketPhase, MarketSchedule, QuoteControl, QuoteControlAck, QuoteEventBatch,
};
use kunlun_common::quote::QuoteSymbol;
use kunlun_common::redundant_tcp_server::{InboundPayload, RedundantTcpServer, SessionPushHandle};
use kunlun_common::uds_mux_protocol::STATUS_OK;
use tokio::sync::mpsc;

/// Period of the A-share bars (microseconds).
pub const BAR_US: i64 = 300_000_000;

#[derive(Default)]
struct State {
    epoch: u64,
    /// Next push number per subscriber.
    next_seq: BTreeMap<String, u64>,
    controls: Vec<QuoteControl>,
    sets: BTreeMap<String, BTreeSet<String>>,
    bars: BTreeMap<String, Vec<CnaBar>>,
    /// Previous close and freshness deadline of a symbol's snapshot.
    snapshot: BTreeMap<String, (Option<String>, i64)>,
    /// Session of each subscriber's last control request.
    push: BTreeMap<String, Arc<SessionPushHandle>>,
    /// Subscriber of the last control request.
    last: Option<String>,
}

impl State {
    fn seq(&self, subscriber: &str) -> u64 {
        self.next_seq.get(subscriber).copied().unwrap_or(1)
    }
}

/// A running stand-in quote service.
pub struct FakeQuote {
    port: u16,
    state: Arc<Mutex<State>>,
    server: Option<RedundantTcpServer>,
}

impl FakeQuote {
    /// Listen on `127.0.0.1:{port}`.
    pub async fn start(port: u16) -> Result<Self> {
        let state = Arc::new(Mutex::new(State {
            epoch: 1,
            ..State::default()
        }));
        let server = Self::bind(port, state.clone()).await?;
        Ok(Self {
            port,
            state,
            server: Some(server),
        })
    }

    async fn bind(port: u16, state: Arc<Mutex<State>>) -> Result<RedundantTcpServer> {
        let (tx, mut rx) = mpsc::channel::<InboundPayload>(64);
        let server = RedundantTcpServer::bind(&format!("127.0.0.1:{port}"), tx, 1, 5, "quote   ")
            .await
            .context("fake quote listener")?;
        tokio::spawn(async move {
            while let Some(p) = rx.recv().await {
                let Ok(req) = QuoteControl::decode(&p.payload) else {
                    let _ = p.committer.reject(p.seq, "not a quote control request").await;
                    continue;
                };
                let ack = {
                    let mut s = state.lock().expect("fake quote state");
                    s.controls.push(req.clone());
                    s.push.insert(req.subscriber.clone(), p.push_handle.clone());
                    s.last = Some(req.subscriber.clone());
                    answer(&mut s, &req)
                };
                let _ = p
                    .committer
                    .commit_with_reply(p.seq, STATUS_OK, &ack.encode().unwrap_or_default())
                    .await;
            }
        });
        Ok(server)
    }

    /// Port it listens on.
    pub fn port(&self) -> u16 {
        self.port
    }

    /// Close every connection and listen again with the next server epoch.
    pub async fn restart(&mut self) -> Result<()> {
        if let Some(server) = self.server.take() {
            server.shutdown().await;
        }
        {
            let mut s = self.state.lock().expect("fake quote state");
            s.epoch += 1;
            s.next_seq.clear();
            s.push.clear();
            s.last = None;
        }
        // The port is free once the old listener closed; retry briefly in case it lingers.
        let mut last = None;
        for _ in 0..50 {
            match Self::bind(self.port, self.state.clone()).await {
                Ok(server) => {
                    self.server = Some(server);
                    return Ok(());
                }
                Err(e) => last = Some(e),
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        Err(last.unwrap_or_else(|| anyhow::anyhow!("fake quote did not listen again")))
    }

    /// The set `subscriber` has now.
    pub fn set_of(&self, subscriber: &str) -> BTreeSet<String> {
        self.state
            .lock()
            .expect("fake quote state")
            .sets
            .get(subscriber)
            .cloned()
            .unwrap_or_default()
    }

    /// Every control request so far.
    pub fn controls(&self) -> Vec<QuoteControl> {
        self.state.lock().expect("fake quote state").controls.clone()
    }

    /// Keep a bar of `symbol` for later catch-ups and snapshots.
    pub fn store(&self, symbol: &str, bar: CnaBar) {
        let mut s = self.state.lock().expect("fake quote state");
        let bars = s.bars.entry(symbol.to_string()).or_default();
        bars.retain(|b| b.bar_end_us != bar.bar_end_us);
        bars.push(bar);
        bars.sort_by_key(|b| b.bar_end_us);
    }

    /// Previous close and freshness deadline the snapshots of `symbol` carry.
    pub fn set_snapshot(&self, symbol: &str, prev_close: Option<&str>, fresh_until_us: i64) {
        let mut s = self.state.lock().expect("fake quote state");
        s.snapshot
            .insert(symbol.to_string(), (prev_close.map(String::from), fresh_until_us));
    }

    /// Push one batch to the session of the last control request.
    pub async fn push(&self, events: Vec<MarketEvent>) -> Result<()> {
        let last = self.state.lock().expect("fake quote state").last.clone();
        let Some(subscriber) = last else {
            bail!("no subscriber session to push to");
        };
        self.push_to(&subscriber, events).await
    }

    /// Push one batch to `subscriber`'s session.
    pub async fn push_to(&self, subscriber: &str, events: Vec<MarketEvent>) -> Result<()> {
        let (handle, batch) = {
            let mut s = self.state.lock().expect("fake quote state");
            let Some(handle) = s.push.get(subscriber).cloned() else {
                bail!("no session of {subscriber} to push to");
            };
            let push_seq = s.seq(subscriber);
            s.next_seq.insert(subscriber.to_string(), push_seq + 1);
            (
                handle,
                QuoteEventBatch {
                    server_epoch: s.epoch,
                    push_seq,
                    events,
                },
            )
        };
        handle.push(&batch.encode()?).await.context("push to the subscriber")
    }

    /// Wait until `subscriber`'s set is exactly `symbols`.
    pub async fn wait_set(&self, subscriber: &str, symbols: &[&str], timeout: Duration) -> Result<()> {
        let want: BTreeSet<String> = symbols.iter().map(|s| s.to_string()).collect();
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let have = self.set_of(subscriber);
            if have == want {
                return Ok(());
            }
            if tokio::time::Instant::now() >= deadline {
                bail!("{subscriber} subscribes {have:?} at the fake quote service, expected {want:?}");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

fn answer(s: &mut State, req: &QuoteControl) -> QuoteControlAck {
    let mut ack = QuoteControlAck {
        request_id: req.request_id,
        server_epoch: s.epoch,
        next_push_seq: s.seq(&req.subscriber),
        ..QuoteControlAck::default()
    };
    let set = s.sets.entry(req.subscriber.clone()).or_default();
    let asked: BTreeSet<String> = req.items.iter().map(|i| i.symbol.clone()).collect();
    match req.op {
        ControlOp::Sync => {
            ack.removed = set
                .difference(&asked)
                .map(|x| QuoteSymbol {
                    market: 2,
                    symbol: x.clone(),
                })
                .collect();
            *set = asked;
        }
        ControlOp::Add => set.extend(asked),
        ControlOp::Remove => set.retain(|x| !asked.contains(x)),
        ControlOp::List => {}
    }
    ack.active = set
        .iter()
        .map(|x| QuoteSymbol {
            market: 2,
            symbol: x.clone(),
        })
        .collect();
    if matches!(req.op, ControlOp::Sync | ControlOp::Add) {
        for item in &req.items {
            if let Some(newest) = s.bars.get(&item.symbol).and_then(|b| b.last()) {
                let (prev_close, fresh_until_us) = s.snapshot.get(&item.symbol).cloned().unwrap_or_default();
                if let Some(snap) =
                    cna_update(&item.symbol, vec![newest.clone()], fresh_until_us).to_snapshot(prev_close)
                {
                    ack.snapshots.push(snap);
                }
            }
            let bars: Vec<CnaBar> = s
                .bars
                .get(&item.symbol)
                .map(|b| {
                    b.iter()
                        .filter(|b| item.since_us.is_none_or(|since| b.bar_end_us > since))
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            if !bars.is_empty() {
                ack.catch_up.push(cna(&item.symbol, bars));
            }
        }
    }
    ack.schedules = vec![MarketSchedule {
        market: 2,
        cycle_s: 300,
        bar_period_s: 300,
        state: MarketPhase::Open,
        fresh_until_us: 0,
        session_closed_day: None,
    }];
    ack
}

/// One complete A-share bar.
pub fn bar(end_us: i64, high: &str, low: &str, close: &str, volume: u64) -> CnaBar {
    CnaBar {
        bar_end_us: end_us,
        open: close.into(),
        high: high.into(),
        low: low.into(),
        close: close.into(),
        volume,
        is_final: true,
        rev: 1,
    }
}

/// A push event with bars of `symbol` and no freshness deadline.
pub fn cna(symbol: &str, bars: Vec<CnaBar>) -> MarketEvent {
    cna_until(symbol, bars, 0)
}

/// A push event with bars of `symbol` the service vouches for until `fresh_until_us`.
pub fn cna_until(symbol: &str, bars: Vec<CnaBar>, fresh_until_us: i64) -> MarketEvent {
    MarketEvent::Cna(cna_update(symbol, bars, fresh_until_us))
}

fn cna_update(symbol: &str, bars: Vec<CnaBar>, fresh_until_us: i64) -> CnaBarUpdate {
    let trading_day = bars.last().map_or(0, |b| shanghai_day(b.bar_end_us));
    CnaBarUpdate {
        symbol: symbol.into(),
        period_s: 300,
        trading_day,
        bars,
        fetched_us: 0,
        source: "file".into(),
        fresh_until_us,
    }
}

/// Trading day (`YYYYMMDD`) of a bar ending at `end_us`: its Shanghai date (UTC+8 all year).
pub fn shanghai_day(end_us: i64) -> u32 {
    DateTime::from_timestamp_micros(end_us + 8 * 3_600_000_000).map_or(0, |t| {
        let d = t.date_naive();
        u32::try_from(d.year()).unwrap_or(0) * 10_000 + d.month() * 100 + d.day()
    })
}

/// Start of the first bar that begins at or after `t_us`.
pub fn first_bar_start(t_us: i64) -> i64 {
    (t_us + BAR_US - 1).div_euclid(BAR_US) * BAR_US
}
