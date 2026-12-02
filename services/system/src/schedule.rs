//! Trigger stop or resume from each market's trading schedule.
//!
//! Every `schedule_check_interval_ms`, convert current UTC time to each market's local time
//! and check trading weekdays and session windows with `MarketParams::session_phase`. Notify
//! [`ControlPlane`] on changes. Evaluate immediately at startup so a closed market starts halted.
//!
//! The default all-day, every-day schedule is always open and generates no pushes.
//! Markets with `schedule_enabled = false` are not evaluated.

use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use kunlun_common::market::{Market, MarketParams};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::{info, warn};

use crate::config::MarketsConfig;
use crate::control::ControlPlane;

/// Market governed by a trading schedule.
#[derive(Debug, Clone)]
pub struct ScheduledMarket {
    /// Market.
    pub market: Market,
    /// Time zone, trading weekdays, and sessions.
    pub params: MarketParams,
}

impl ScheduledMarket {
    /// Whether the market is closed to orders at a UTC instant.
    pub fn closed_at(&self, now: DateTime<Utc>) -> Result<bool, String> {
        Ok(!self.params.session_phase(now)?.accepts_orders())
    }
}

/// Select markets with enabled schedules from configuration.
pub fn scheduled_markets(cfg: &MarketsConfig) -> Result<Vec<ScheduledMarket>, String> {
    let mut out = Vec::new();
    for m in Market::ALL {
        let c = cfg.get(m);
        if !c.schedule_enabled {
            info!("system.schedule: disabled market={}", m.as_str());
            continue;
        }
        let params = c.to_params(m)?;
        info!(
            "system.schedule: enabled market={} tz={} weekdays={:?} sessions={} always.open={}",
            m.as_str(),
            params.timezone,
            params.trading_weekdays,
            params.sessions.len(),
            c.is_always_open()
        );
        out.push(ScheduledMarket { market: m, params });
    }
    Ok(out)
}

/// Evaluate once and notify the control plane of changes; `last` holds prior closed states.
pub fn evaluate(markets: &[ScheduledMarket], now: DateTime<Utc>, last: &mut [Option<bool>], control: &ControlPlane) {
    for (i, sm) in markets.iter().enumerate() {
        match sm.closed_at(now) {
            Ok(closed) => {
                if last[i] != Some(closed) {
                    info!(
                        "system.schedule: transition market={} closed={closed}",
                        sm.market.as_str()
                    );
                    control.set_schedule_closed(sm.market, closed);
                    last[i] = Some(closed);
                }
            }
            Err(e) => warn!(
                "system.schedule: evaluate.failed market={} err=\"{e}\"",
                sm.market.as_str()
            ),
        }
    }
}

/// Evaluate synchronously once, then start the periodic task.
pub fn spawn(
    markets: Vec<ScheduledMarket>,
    every: Duration,
    control: Arc<ControlPlane>,
    mut stop: watch::Receiver<bool>,
) -> JoinHandle<()> {
    let mut last = vec![None; markets.len()];
    evaluate(&markets, Utc::now(), &mut last, &control);
    tokio::spawn(async move {
        if markets.is_empty() {
            return;
        }
        let mut tick = tokio::time::interval(every.max(Duration::from_millis(50)));
        tick.tick().await;
        loop {
            tokio::select! {
                _ = tick.tick() => evaluate(&markets, Utc::now(), &mut last, &control),
                r = stop.changed() => {
                    if r.is_err() || *stop.borrow() {
                        return;
                    }
                }
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account_registry::AccountRegistry;
    use crate::config::MarketScheduleConfig;
    use chrono::TimeZone;
    use kunlun_common::market::{SessionKind, SessionWindow};

    fn cna_sessions() -> MarketScheduleConfig {
        let t = |h, m| chrono::NaiveTime::from_hms_opt(h, m, 0).unwrap();
        MarketScheduleConfig {
            schedule_enabled: true,
            timezone: Some("Asia/Shanghai".into()),
            day_cutoff: None,
            trading_weekdays: vec![1, 2, 3, 4, 5],
            sessions: vec![
                SessionWindow {
                    start: t(9, 30),
                    end: t(11, 30),
                    kind: SessionKind::Continuous,
                },
                SessionWindow {
                    start: t(13, 0),
                    end: t(15, 0),
                    kind: SessionKind::Continuous,
                },
            ],
        }
    }

    #[test]
    fn always_open_never_closes() {
        let cfg = MarketsConfig::default();
        let ms = scheduled_markets(&cfg).unwrap();
        assert_eq!(ms.len(), 2);
        // Sunday 03:00 UTC is also open.
        let sunday = Utc.with_ymd_and_hms(2026, 1, 4, 3, 0, 0).unwrap();
        for m in &ms {
            assert!(!m.closed_at(sunday).unwrap());
        }
    }

    #[test]
    fn session_table_determines_closed() {
        let p = cna_sessions().to_params(Market::CnA).unwrap();
        let sm = ScheduledMarket {
            market: Market::CnA,
            params: p,
        };
        // Monday, 2026-01-05, 10:00 Shanghai = 02:00 UTC: open.
        assert!(!sm
            .closed_at(Utc.with_ymd_and_hms(2026, 1, 5, 2, 0, 0).unwrap())
            .unwrap());
        // Shanghai noon recess at 12:00 = 04:00 UTC: closed.
        assert!(sm
            .closed_at(Utc.with_ymd_and_hms(2026, 1, 5, 4, 0, 0).unwrap())
            .unwrap());
        // Saturday: closed.
        assert!(sm
            .closed_at(Utc.with_ymd_and_hms(2026, 1, 3, 2, 0, 0).unwrap())
            .unwrap());
    }

    #[tokio::test]
    async fn evaluate_notifies_only_on_transition() {
        let (cp, _h) = ControlPlane::spawn(Arc::new(AccountRegistry::new()), Duration::from_millis(10));
        let p = cna_sessions().to_params(Market::CnA).unwrap();
        let ms = vec![ScheduledMarket {
            market: Market::CnA,
            params: p,
        }];
        let mut last = vec![None];
        evaluate(&ms, Utc.with_ymd_and_hms(2026, 1, 5, 4, 0, 0).unwrap(), &mut last, &cp);
        assert!(cp.is_stopped(Market::CnA));
        assert!(!cp.is_stopped(Market::Fx));
        evaluate(&ms, Utc.with_ymd_and_hms(2026, 1, 5, 5, 30, 0).unwrap(), &mut last, &cp);
        assert!(!cp.is_stopped(Market::CnA));
        assert_eq!(last, vec![Some(false)]);
    }

    #[test]
    fn disabled_market_is_skipped() {
        let mut cfg = MarketsConfig::default();
        cfg.fx.schedule_enabled = false;
        let ms = scheduled_markets(&cfg).unwrap();
        assert_eq!(ms.len(), 1);
        assert_eq!(ms[0].market, Market::CnA);
    }
}
