//! `kunlun-quote instruments …`: the instrument master from the command line.
//!
//! | Command | Effect | Exit code |
//! |---|---|---|
//! | `instruments status` | The stored days, newest first: status, revision, phase, rows per board, source, computed limits, differences, attempts, the last error | 0, 6 when the store cannot be read |
//! | `instruments show <symbol> [--day YYYYMMDD]` | One row of the day (default: the newest ready day) | 0, 1 when the day has no such row, 6 |
//! | `instruments fetch [--phase preopen\|confirm] [--force]` | Fetch now: through the running service (`POST /admin/instruments/fetch` on `[admin] bind`, which also pushes the version to the subscribers), or, when no service answers there, in this process (the version is stored but nobody is told until the clients look again) | 0, 5 when the attempt fails or the day does not trade without `--force`, 6 |
//! | `instruments industries` | Read the industries now through the running service (`POST /admin/instruments/industries`), which puts them into the newest ready version and tells the subscribers; some minutes | 0, 5 when nothing was taken or no service answers |
//!
//! `status` and `show` read the primary database directly and work whether the service runs or
//! not.

use std::sync::Arc;
use std::time::Duration;

use chrono::DateTime;
use kunlun_common::instrument::{day_of_number, Board, DayStatus, InstrumentStatus, LimitSource, INSTRUMENT_MARKET};
use kunlun_common::market::price::format_scaled;
use kunlun_db::pool::DbPool;
use kunlun_db::DbTarget;

use super::job::{FetchRefused, InstrumentJob, JobParts};
use crate::app::QuoteError;
use crate::config::{QuoteConfig, QUOTE_DB};
use crate::core::clock::Clock;
use crate::metrics::QuoteMetrics;
use crate::store::cli::Outcome;
use crate::store::instruments::{self as rows, DayRow, InstrumentRecord};
use crate::store::{schema, Store};

/// Days `status` lists.
pub const STATUS_DAYS: i64 = 20;
/// Longest wait for a fetch through the running service.
pub const FETCH_TIMEOUT: Duration = Duration::from_secs(900);

async fn primary(cfg: &QuoteConfig) -> Result<DbPool, QuoteError> {
    let conn = cfg.database.connection();
    let target = DbTarget::from_config(&conn)
        .map_err(|e| QuoteError::Db(e.to_string()))?
        .with_names(&QUOTE_DB);
    let pool = DbPool::open_existing(&target, &conn)
        .await
        .map_err(|e| QuoteError::Db(target.describe(&e)))?;
    let status = kunlun_db::migrate::status(
        pool.pool(),
        target.backend(),
        &schema::schema(&cfg.database.migrations_table),
    )
    .await
    .map_err(|e| QuoteError::Db(e.to_string()))?;
    if !status.is_current() {
        pool.close().await;
        return Err(QuoteError::Db(format!(
            "{}: the schema is not current ({}); start kunlun-quote once",
            target.redacted(),
            status.summary()
        )));
    }
    Ok(pool)
}

fn time(us: Option<i64>) -> String {
    us.and_then(DateTime::from_timestamp_micros)
        .map_or_else(|| "-".into(), |t| t.format("%Y-%m-%dT%H:%M:%SZ").to_string())
}

/// One line of a day's header.
pub fn day_line(h: &DayRow) -> String {
    let boards: Vec<String> = Board::ALL
        .iter()
        .filter_map(|b| h.board_counts.get(b.as_str()).map(|n| format!("{}={n}", b.as_str())))
        .collect();
    format!(
        "{} {} rev={} phase={} rows={} boards={} source={} computed={} mismatch={} gb2312_outside={} attempts={} published={} error={}",
        h.trading_day,
        h.status,
        h.rev,
        h.phase.map_or_else(|| "-".to_string(), |p| p.to_string()),
        h.row_count,
        if boards.is_empty() { "-".to_string() } else { boards.join(",") },
        h.source.as_deref().unwrap_or("-"),
        h.limit_computed,
        h.mismatch_count,
        h.name_outside_gb2312,
        h.attempts,
        time(h.published_us),
        h.last_error.as_deref().map_or_else(|| "-".to_string(), |e| format!("{e:?}"))
    )
}

