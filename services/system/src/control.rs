//! Per-market trading-halt state and pushes.
//!
//! Each market has two independent halt sources:
//!
//! - **Schedule** ([`crate::schedule`]): halt outside trading sessions.
//! - **Order** ([`crate::order_heartbeat`]): halt all markets when order returns Stop.
//!
//! A market is halted if either source requests it. Pushes follow the effective state and its
//! causes:
//!
//! - `stop_sending` (then wait for ready) when markets halt, and again for a halted market whose
//!   causes change, so a subscriber always knows every cause holding a market (`causes`:
//!   `schedule`, `order_stop`). A subscriber that keeps its own session schedule for a market
//!   ignores `schedule` and still sees an `order_stop` added to or removed from that market.
//! - `resume_sending` when markets resume.
//!
//! Use market `all` when one push covers every market with the same causes.
//!
//! One task serializes every push, including new-subscriber state sync, so each subscriber sees
//! stop and resume in the same order as state changes.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use kunlun_common::market::Market;
use kunlun_common::uds_mux_protocol::ChannelId;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tracing::info;

use crate::account_registry::{AccountRegistry, BroadcastOutcome};
use crate::protocol::{ControlPush, MarketScope};

/// Trading-halt reason: schedule.
pub const REASON_SCHEDULE: &str = "schedule";
/// Trading-halt reason: Stop from order.
pub const REASON_ORDER_STOP: &str = "order_stop";
/// Trading-halt reason: subscription state sync.
pub const REASON_STATE_SYNC: &str = "state_sync";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct MarketFlags {
    schedule_closed: bool,
    order_stopped: bool,
}

impl MarketFlags {
    fn stopped(self) -> bool {
        self.schedule_closed || self.order_stopped
    }

    /// Causes holding the market, in a fixed order.
    fn causes(self) -> Vec<&'static str> {
        let mut out = Vec::with_capacity(2);
        if self.schedule_closed {
            out.push(REASON_SCHEDULE);
        }
        if self.order_stopped {
            out.push(REASON_ORDER_STOP);
        }
        out
    }
}

#[derive(Debug, Default)]
struct State {
    fx: MarketFlags,
    cna: MarketFlags,
    last_outcome: Option<BroadcastOutcome>,
}

impl State {
    fn flags_mut(&mut self, m: Market) -> &mut MarketFlags {
        match m {
            Market::Fx => &mut self.fx,
            Market::CnA => &mut self.cna,
        }
    }

    fn flags(&self, m: Market) -> MarketFlags {
        match m {
            Market::Fx => self.fx,
            Market::CnA => self.cna,
        }
    }

    fn stopped_markets(&self) -> Vec<Market> {
        Market::ALL.into_iter().filter(|m| self.flags(*m).stopped()).collect()
    }

    /// Halted markets with their causes.
    fn stopped_causes(&self) -> Vec<(Market, Vec<&'static str>)> {
        self.stopped_markets()
            .into_iter()
            .map(|m| (m, self.flags(m).causes()))
            .collect()
    }
}