/// The lines of one row.
pub fn row_lines(day: u32, r: &InstrumentRecord) -> Vec<String> {
    let x = &r.row;
    let px = |m: Option<i64>| m.map_or_else(|| "-".to_string(), |v| format_scaled(v, r.px_scale));
    vec![
        format!("{} {}", x.symbol, x.name),
        format!(
            "day={day} board={} exchange={} status={}",
            Board::from_u8(x.board).map_or_else(|| x.board.to_string(), |b| b.as_str().to_string()),
            x.exchange,
            InstrumentStatus::from_u8(x.status).map_or_else(|| x.status.to_string(), |s| s.to_string())
        ),
        format!("flags={}", x.flags),
        format!(
            "prev_close={} limit_up={} limit_down={} limit_pct={} limit_source={}",
            px(x.prev_close_m),
            px(x.limit_up_m),
            px(x.limit_down_m),
            x.limit_pct.map_or_else(|| "-".to_string(), |p| p.to_string()),
            LimitSource::from_u8(x.limit_source).map_or_else(|| x.limit_source.to_string(), |s| s.to_string())
        ),
        format!(
            "min_qty={} qty_step={} list_date={}",
            x.min_qty,
            x.qty_step,
            x.list_date.map_or_else(|| "-".to_string(), |d| d.to_string())
        ),
        format!(
            "total_shares={} float_shares={} industry={} source={}",
            x.total_shares.map_or_else(|| "-".to_string(), |v| v.to_string()),
            x.float_shares.map_or_else(|| "-".to_string(), |v| v.to_string()),
            x.industry.as_deref().unwrap_or("-"),
            r.source
        ),
    ]
}

/// `instruments status`.
pub async fn status(cfg: &QuoteConfig) -> Result<Outcome, QuoteError> {
    let pool = primary(cfg).await?;
    let mut c = pool.pool().acquire().await.map_err(|e| QuoteError::Db(e.to_string()))?;
    let days = rows::days(&mut c, INSTRUMENT_MARKET, STATUS_DAYS)
        .await
        .map_err(|e| QuoteError::Db(e.to_string()))?;
    drop(c);
    pool.close().await;
    let mut lines = vec![format!(
        "instrument master: enabled={} days={}",
        cfg.markets.cna.instruments.enabled,
        days.len()
    )];
    lines.extend(days.iter().map(day_line));
    Ok(Outcome { lines, code: 0 })
}

/// `instruments show <symbol> [--day]`.
pub async fn show(cfg: &QuoteConfig, symbol: &str, day: Option<u32>) -> Result<Outcome, QuoteError> {
    let pool = primary(cfg).await?;
    let mut c = pool.pool().acquire().await.map_err(|e| QuoteError::Db(e.to_string()))?;
    let db = |e: sqlx::Error| QuoteError::Db(e.to_string());
    let day = match day {
        Some(d) => Some(d),
        None => rows::days(&mut c, INSTRUMENT_MARKET, STATUS_DAYS)
            .await
            .map_err(db)?
            .iter()
            .find(|d| d.status == DayStatus::Ready)
            .map(|d| d.trading_day),
    };
    let Some(day) = day else {
        drop(c);
        pool.close().await;
        return Ok(Outcome {
            lines: vec!["no ready day".into()],
            code: 1,
        });
    };
    let row = rows::row(&mut c, day, symbol).await.map_err(db)?;
    drop(c);
    pool.close().await;
    Ok(match row {
        Some(r) => Outcome {
            lines: row_lines(day, &r),
            code: 0,
        },
        None => Outcome {
            lines: vec![format!("{symbol}: no row on {day}")],
            code: 1,
        },
    })
}

/// The admin address of `[admin] bind` to connect to (a wildcard address as loopback).
fn admin_addr(bind: &str) -> String {
    match bind.rsplit_once(':') {
        Some((host, port)) if host == "0.0.0.0" || host == "[::]" || host.is_empty() => format!("127.0.0.1:{port}"),
        _ => bind.to_string(),
    }
}

/// Posts `path` to the running service and says what it answered; `None` when no service answers.
async fn ask_service(cfg: &QuoteConfig, path: &str) -> Result<Option<Outcome>, QuoteError> {
    let url = format!("http://{}{path}", admin_addr(&cfg.admin.bind));
    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(FETCH_TIMEOUT)
        .build()
        .map_err(|e| QuoteError::Config(e.to_string()))?;
    match client.post(&url).send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap_or_default();
            Ok(Some(Outcome {
                lines: vec![format!("service answered {status}: {body}")],
                code: if status == 200 { 0 } else { 5 },
            }))
        }
        Err(e) if e.is_connect() => Ok(None),
        Err(e) => Err(QuoteError::Listener(format!("{url}: {e}"))),
    }
}

/// `instruments fetch [--phase] [--force]`.
pub async fn fetch(cfg: &QuoteConfig, confirm: bool, force: bool) -> Result<Outcome, QuoteError> {
    let path = format!(
        "/admin/instruments/fetch?market=cna&phase={}{}",
        if confirm { "confirm" } else { "preopen" },
        if force { "&force=1" } else { "" }
    );
    match ask_service(cfg, &path).await? {
        Some(answer) => Ok(answer),
        None => in_process(cfg, confirm, force).await,
    }
}

/// `instruments industries`.
pub async fn industries(cfg: &QuoteConfig) -> Result<Outcome, QuoteError> {
    let answer = ask_service(cfg, "/admin/instruments/industries").await?;
    Ok(answer.unwrap_or_else(|| Outcome {
        lines: vec![format!(
            "no service answered at {}; start kunlun-quote first",
            cfg.admin.bind
        )],
        code: 5,
    }))
}

async fn in_process(cfg: &QuoteConfig, confirm: bool, force: bool) -> Result<Outcome, QuoteError> {
    if !cfg.markets.cna.instruments.enabled && !force {
        return Ok(Outcome {
            lines: vec!["[markets.cna.instruments] enabled = false; add --force to fetch anyway".into()],
            code: 5,
        });
    }
    let prepared = crate::app::prepare(cfg)?;
    let sources = super::build_sources(cfg).map_err(QuoteError::Config)?;
    let metrics = Arc::new(QuoteMetrics::default());
    let (store, rt) = Store::open(&cfg.database, metrics.clone(), None).await?;
    let params = cfg.markets.cna.market_params();
    let job = InstrumentJob::new(JobParts {
        cfg: cfg.markets.cna.instruments.clone(),
        tz: params.tz().map_err(QuoteError::Config)?,
        opening: cfg
            .markets
            .cna
            .sessions
            .iter()
            .map(|w| w.start)
            .min()
            .unwrap_or(chrono::NaiveTime::MIN),
        calendar: prepared.calendar,
        store: store.clone(),
        clock: Clock::system(),
        metrics,
        events: None,
        primary: sources.primary,
        fallback: sources.fallback,
        exdiv: sources.exdiv,
        industries: sources.industries,
        jitter: Arc::new(crate::calendar::schedule::random_jitter),
    });
    let result = job.fetch_now(confirm, force).await;
    rt.close(&store, Duration::from_secs(5)).await;
    let mut lines = vec![format!(
        "no service answered at {}; fetched in this process (the subscribers are not told)",
        cfg.admin.bind
    )];
    Ok(match result {
        Ok(p) => {
            lines.push(format!(
                "published day={} rev={} phase={} rows={} source={} computed={} mismatch={}",
                p.trading_day, p.rev, p.phase, p.rows, p.source, p.limit_computed, p.mismatch
            ));
            Outcome { lines, code: 0 }
        }
        Err(FetchRefused::NotTradingDay(d)) => {
            lines.push(format!("{d} is not a trading day; add --force to fetch anyway"));
            Outcome { lines, code: 5 }
        }
        Err(FetchRefused::Failed(e)) => {
            lines.push(format!("failed: {e}"));
            Outcome { lines, code: 5 }
        }
    })
}

/// A day of the command line (`YYYYMMDD`).
pub fn parse_day(s: &str) -> Result<u32, String> {
    s.parse::<u32>()
        .ok()
        .filter(|v| day_of_number(*v).is_some())
        .ok_or_else(|| format!("--day {s:?} must be YYYYMMDD"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_and_days() {
        assert_eq!(admin_addr("127.0.0.1:9131"), "127.0.0.1:9131");
        assert_eq!(admin_addr("0.0.0.0:9131"), "127.0.0.1:9131");
        assert_eq!(parse_day("20261112"), Ok(20261112));
        assert!(parse_day("2026-11-12").is_err());
        assert!(parse_day("20261131").is_err());
    }
}