/// Scopes of the `stop_sending` pushes for halted markets with their causes: `all` when every
/// market halts with the same causes, one push per market otherwise.
fn stop_scopes(stops: &[(Market, Vec<&'static str>)]) -> Vec<(MarketScope, Vec<&'static str>)> {
    let markets: Vec<Market> = stops.iter().map(|(m, _)| *m).collect();
    let same = stops.windows(2).all(|w| w[0].1 == w[1].1);
    match stops {
        [(_, causes), ..] if same && MarketScope::from_markets(&markets) == Some(MarketScope::All) => {
            vec![(MarketScope::All, causes.clone())]
        }
        _ => stops.iter().map(|(m, c)| (MarketScope::One(*m), c.clone())).collect(),
    }
}

enum Command {
    Stop {
        scope: MarketScope,
        reason: String,
        causes: Vec<&'static str>,
    },
    Resume {
        scope: MarketScope,
    },
    Sync {
        channel_id: ChannelId,
    },
}

/// Trading-halt control plane.
pub struct ControlPlane {
    state: Arc<Mutex<State>>,
    tx: mpsc::UnboundedSender<Command>,
}

impl ControlPlane {
    /// Create the control plane and start its push task.
    pub fn spawn(registry: Arc<AccountRegistry>, ready_timeout: Duration) -> (Arc<Self>, JoinHandle<()>) {
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, rx) = mpsc::unbounded_channel();
        let handle = tokio::spawn(run_pusher(rx, registry, ready_timeout, state.clone()));
        (Arc::new(Self { state, tx }), handle)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Set whether a market is closed by its schedule.
    pub fn set_schedule_closed(&self, market: Market, closed: bool) {
        self.apply(REASON_SCHEDULE, |st| {
            st.flags_mut(market).schedule_closed = closed;
        });
    }

    /// Set whether order requests a halt across all markets.
    pub fn set_order_stopped(&self, stopped: bool) {
        self.apply(REASON_ORDER_STOP, |st| {
            for m in Market::ALL {
                st.flags_mut(m).order_stopped = stopped;
            }
        });
    }

    /// Whether order currently requests a halt.
    pub fn order_stopped(&self) -> bool {
        let st = self.lock();
        Market::ALL.into_iter().any(|m| st.flags(m).order_stopped)
    }

    /// Whether a market is currently halted.
    pub fn is_stopped(&self, market: Market) -> bool {
        self.lock().flags(market).stopped()
    }

    /// Markets currently halted.
    pub fn stopped_markets(&self) -> Vec<Market> {
        self.lock().stopped_markets()
    }

    /// Result of the most recent halt broadcast.
    pub fn last_outcome(&self) -> Option<BroadcastOutcome> {
        self.lock().last_outcome.clone()
    }

    /// Push current halt state to a new subscriber.
    pub fn sync_subscriber(&self, channel_id: ChannelId) {
        let _ = self.tx.send(Command::Sync { channel_id });
    }

    /// Apply state changes and enqueue pushes under one lock to preserve change order: a stop
    /// for each market that halts or whose causes change while halted, a resume for each that
    /// resumes.
    fn apply(&self, reason: &str, f: impl FnOnce(&mut State)) {
        let mut st = self.lock();
        let before: Vec<MarketFlags> = Market::ALL.iter().map(|m| st.flags(*m)).collect();
        f(&mut st);
        let mut stops = Vec::new();
        let mut to_resume = Vec::new();
        for (i, m) in Market::ALL.into_iter().enumerate() {
            let now = st.flags(m);
            if now.stopped() && now != before[i] {
                stops.push((m, now.causes()));
            } else if !now.stopped() && before[i].stopped() {
                to_resume.push(m);
            }
        }
        for (scope, causes) in stop_scopes(&stops) {
            info!(
                "system.control: stop market={} reason={reason} causes={}",
                scope.as_str(),
                causes.join(",")
            );
            let _ = self.tx.send(Command::Stop {
                scope,
                reason: reason.to_string(),
                causes,
            });
        }
        let Some(scope) = MarketScope::from_markets(&to_resume) else {
            return;
        };
        // from_markets returns one market or all; two markets without all cannot occur.
        let scopes = if scope == MarketScope::All || to_resume.len() == 1 {
            vec![scope]
        } else {
            to_resume.iter().map(|m| MarketScope::One(*m)).collect()
        };
        for scope in scopes {
            info!("system.control: resume market={} reason={reason}", scope.as_str());
            let _ = self.tx.send(Command::Resume { scope });
        }
    }
}

async fn run_pusher(
    mut rx: mpsc::UnboundedReceiver<Command>,
    registry: Arc<AccountRegistry>,
    ready_timeout: Duration,
    state: Arc<Mutex<State>>,
) {
    while let Some(cmd) = rx.recv().await {
        match cmd {
            Command::Stop { scope, reason, causes } => {
                let causes = causes.iter().map(|c| c.to_string()).collect();
                let push = ControlPush::StopSending {
                    market: scope.as_str().to_string(),
                    reason,
                    causes,
                };
                let outcome = registry.broadcast_stop_and_wait(&push, ready_timeout).await;
                if let Ok(mut st) = state.lock() {
                    st.last_outcome = Some(outcome);
                }
            }
            Command::Resume { scope } => {
                let push = ControlPush::ResumeSending {
                    market: scope.as_str().to_string(),
                };
                let (ok, failed) = registry.broadcast(&push).await;
                info!(
                    "system.control: resume.broadcast market={} pushed={} failed={:?}",
                    scope.as_str(),
                    ok.len(),
                    failed
                );
            }
            Command::Sync { channel_id } => {
                // Push complete state: stop for halted markets with their causes, resume for
                // the others. A subscriber reconnecting after system restarts can align its
                // local flags to current state.
                let stopped = state.lock().map(|st| st.stopped_causes()).unwrap_or_default();
                let open: Vec<Market> = Market::ALL
                    .into_iter()
                    .filter(|m| !stopped.iter().any(|(s, _)| s == m))
                    .collect();
                for (scope, causes) in stop_scopes(&stopped) {
                    let push = ControlPush::StopSending {
                        market: scope.as_str().to_string(),
                        reason: REASON_STATE_SYNC.to_string(),
                        causes: causes.iter().map(|c| c.to_string()).collect(),
                    };
                    let ok = registry.push_to(&channel_id, &push).await;
                    info!(
                        "system.control: state.sync cid={} stop={} causes={} pushed={ok}",
                        channel_id.short_hex(),
                        scope.as_str(),
                        causes.join(",")
                    );
                }
                if let Some(scope) = MarketScope::from_markets(&open) {
                    let push = ControlPush::ResumeSending {
                        market: scope.as_str().to_string(),
                    };
                    let ok = registry.push_to(&channel_id, &push).await;
                    info!(
                        "system.control: state.sync cid={} resume={} pushed={ok}",
                        channel_id.short_hex(),
                        scope.as_str()
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn effective_state_combines_sources() {
        let (cp, _h) = ControlPlane::spawn(Arc::new(AccountRegistry::new()), Duration::from_millis(10));
        assert!(cp.stopped_markets().is_empty());
        cp.set_schedule_closed(Market::CnA, true);
        assert_eq!(cp.stopped_markets(), vec![Market::CnA]);
        cp.set_order_stopped(true);
        assert!(cp.is_stopped(Market::Fx) && cp.is_stopped(Market::CnA));
        assert!(cp.order_stopped());
        cp.set_order_stopped(false);
        // A-shares remain halted by the schedule.
        assert_eq!(cp.stopped_markets(), vec![Market::CnA]);
        cp.set_schedule_closed(Market::CnA, false);
        assert!(cp.stopped_markets().is_empty());
    }

    #[tokio::test]
    async fn transitions_and_cause_changes_emit_commands() {
        let state = Arc::new(Mutex::new(State::default()));
        let (tx, mut rx) = mpsc::unbounded_channel();
        let cp = ControlPlane { state, tx };
        cp.set_order_stopped(true);
        cp.set_order_stopped(true);
        cp.set_schedule_closed(Market::Fx, true);
        cp.set_order_stopped(false);
        cp.set_schedule_closed(Market::Fx, true);
        let mut got = Vec::new();
        while let Ok(c) = rx.try_recv() {
            got.push(match c {
                Command::Stop { scope, reason, causes } => {
                    format!("stop:{}:{reason}:{}", scope.as_str(), causes.join("+"))
                }
                Command::Resume { scope } => format!("resume:{}", scope.as_str()),
                Command::Sync { .. } => "sync".into(),
            });
        }
        // Order halts all; a repeated Stop changes nothing; FX's schedule adds a cause to a halted
        // market; when order resumes, FX keeps its schedule cause and A-shares resume.
        assert_eq!(
            got,
            vec![
                "stop:all:order_stop:order_stop",
                "stop:fx:schedule:schedule+order_stop",
                "stop:fx:order_stop:schedule",
                "resume:cna"
            ]
        );
    }

    #[test]
    fn stop_scopes_merge_only_identical_causes_of_every_market() {
        let both = vec![
            (Market::Fx, vec![REASON_ORDER_STOP]),
            (Market::CnA, vec![REASON_ORDER_STOP]),
        ];
        assert_eq!(stop_scopes(&both), vec![(MarketScope::All, vec![REASON_ORDER_STOP])]);
        let mixed = vec![
            (Market::Fx, vec![REASON_SCHEDULE, REASON_ORDER_STOP]),
            (Market::CnA, vec![REASON_ORDER_STOP]),
        ];
        assert_eq!(
            stop_scopes(&mixed),
            vec![
                (MarketScope::One(Market::Fx), vec![REASON_SCHEDULE, REASON_ORDER_STOP]),
                (MarketScope::One(Market::CnA), vec![REASON_ORDER_STOP])
            ]
        );
        assert_eq!(
            stop_scopes(&[(Market::CnA, vec![REASON_SCHEDULE])]),
            vec![(MarketScope::One(Market::CnA), vec![REASON_SCHEDULE])]
        );
        assert!(stop_scopes(&[]).is_empty());
        let st = State {
            cna: MarketFlags {
                schedule_closed: true,
                order_stopped: true,
            },
            ..State::default()
        };
        assert_eq!(
            st.stopped_causes(),
            vec![(Market::CnA, vec![REASON_SCHEDULE, REASON_ORDER_STOP])]
        );
    }
}
